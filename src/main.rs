use std::sync::Arc;
use std::time::Instant;

use clap::Parser;
use color_eyre::eyre::Result;
use tokio::sync::mpsc;
use tokio::time::sleep_until;

use sabiql_app::cmd::cli_connection::{
    CliConnectionTarget, activate_cli_connection, resolve_cli_connection_env,
    resolve_cli_connection_target,
};
use sabiql_app::cmd::effect::Effect;
use sabiql_app::cmd::render_schedule::next_animation_deadline;
use sabiql_app::cmd::runner::{ConnectionDeps, EffectRunner, ErDeps, QueryDeps, UtilityDeps};
use sabiql_app::model::app_state::AppState;
use sabiql_app::model::shared::input_mode::InputMode;
use sabiql_app::ports::outbound::{
    AppSettings, ConnectionStore, PgServiceEntryReader, ServiceFileError,
};
use sabiql_app::update::action::Action;
use sabiql_app::update::input::handle_event;
use sabiql_app::update::reducer::reduce;
use sabiql_infra::adapters::{
    CsvCachedResultExporter, DbAdapterRegistry, FileQueryHistoryStore, FsSqlitePathValidator,
    NativeFolderOpener, PgServiceFileReader, RoutingClipboard, TomlConfigStore,
    run_secret_store_helper,
};
use sabiql_infra::config::project_root::{find_project_root, get_project_name};
use sabiql_infra::export::DotExporter;
use sabiql_ui::adapters::TuiAdapter;
use sabiql_ui::tui::TuiRunner;

mod panic_hooks;

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    unreachable_pub,
    reason = "test support constructs timestamps and shares helpers across test modules"
)]
mod tests;

#[cfg(test)]
#[path = "tests/render_snapshots/mod.rs"]
#[allow(
    clippy::disallowed_methods,
    reason = "snapshot tests construct timestamps with the real clock"
)]
mod render_snapshots;

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// SQLite path/DSN or PostgreSQL/MySQL URI (URI credentials may be visible in shell history and process arguments; use --connection-env NAME for an environment variable)
    #[arg(conflicts_with = "connection_env", value_name = "TARGET")]
    database: Option<String>,

    /// Read a PostgreSQL/MySQL URI from the named environment variable without saving a profile
    #[arg(long, value_name = "NAME", conflicts_with = "database")]
    connection_env: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand, Debug)]
enum Command {
    #[cfg(feature = "self-update")]
    /// Update sabiql to the latest stable version
    Update,
    #[cfg(not(feature = "self-update"))]
    /// Self-update is disabled in this build
    #[command(hide = true)]
    Update,
}

fn main() -> Result<()> {
    if run_secret_store_helper() {
        return Ok(());
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_application())
}

#[allow(
    clippy::print_stderr,
    reason = "CLI error output before TUI initialization"
)]
async fn run_application() -> Result<()> {
    panic_hooks::install_hooks()?;

    let args = Args::parse();
    if matches!(args.command, Some(Command::Update)) {
        #[cfg(feature = "self-update")]
        {
            return run_update();
        }
        #[cfg(not(feature = "self-update"))]
        {
            return Err(color_eyre::eyre::eyre!(self_update_disabled_message()));
        }
    }

    let cli_connection = resolve_cli_connection(args.database, args.connection_env)?;
    let project_root = find_project_root()?;
    let project_name = get_project_name(&project_root);
    let infrastructure = build_infrastructure()?;
    let app_settings = infrastructure.config_store.load_settings()?;
    let state = initialize_state(
        project_name,
        app_settings,
        cli_connection.as_ref(),
        &infrastructure,
    )?;
    let runtime = Runtime::new(state, infrastructure)?;
    Box::pin(runtime.run()).await
}

fn resolve_cli_connection(
    database: Option<String>,
    connection_env: Option<String>,
) -> Result<Option<CliConnectionTarget>> {
    match (database, connection_env) {
        (Some(database), None) => Ok(Some(resolve_cli_connection_target(
            &database,
            &FsSqlitePathValidator,
        )?)),
        (None, Some(name)) => Ok(Some(resolve_cli_connection_env(
            &name,
            &FsSqlitePathValidator,
        )?)),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => unreachable!("clap rejects conflicting connection inputs"),
    }
}

