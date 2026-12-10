use crate::domain::connection::ConnectionProfile;
use crate::model::connection::list::ProfileLoadPurpose;
use crate::ports::outbound::connection_store::{PasswordUpdate, StoredProfile};
use crate::update::action::ConnectionTarget;
use std::time::Instant;

use crate::cmd::effect::Effect;
use crate::domain::ConnectionId;
use crate::model::app_state::AppState;
use crate::model::shared::confirm_dialog::ConfirmIntent;
use crate::model::shared::input_mode::InputMode;
use crate::update::connection::helpers::reset_active_connection_state;
use crate::update::query_context::termination_effects;

pub(in crate::update) fn open_modal_connection_selector(state: &mut AppState) -> Vec<Effect> {
    state.ui.cancel_profile_load();
    state.modal.set_mode(InputMode::ConnectionSelector);
    state.ui.set_connection_list_selection(Some(0));
    vec![Effect::LoadConnections]
}

pub(in crate::update) fn request_delete_selected_connection(state: &mut AppState) -> Vec<Effect> {
    state.ui.cancel_profile_load();
    use crate::model::connection::list::ConnectionListItem;
    let selected_idx = state.ui.connection_list_selected();
    let profile_idx = match state.connection_list_items().get(selected_idx) {
        Some(ConnectionListItem::Profile(i)) => *i,
        _ => return vec![],
    };
    if let Some(connection) = state.connections().get(profile_idx) {
        let id = connection.id.clone();
        let name = connection.name.as_str().to_string();
        let is_active = state.session.active_connection_id() == Some(&id);

        let message = if is_active {
            format!(
                "Delete \"{name}\"?\n\n\u{26A0} This is the active connection.\nYou will be disconnected.\n\nThis action cannot be undone."
            )
        } else {
            format!("Delete \"{name}\"?\n\nThis action cannot be undone.")
        };
        state.confirm_dialog.open(
            "Delete Connection",
            message,
            ConfirmIntent::DeleteConnection(id),
        );
        state.modal.push_mode(InputMode::ConfirmDialog);
    }
    vec![]
}

pub(in crate::update) fn delete_connection(state: &mut AppState, id: ConnectionId) -> Vec<Effect> {
    if state
        .session
        .pending_mysql_connection_probe()
        .is_some_and(|pending| pending.id == id)
    {
        state.session.clear_mysql_connection_probe();
    }
    vec![Effect::DeleteConnection { id }]
}

pub(in crate::update) fn connection_deleted(
    state: &mut AppState,
    outcome: Result<ConnectionId, String>,
    now: Instant,
) -> Vec<Effect> {
    let id = match outcome {
        Ok(id) => id,
        Err(error) => {
            state.messages.set_error(error);
            return vec![];
        }
    };
    let was_active = state.session.active_connection_id() == Some(&id);
    if state
        .session
        .pending_mysql_connection_probe()
        .is_some_and(|pending| pending.id == id)
    {
        state.session.clear_mysql_connection_probe();
    }
    if was_active {
        reset_active_connection_state(state);
    }

    let id_clone = id.clone();
    state.retain_connections(move |c| c.id != id_clone);
    state.connection_caches.remove(&id);

    let list_len = state.connection_list_items().len();
    if state.ui.connection_list_selected() >= list_len && list_len > 0 {
        state.ui.set_connection_list_selection(Some(list_len - 1));
    }

    if state.connections().is_empty() && state.service_entries().is_empty() {
        state.connection_setup.reset();
        state.connection_setup.set_first_run(false);
        state.modal.set_mode(InputMode::ConnectionSetup);
    }

    state
        .messages
        .set_success_at("Connection deleted".to_string(), now);
    if was_active {
        termination_effects(&state.query, vec![])
    } else {
        vec![]
    }
}

pub(in crate::update) fn selected_profile(state: &AppState) -> Option<&ConnectionProfile> {
    use crate::model::connection::list::ConnectionListItem;
    let ConnectionListItem::Profile(index) = state
        .connection_list_items()
        .get(state.ui.connection_list_selected())?
    else {
        return None;
    };
    state.connections().get(*index)
}