struct Infrastructure {
    adapter_registry: Arc<DbAdapterRegistry>,
    config_store: Arc<TomlConfigStore>,
    pg_service_entry_reader: Arc<dyn PgServiceEntryReader>,
}

fn build_infrastructure() -> Result<Infrastructure> {
    Ok(Infrastructure {
        adapter_registry: Arc::new(DbAdapterRegistry::new()),
        config_store: Arc::new(TomlConfigStore::new()?),
        pg_service_entry_reader: Arc::new(PgServiceFileReader::new()),
    })
}

#[allow(
    clippy::exit,
    clippy::print_stderr,
    reason = "configuration errors are reported before TUI initialization"
)]
fn initialize_state(
    project_name: String,
    app_settings: AppSettings,
    cli_connection: Option<&CliConnectionTarget>,
    infrastructure: &Infrastructure,
) -> Result<AppState> {
    let mut state = AppState::new(project_name);
    state.motion.enable();
    apply_app_settings(&mut state, app_settings);

    initialize_connection_list(
        &mut state,
        cli_connection.is_some(),
        infrastructure.config_store.as_ref(),
        infrastructure.pg_service_entry_reader.as_ref(),
    )?;

    if let Some(target) = cli_connection {
        activate_cli_connection(&mut state, target, &FsSqlitePathValidator)?;
    }

    Ok(state)
}

#[allow(
    clippy::print_stderr,
    reason = "sanitized startup warning before TUI initialization"
)]
fn initialize_connection_list(
    state: &mut AppState,
    has_cli_connection: bool,
    store: &dyn ConnectionStore,
    service_reader: &dyn PgServiceEntryReader,
) -> Result<()> {
    match store.list_profiles() {
        Ok(mut profiles) => {
            let has_saved_profiles = !profiles.is_empty();
            profiles.sort_by_key(|profile| profile.display_name().to_lowercase());
            state.set_connections(profiles);
            load_service_entries(state, service_reader);
            configure_initial_connection_view(state, has_cli_connection, has_saved_profiles);
            Ok(())
        }
        Err(error) => {
            let message = error.load_failure_message();
            if has_cli_connection {
                eprintln!("Warning: {message}");
                state.messages.set_error(message);
                Ok(())
            } else {
                Err(color_eyre::eyre::eyre!(message))
            }
        }
    }
}

fn apply_app_settings(state: &mut AppState, app_settings: AppSettings) {
    state
        .settings
        .load_clipboard_backend(app_settings.clipboard_backend);
    state.ui.theme_id = app_settings.theme_id;
    state.settings.load_icon_mode(app_settings.icon_mode);
    state
        .settings
        .load_keymap_preset(app_settings.keymap_preset);
}

fn load_service_entries(state: &mut AppState, reader: &dyn PgServiceEntryReader) {
    match reader.read_services() {
        Ok(contents) => {
            state.set_service_entries(contents.entries);
            if let Some(warning) = contents.warning {
                state.messages.set_error(warning.to_string());
            }
        }
        Err(ServiceFileError::NotFound(_)) => {}
        Err(e) => {
            state.messages.set_error(e.to_string());
        }
    }
}

fn configure_initial_connection_view(
    state: &mut AppState,
    has_cli_connection: bool,
    has_saved_profiles: bool,
) {
    if has_cli_connection {
        return;
    }

    if !has_saved_profiles && state.service_entries().is_empty() {
        state.connection_setup.set_first_run(true);
        state.modal.set_mode(InputMode::ConnectionSetup);
    } else {
        state.modal.set_mode(InputMode::ConnectionSelector);
        state.ui.set_connection_list_selection(Some(0));
    }
}

#[cfg(feature = "self-update")]
#[allow(clippy::print_stdout, reason = "CLI subcommand output, TUI not active")]
fn run_update() -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    println!("Current version: v{current}");
    println!("Checking for updates...");

    let releases = self_update::backends::github::ReleaseList::configure()
        .repo_owner("riii111")
        .repo_name("sabiql")
        .build()?
        .fetch()?;
    let Some(latest) = latest_stable_release(current, releases.all()) else {
        println!("Already up to date (v{current}).");
        return Ok(());
    };
    let target_version = format!("v{}", latest.version());

    let status = self_update::backends::github::Update::configure()
        .repo_owner("riii111")
        .repo_name("sabiql")
        .bin_name("sabiql")
        .show_download_progress(true)
        .no_confirm(true)
        .current_version(current)
        .release_tag(&target_version)
        .build()?
        .update()?;

    if status.is_updated() {
        println!("Updated successfully: v{} -> {}", current, status.version());
    } else {
        println!("Already up to date (v{current}).");
    }

    Ok(())
}

#[cfg(feature = "self-update")]
fn latest_stable_release<'a>(
    current_version: &str,
    releases: &'a [self_update::Release],
) -> Option<&'a self_update::Release> {
    releases
        .iter()
        .filter(|release| !release.version().contains('-'))
        .filter(|release| {
            self_update::version::bump_is_greater(current_version, release.version())
                .unwrap_or(false)
        })
        .reduce(|latest, release| {
            if self_update::version::bump_is_greater(latest.version(), release.version())
                .unwrap_or(false)
            {
                release
            } else {
                latest
            }
        })
}

#[cfg(not(feature = "self-update"))]
fn self_update_disabled_message() -> String {
    format!(
        "Self-update is not available in this build (v{}).\n\
         If installed via Homebrew: brew upgrade sabiql\n\
         If installed via cargo:    cargo install sabiql",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(unix)]
fn shutdown_signal() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

const MAX_DRAIN: usize = 32;

struct Runtime {
    state: AppState,
    tui: TuiRunner,
    action_rx: mpsc::Receiver<Action>,
    effect_runner: EffectRunner,
}

#[expect(
    clippy::disallowed_methods,
    reason = "Runtime is the event-loop boundary that reads the clock and injects `now` into reducers"
)]
impl Runtime {
    fn new(state: AppState, infrastructure: Infrastructure) -> Result<Self> {
        let (action_tx, action_rx) = mpsc::channel::<Action>(256);
        let adapter_registry = infrastructure.adapter_registry;
        let effect_runner = EffectRunner::new(
            Arc::clone(&adapter_registry) as _,
            ConnectionDeps {
                mysql_connection_probe: Arc::clone(&adapter_registry) as _,
                connection_store: Arc::clone(&infrastructure.config_store) as _,
                pg_service_entry_reader: Arc::clone(&infrastructure.pg_service_entry_reader),
                sqlite_path_validator: Arc::new(FsSqlitePathValidator),
            },
            QueryDeps {
                query_executor: Arc::clone(&adapter_registry) as _,
                query_history_store: Arc::new(FileQueryHistoryStore::new()),
                sqlite_diagnostics: Arc::clone(&adapter_registry) as _,
                cached_result_exporter: Arc::new(CsvCachedResultExporter),
            },
            ErDeps {
                er_exporter: Arc::new(DotExporter::new()),
            },
            UtilityDeps {
                clipboard: Arc::new(RoutingClipboard::from_environment()),
                folder_opener: Arc::new(NativeFolderOpener),
            },
            Arc::clone(&infrastructure.config_store) as _,
            action_tx,
        );

        Ok(Self {
            state,
            tui: TuiRunner::new()?,
            action_rx,
            effect_runner,
        })
    }