pub(in crate::update) fn load_selected_profile(
    state: &mut AppState,
    purpose: ProfileLoadPurpose,
) -> Vec<Effect> {
    let Some(profile) = selected_profile(state) else {
        return vec![];
    };
    let id = profile.id.clone();
    let Some(run_id) = state.ui.request_profile(&id, purpose) else {
        return vec![];
    };
    vec![Effect::LoadConnectionProfile { id, run_id }]
}

pub(in crate::update) fn profile_loaded(
    state: &mut AppState,
    run_id: u64,
    outcome: Result<Box<StoredProfile>, String>,
) -> Vec<Effect> {
    let Some((id, purpose)) = state.ui.finish_profile_load(run_id) else {
        return vec![];
    };
    if state.input_mode() != InputMode::ConnectionSelector
        || selected_profile(state).is_none_or(|profile| profile.id != id)
    {
        return vec![];
    }
    let profile = match outcome {
        Ok(profile) => profile,
        Err(message) => {
            state.messages.set_error(message);
            return vec![];
        }
    };
    match purpose {
        ProfileLoadPurpose::Edit => {
            let update = match (profile.credential_revision, profile.password_read_failure) {
                (Some(reference), Some(reason)) => {
                    state.messages.set_error(reason.to_string());
                    PasswordUpdate::Unreadable {
                        reference,
                        reason,
                        edited: false,
                    }
                }
                (revision, _) => PasswordUpdate::KeepStored(revision),
            };
            super::setup::connection_edit_loaded(state, &profile.profile, update)
        }
        ProfileLoadPurpose::Connect => {
            if let Some(reason) = profile.password_read_failure {
                state
                    .messages
                    .set_error(format!("{reason}. Press e to edit this connection."));
                return vec![];
            }
            state.modal.set_mode(InputMode::Normal);
            super::lifecycle::switch_connection(
                state,
                ConnectionTarget::from_profile(&profile.profile),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::connection::{ConnectionId, DatabaseType, SslMode};
    use crate::model::connection::list::build_connection_list;
    use crate::model::shared::ui_state::ResultNavMode;
    use crate::test_support::endpoint;
    use crate::update::action::{Action, ModalKind};
    use crate::update::reducer::route;

    fn create_profile(name: &str) -> ConnectionProfile {
        ConnectionProfile::new_postgres(
            name.to_string(),
            "localhost".to_string(),
            5432,
            "db".to_string(),
            "user".to_string(),
            "pass".to_string(),
            SslMode::default(),
        )
        .unwrap()
    }

    fn create_sqlite_profile(name: &str) -> ConnectionProfile {
        ConnectionProfile::new_sqlite(name.to_string(), format!("/tmp/{name}.db")).unwrap()
    }

    mod open_connection_selector {
        use super::*;

        #[test]
        fn sets_mode_and_loads_connections() {
            let mut state = AppState::new("test".to_string());
            state.ui.set_connection_list_selection(Some(3));

            let effects = route(
                &mut state,
                Action::OpenModal(ModalKind::ConnectionSelector),
                Instant::now(),
            );

            assert_eq!(state.input_mode(), InputMode::ConnectionSelector);
            assert!(effects.iter().any(|e| matches!(e, Effect::LoadConnections)));
            assert_eq!(state.ui.connection_list_selected(), 0);
        }
    }

    mod request_delete_selected_connection {
        use super::*;

        #[test]
        fn opens_confirm_dialog_with_correct_message() {
            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Production");
            state.set_connections(vec![profile]);
            state.ui.set_connection_list_selected_raw(0);

            route(
                &mut state,
                Action::RequestDeleteSelectedConnection,
                Instant::now(),
            );

            assert_eq!(state.input_mode(), InputMode::ConfirmDialog);
            assert_eq!(state.confirm_dialog.title(), "Delete Connection");
            assert!(state.confirm_dialog.message().contains("Production"));
            assert!(
                state
                    .confirm_dialog
                    .message()
                    .contains("This action cannot be undone")
            );
            assert!(
                !state
                    .confirm_dialog
                    .message()
                    .contains("This is the active connection")
            );
        }

        #[test]
        fn active_connection_shows_warning() {
            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Production");
            let profile_id = profile.id.clone();
            state.set_connections(vec![profile]);
            state.ui.set_connection_list_selected_raw(0);
            state.session.activate_connection(
                &profile_id,
                "Production",
                &endpoint::postgres("postgres://localhost/db"),
            );

            route(
                &mut state,
                Action::RequestDeleteSelectedConnection,
                Instant::now(),
            );

            assert!(
                state
                    .confirm_dialog
                    .message()
                    .contains("This is the active connection")
            );
            assert!(
                state
                    .confirm_dialog
                    .message()
                    .contains("You will be disconnected")
            );
        }

        #[test]
        fn empty_list_does_nothing() {
            let mut state = AppState::new("test".to_string());
            state.set_connections(vec![]);
            state.modal.set_mode(InputMode::Normal);

            route(
                &mut state,
                Action::RequestDeleteSelectedConnection,
                Instant::now(),
            );

            assert_eq!(state.input_mode(), InputMode::Normal);
        }

        #[test]
        fn preserves_return_mode_from_connection_selector() {
            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Production");
            state.set_connections(vec![profile]);
            state.ui.set_connection_list_selected_raw(0);
            state.modal.set_mode(InputMode::ConnectionSelector);
            state.modal.set_mode(InputMode::ConnectionSelector);

            route(
                &mut state,
                Action::RequestDeleteSelectedConnection,
                Instant::now(),
            );

            assert_eq!(state.modal.pop_mode(), InputMode::ConnectionSelector);
        }
    }

    mod connection_deleted {
        use super::*;
        use crate::domain::SqliteDiagnosticsSnapshot;
        use crate::model::connection::cache::ConnectionCache;
        use crate::model::connection::state::ConnectionState;
        use crate::model::er_state::ErStatus;
        use crate::model::shared::inspector_tab::InspectorTab;
        use crate::model::sql_editor::modal::SqlModalTab;
        use crate::ports::outbound::DbOperationError;
        use crate::test_support::connection::{
            assert_explain_state_cleared, assert_sqlite_diagnostics_cleared,
        };

        #[test]
        fn removes_connection_from_list() {
            let mut state = AppState::new("test".to_string());
            let profile1 = create_profile("First");
            let profile2 = create_profile("Second");
            let id_to_delete = profile1.id.clone();
            state.set_connections(vec![profile1, profile2]);

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(id_to_delete)),
                Instant::now(),
            );

            assert_eq!(state.connections().len(), 1);
            assert_eq!(state.connections()[0].name.as_str(), "Second");
            assert_eq!(state.connection_list_items(), build_connection_list(1, 0));
        }

        #[test]
        fn cleanup_warning_removes_deleted_connection_and_remains_visible() {
            let mut state = AppState::new("test".to_string());
            let deleted = create_profile("Deleted");
            let id = deleted.id.clone();
            state.set_connections(vec![deleted, create_profile("Remaining")]);
            state.session.activate_connection(
                &id,
                "Deleted",
                &endpoint::postgres("postgres://localhost/db"),
            );
            state
                .session
                .set_connection_state(ConnectionState::Connected);
            state
                .connection_caches
                .insert(id.clone(), ConnectionCache::default());
            let deleted_id = id.clone();
            let warning =
                "Configuration changes were saved; cleanup could not be confirmed".to_string();

            route(
                &mut state,
                Action::ConnectionDeletedWithCleanupWarning {
                    id,
                    warning: warning.clone(),
                },
                Instant::now(),
            );

            assert!(state.session.active_connection_id().is_none());
            assert!(!state.connection_caches.contains_key(&deleted_id));
            assert_eq!(state.connections().len(), 1);
            assert_eq!(state.connections()[0].name.as_str(), "Remaining");
            assert_eq!(state.messages.last_error(), Some(warning.as_str()));
        }

        #[test]
        fn deleting_pending_probe_target_invalidates_delayed_completion() {
            let mut state = AppState::new("test".to_string());
            let current_id = ConnectionId::from_string("postgres-a");
            let deleted = create_profile("MySQL");
            let deleted_id = deleted.id.clone();
            state.set_connections(vec![deleted, create_profile("Other")]);
            state.session.activate_connection(
                &current_id,
                "postgres-a",
                &endpoint::postgres("postgres://localhost/a"),
            );
            let target = ConnectionTarget {
                id: deleted_id.clone(),
                name: "MySQL".to_string(),
                endpoint: endpoint::mysql(
                    "mysql://user@localhost:3306/b?ssl-mode=PREFERRED",
                    Some("b"),
                ),
            };
            let probe_run_id = state.session.begin_mysql_connection_probe(
                &target.id,
                &target.name,
                &target.endpoint,
            );

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(deleted_id)),
                Instant::now(),
            );
            route(
                &mut state,
                Action::MySqlConnectionProbed {
                    target,
                    run_id: probe_run_id,
                    outcome: Ok(0),
                },
                Instant::now(),
            );

            assert_eq!(state.session.active_connection_id(), Some(&current_id));
            assert!(state.session.pending_mysql_connection_probe().is_none());
        }

        #[test]
        fn delete_start_invalidates_probe_failure_before_delete_completion() {
            let mut state = AppState::new("test".to_string());
            let current_id = ConnectionId::from_string("postgres-a");
            let deleted = create_profile("MySQL");
            let deleted_id = deleted.id.clone();
            state.set_connections(vec![deleted, create_profile("Other")]);
            state.session.activate_connection(
                &current_id,
                "postgres-a",
                &endpoint::postgres("postgres://localhost/a"),
            );
            let target = ConnectionTarget {
                id: deleted_id.clone(),
                name: "MySQL".to_string(),
                endpoint: endpoint::mysql(
                    "mysql://user@localhost:3306/b?ssl-mode=PREFERRED",
                    Some("b"),
                ),
            };
            let probe_run_id = state.session.begin_mysql_connection_probe(
                &target.id,
                &target.name,
                &target.endpoint,
            );

            delete_connection(&mut state, deleted_id.clone());
            route(
                &mut state,
                Action::MySqlConnectionProbed {
                    target,
                    run_id: probe_run_id,
                    outcome: Err(DbOperationError::ConnectionFailed("refused".to_string())),
                },
                Instant::now(),
            );
            route(
                &mut state,
                Action::ConnectionDeleted(Ok(deleted_id)),
                Instant::now(),
            );

            assert_eq!(state.modal.active_mode(), InputMode::Normal);
            assert!(state.connection_error.error_info().is_none());
            assert_eq!(state.session.active_connection_id(), Some(&current_id));
        }

        #[test]
        fn resets_postgres_state_when_active_deleted() {
            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Production");
            let profile_id = profile.id.clone();
            state.set_connections(vec![profile]);
            state.session.activate_connection(
                &profile_id,
                "Production",
                &endpoint::postgres("postgres://localhost/db"),
            );
            state
                .session
                .set_connection_state(ConnectionState::Connected);

            // Set state that was previously not reset by ConnectionDeleted.
            state.query.pagination.set_page_result(3, false);
            state.result_interaction.activate_cell(5, 0);
            state.result_interaction.set_scroll_offset(10);
            state.result_interaction.set_horizontal_offset(20);
            state.result_interaction.stage_row(0);
            state.ui.inspector_tab = InspectorTab::Rls;
            state.ui.inspector_scroll_offset = 17;
            state.ui.inspector_horizontal_offset = 23;
            state.sql_modal.set_active_tab(SqlModalTab::Compare);
            state.explain.set_plan(
                "Seq Scan  (cost=0.00..100.00 rows=10 width=32)".to_string(),
                DatabaseType::PostgreSQL,
                false,
                0,
                "SELECT * FROM users",
            );
            state.explain.set_plan(
                "Index Scan  (cost=0.00..5.00 rows=1 width=32)".to_string(),
                DatabaseType::PostgreSQL,
                false,
                0,
                "SELECT * FROM users WHERE id = 1",
            );
            state.explain.set_error("stale error".to_string());
            state.ui.request_er_picker_after_metadata();
            let _ = state.er_preparation.start_waiting_run();
            let _ = state
                .table_prefetch
                .begin(vec!["public.users".to_string()], true);

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(profile_id)),
                Instant::now(),
            );

            assert!(state.session.active_connection_id().is_none());
            assert!(state.session.endpoint().is_none());
            assert!(state.session.connection_state().is_not_connected());
            assert_eq!(state.query.pagination.current_page(), 0);
            assert_eq!(
                state.result_interaction.selection().mode(),
                ResultNavMode::Scroll
            );
            assert_eq!(state.result_interaction.scroll_offset(), 0);
            assert_eq!(state.result_interaction.horizontal_offset(), 0);
            assert!(state.result_interaction.staged_delete_rows().is_empty());
            assert!(state.result_interaction.pending_write_preview().is_none());
            assert_eq!(state.ui.inspector_tab, InspectorTab::Info);
            assert_eq!(state.ui.inspector_scroll_offset, 0);
            assert_eq!(state.ui.inspector_horizontal_offset, 0);
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
            assert_explain_state_cleared(&state);
            assert_sqlite_diagnostics_cleared(&state);
            assert!(!state.ui.pending_er_picker());
            assert_eq!(state.er_preparation.status(), ErStatus::Idle);
            assert!(state.table_prefetch.is_complete());
            assert!(state.session.active_connection_id().is_none());
            assert!(state.session.endpoint().is_none());
            assert!(state.session.connection_state().is_not_connected());
        }

        #[test]
        fn resets_sqlite_state_when_active_deleted() {
            let mut state = AppState::new("test".to_string());
            let profile = create_sqlite_profile("Production");
            let profile_id = profile.id.clone();
            state.set_connections(vec![profile]);
            state.session.activate_connection(
                &profile_id,
                "Production",
                &endpoint::sqlite("sqlite:///tmp/Production.db"),
            );
            state
                .session
                .set_connection_state(ConnectionState::Connected);

            state.ui.inspector_tab = InspectorTab::Ddl;
            state.ui.inspector_scroll_offset = 17;
            state.ui.inspector_horizontal_offset = 23;
            state.sql_modal.set_active_tab(SqlModalTab::Plan);
            state.explain.set_plan(
                "SCAN users".to_string(),
                DatabaseType::SQLite,
                false,
                0,
                "SELECT * FROM users",
            );
            state.explain.set_error("stale error".to_string());
            let diagnostics_run_id = state.sqlite_diagnostics.begin_core_fetch();
            state
                .sqlite_diagnostics
                .set_core_loaded(diagnostics_run_id, SqliteDiagnosticsSnapshot::default());
            let _ = state.sqlite_diagnostics.begin_quick_check();

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(profile_id)),
                Instant::now(),
            );

            assert_eq!(state.ui.inspector_tab, InspectorTab::Info);
            assert_eq!(state.ui.inspector_scroll_offset, 0);
            assert_eq!(state.ui.inspector_horizontal_offset, 0);
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
            assert_explain_state_cleared(&state);
            assert_sqlite_diagnostics_cleared(&state);
        }

        #[test]
        fn adjusts_selection_when_last_item_deleted() {
            let mut state = AppState::new("test".to_string());
            let profile1 = create_profile("First");
            let profile2 = create_profile("Second");
            let id_to_delete = profile2.id.clone();
            state.set_connections(vec![profile1, profile2]);
            state.ui.set_connection_list_selected_raw(1);

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(id_to_delete)),
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 0);
        }

        #[test]
        fn transitions_to_setup_when_list_empty() {
            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Only");
            let profile_id = profile.id.clone();
            state.set_connections(vec![profile]);

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(profile_id)),
                Instant::now(),
            );

            assert!(state.connections().is_empty());
            assert_eq!(state.input_mode(), InputMode::ConnectionSetup);
        }

        #[test]
        fn stays_in_selector_when_services_remain_after_last_profile_deleted() {
            use crate::domain::connection::ServiceEntry;

            let mut state = AppState::new("test".to_string());
            let profile = create_profile("Only");
            let profile_id = profile.id.clone();
            state.set_connections_and_services(
                vec![profile],
                vec![ServiceEntry {
                    service_name: "mydb".to_string(),
                    source_path: "/etc/pg_service.conf".into(),
                }],
            );
            state.modal.set_mode(InputMode::Normal);

            route(
                &mut state,
                Action::ConnectionDeleted(Ok(profile_id)),
                Instant::now(),
            );

            assert!(state.connections().is_empty());
            assert_ne!(state.input_mode(), InputMode::ConnectionSetup);
            assert_eq!(state.connection_list_items(), build_connection_list(0, 1));
        }
    }
}