    async fn run(mut self) -> Result<()> {
        #[cfg(unix)]
        let shutdown = shutdown_signal()?;
        #[cfg(not(unix))]
        let shutdown = std::future::pending::<()>();
        tokio::pin!(shutdown);

        self.tui.enter()?;

        let initial_size = self.tui.terminal().size()?;
        self.state.ui.set_terminal_width(initial_size.width);
        self.state.ui.terminal_height = initial_size.height;

        if self.state.session.endpoint().is_some() && self.state.input_mode() == InputMode::Normal {
            self.process_action(Action::TryConnect).await?;
        }

        loop {
            let now = Instant::now();
            let deadline = next_animation_deadline(&self.state, now);

            tokio::select! {
                () = &mut shutdown => break,
                event = self.tui.next_event() => {
                    let event = event?;
                    let action = handle_event(event, &self.state);
                    if !action.is_none() {
                        self.process_terminal_event_burst(action).await?;
                    }
                }
                Some(action) = self.action_rx.recv() => {
                    self.process_action(action).await?;
                }
                // Animation deadline reached (spinner, cursor blink, message timeout)
                () = async {
                    match deadline {
                        Some(d) => sleep_until(d.into()).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.process_action(Action::Render).await?;
                }
            }

            if let Some(debounce_until) = self.state.sql_modal.completion_debounce()
                && Instant::now() >= debounce_until
            {
                self.state.sql_modal.consume_completion_debounce();
                self.process_action(Action::CompletionRequest).await?;
            }

            if self.state.should_quit {
                break;
            }
        }

        self.tui.exit()?;
        // Nothing reads the action queue after the loop, so it is closed first and pending saves can write without blocking on a full queue.
        drop(self.action_rx);
        self.effect_runner.finish_settings_saves().await;
        Ok(())
    }

    async fn process_terminal_event_burst(&mut self, first_action: Action) -> Result<()> {
        self.state.dismiss_input_error();
        if !first_action.is_scroll() {
            return self.process_action(first_action).await;
        }

        let now = Instant::now();
        let mut effects = reduce(&mut self.state, first_action, now);
        if !effects.is_empty() {
            self.append_render_if_dirty(&mut effects, now);
            return self.flush_effects(effects).await;
        }

        // Effect-free scroll reduces only mutate state; defer the render to the
        // end of the burst so N input events produce one draw, not N.
        let mut drained = 0;
        while drained < MAX_DRAIN {
            let Some(event) = self.tui.try_next_event()? else {
                break;
            };
            drained += 1;
            let action = handle_event(event, &self.state);
            if action.is_none() {
                continue;
            }

            if action.is_scroll() {
                self.state.dismiss_input_error();
                let now = Instant::now();
                let mut effects = reduce(&mut self.state, action, now);
                if !effects.is_empty() {
                    self.append_render_if_dirty(&mut effects, now);
                    self.flush_effects(effects).await?;
                    break;
                }
            } else {
                if self.state.render_dirty {
                    self.process_action(Action::Render).await?;
                }
                self.state.dismiss_input_error();
                self.process_action(action).await?;
                if self.state.should_quit {
                    return Ok(());
                }
            }
        }

        if self.state.render_dirty {
            self.process_action(Action::Render).await?;
        }

        Ok(())
    }

    async fn process_action(&mut self, action: Action) -> Result<()> {
        let now = Instant::now();
        let is_animation_tick = matches!(action, Action::Render);
        if is_animation_tick {
            self.state.clear_expired_timers(now);
        }
        let mut effects = reduce(&mut self.state, action, now);
        // An explicit Render already produces one draw, including when state is dirty.
        if !is_animation_tick {
            self.append_render_if_dirty(&mut effects, now);
        }
        self.flush_effects(effects).await
    }

    async fn flush_effects(&mut self, effects: Vec<Effect>) -> Result<()> {
        let mut tui_adapter = TuiAdapter::new(&mut self.tui);
        self.effect_runner
            .execute_effects(effects, &mut tui_adapter, &mut self.state)
            .await?;
        self.state.clear_dirty();
        Ok(())
    }

    fn append_render_if_dirty(&mut self, effects: &mut Vec<Effect>, now: Instant) {
        if self.state.render_dirty {
            self.state.clear_expired_timers(now);
            effects.push(Effect::Render);
        }
    }
}
