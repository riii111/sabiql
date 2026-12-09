use crate::app::model::shared::text_input::input_viewport_offset;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::model::app_state::AppState;
use crate::app::model::connection::setup::{
    CONNECTION_INPUT_VISIBLE_WIDTH, CONNECTION_INPUT_WIDTH, ConnectionDropdown, ConnectionField,
    ConnectionSetupState,
};
use crate::app::policy::mask_password;
use crate::app::update::input::keymap::{HintSurface, KeyContext, connection_setup_hints};
use crate::domain::connection::{
    ConnectionEndpoint, ConnectionId, ConnectionProfile, DatabaseType, MySqlSslMode,
    MySqlTransport, SslMode, build_dsn,
};
use crate::primitives::atoms::text_cursor_spans;
use crate::primitives::molecules::{FooterHintBar, render_modal};
use crate::primitives::utils::text_utils::{take_within_width, truncate_to_width_with};
use crate::theme::ThemePalette;

const LABEL_WIDTH: u16 = 12;
const INPUT_WIDTH: u16 = CONNECTION_INPUT_WIDTH;
const ERROR_WIDTH: u16 = 12;
const FIELD_HEIGHT: u16 = 1;
const MODAL_VERTICAL_CHROME: u16 = 6;
const MODAL_HORIZONTAL_CHROME: u16 = 6;
const MIN_PREVIEW_LINES: usize = 2;
const BOOLEAN_OPTIONS: &[&str] = &["disabled", "enabled"];

fn bracketed_input(content: &str, border_style: Style, theme: &ThemePalette) -> Line<'static> {
    Line::from(vec![
        Span::styled("[", border_style),
        Span::styled(
            format!(" {content} "),
            Style::default().fg(theme.semantic.text.primary),
        ),
        Span::styled("]", border_style),
    ])
}

pub(crate) struct ConnectionSetup;

impl ConnectionSetup {
    pub(crate) fn render(frame: &mut Frame, state: &AppState, theme: &ThemePalette) {
        let form_state = &state.connection_setup;
        let visible_fields = form_state.visible_fields();

        let modal_width = LABEL_WIDTH + INPUT_WIDTH + ERROR_WIDTH + 8;
        let preview = preview_text(form_state);
        let preview_width = modal_width.saturating_sub(MODAL_HORIZONTAL_CHROME) as usize;
        let notice_height = if form_state.cleartext_auth_plugin_enabled() {
            3
        } else {
            1
        };
        let max_preview_lines = frame
            .area()
            .height
            .saturating_sub(MODAL_VERTICAL_CHROME + visible_fields.len() as u16 + 1 + notice_height)
            .max(MIN_PREVIEW_LINES as u16) as usize;
        let preview_lines = preview
            .as_deref()
            .map_or_default(|preview| preview_lines(preview, preview_width, max_preview_lines));
        let modal_height = visible_fields.len() as u16
            + preview_lines.len() as u16
            + MODAL_VERTICAL_CHROME
            + notice_height
            - 1;

        let title = if form_state.is_edit_mode() {
            " Edit Connection "
        } else {
            " New Connection "
        };
        let footer = FooterHintBar::new(connection_setup_hints(
            HintSurface::Border,
            &KeyContext::from_state(state),
        ));

        let (_, modal_inner) = render_modal(
            frame,
            Constraint::Length(modal_width),
            Constraint::Length(modal_height),
            title,
            footer,
            theme,
        );

        let inner = modal_inner.inner(Margin::new(2, 1));
        let field_count = visible_fields.len();
        let mut constraints = vec![Constraint::Length(FIELD_HEIGHT); field_count];
        constraints.push(Constraint::Length(1));
        if !preview_lines.is_empty() {
            constraints.push(Constraint::Length(preview_lines.len() as u16));
        }
        constraints.push(Constraint::Length(notice_height));
        let chunks = Layout::vertical(constraints).split(inner);

        for (idx, field) in visible_fields.iter().enumerate() {
            match field {
                ConnectionField::DatabaseType => Self::render_dropdown_field(
                    frame,
                    chunks[idx],
                    field.label(),
                    &form_state.database_type().to_string(),
                    form_state.focused_field() == ConnectionField::DatabaseType,
                    None,
                    theme,
                ),
                ConnectionField::Transport => Self::render_dropdown_field(
                    frame,
                    chunks[idx],
                    field.label(),
                    &form_state.mysql_transport().to_string(),
                    form_state.focused_field() == ConnectionField::Transport,
                    form_state.validation_error(ConnectionField::Transport),
                    theme,
                ),
                ConnectionField::SslMode => Self::render_dropdown_field(
                    frame,
                    chunks[idx],
                    field.label(),
                    &ssl_mode_label(form_state),
                    form_state.focused_field() == ConnectionField::SslMode,
                    form_state.validation_error(ConnectionField::SslMode),
                    theme,
                ),
                ConnectionField::CleartextAuth => Self::render_dropdown_field(
                    frame,
                    chunks[idx],
                    field.label(),
                    cleartext_auth_label(form_state),
                    form_state.focused_field() == ConnectionField::CleartextAuth,
                    form_state.validation_error(ConnectionField::CleartextAuth),
                    theme,
                ),
                ConnectionField::GetServerPublicKey => Self::render_dropdown_field(
                    frame,
                    chunks[idx],
                    field.label(),
                    get_server_public_key_label(form_state),
                    form_state.focused_field() == ConnectionField::GetServerPublicKey,
                    form_state.validation_error(ConnectionField::GetServerPublicKey),
                    theme,
                ),
                field => Self::render_text_field(
                    frame,
                    chunks[idx],
                    form_state,
                    *field,
                    *field == ConnectionField::Password,
                    theme,
                ),
            }
        }

        if !preview_lines.is_empty() {
            Self::render_dsn_preview(frame, chunks[field_count + 1], &preview_lines, theme);
        }

        let field_hint = match form_state.focused_field() {
            ConnectionField::ServerPublicKeyPath => {
                "Local file containing the server's RSA public key"
            }
            ConnectionField::GetServerPublicKey => "Fetch the RSA public key from the MySQL server",
            _ => "Note: Passwords use the OS secret store when supported",
        };
        let notice = if form_state.cleartext_auth_plugin_enabled() {
            vec![
                Line::from("Note: password is sent via mysql_clear_password"),
                Line::from("TLS required: REQUIRED, VERIFY_CA, or VERIFY_IDENTITY"),
                Line::from(field_hint),
            ]
        } else {
            vec![Line::from(field_hint)]
        };
        let notice_para =
            Paragraph::new(notice).style(Style::default().fg(theme.component.feedback.note_text));
        let notice_index = field_count + 1 + usize::from(!preview_lines.is_empty());
        frame.render_widget(notice_para, chunks[notice_index]);

        if let Some((dropdown, selected_index)) = form_state.open_dropdown()
            && let Some(field_area) =
                Self::open_dropdown_field_area(chunks.as_ref(), &visible_fields, dropdown.field())
        {
            match dropdown {
                ConnectionDropdown::DatabaseType => Self::render_dropdown_list(
                    frame,
                    field_area,
                    DatabaseType::all()
                        .iter()
                        .map(|database_type| database_type.label()),
                    selected_index,
                    theme,
                ),
                ConnectionDropdown::Transport => Self::render_dropdown_list(
                    frame,
                    field_area,
                    MySqlTransport::all_variants()
                        .iter()
                        .map(|transport| transport.as_str()),
                    selected_index,
                    theme,
                ),
                ConnectionDropdown::SslMode
                    if form_state.database_type() == DatabaseType::MySQL =>
                {
                    Self::render_dropdown_list(
                        frame,
                        field_area,
                        MySqlSslMode::all_variants()
                            .iter()
                            .map(MySqlSslMode::as_str),
                        selected_index,
                        theme,
                    );
                }
                ConnectionDropdown::SslMode => Self::render_dropdown_list(
                    frame,
                    field_area,
                    SslMode::all_variants().iter().map(SslMode::as_str),
                    selected_index,
                    theme,
                ),
                ConnectionDropdown::CleartextAuth | ConnectionDropdown::GetServerPublicKey => {
                    Self::render_dropdown_list(
                        frame,
                        field_area,
                        BOOLEAN_OPTIONS.iter().copied(),
                        selected_index,
                        theme,
                    );
                }
            }
        }
    }

    fn open_dropdown_field_area(
        chunks: &[Rect],
        visible_fields: &[ConnectionField],
        target: ConnectionField,
    ) -> Option<Rect> {
        let area = visible_fields
            .iter()
            .position(|field| *field == target)
            .and_then(|idx| chunks.get(idx))
            .copied();
        debug_assert!(area.is_some(), "open dropdown field must be visible");
        area
    }

    fn render_text_field(
        frame: &mut Frame,
        area: Rect,
        state: &ConnectionSetupState,
        field: ConnectionField,
        mask: bool,
        theme: &ThemePalette,
    ) {
        let is_focused = field == state.focused_field();
        let value = state.input(field).map_or("", |input| input.content());
        let error = state.validation_error(field);

        let chunks = Layout::horizontal([
            Constraint::Length(LABEL_WIDTH),
            Constraint::Length(INPUT_WIDTH),
            Constraint::Length(ERROR_WIDTH),
        ])
        .split(area);

        let label_style = if is_focused {
            Style::default().fg(theme.semantic.text.secondary).bold()
        } else {
            Style::default().fg(theme.semantic.text.secondary)
        };
        let label_para = Paragraph::new(field.label()).style(label_style);
        frame.render_widget(label_para, chunks[0]);

        let display_value = if mask {
            "*".repeat(value.graphemes(true).count())
        } else {
            value.to_string()
        };

        let content_width = CONNECTION_INPUT_VISIBLE_WIDTH;

        let border_style = theme.modal_input_border_style(is_focused, error.is_some());

        let placeholder = field.placeholder_for(state.database_type());
        let show_placeholder = value.is_empty() && !placeholder.is_empty();

        let input_line = if is_focused {
            let input = state.focused_input().unwrap();
            let cursor = if mask {
                value
                    .chars()
                    .take(input.cursor())
                    .collect::<String>()
                    .graphemes(true)
                    .count()
            } else {
                input.cursor()
            };
            let viewport = input_viewport_offset(
                &display_value,
                cursor,
                if mask { 0 } else { input.viewport_offset() },
                content_width,
                true,
            );
            let cursor_spans = if show_placeholder {
                focused_placeholder_spans(placeholder, content_width, theme)
            } else {
                text_cursor_spans(&display_value, cursor, viewport, content_width, theme)
            };

            let used_width: usize = cursor_spans
                .iter()
                .map(|s| unicode_width::UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let padding = content_width.saturating_sub(used_width);

            let mut spans = vec![
                Span::styled("[", border_style),
                Span::styled(" ", Style::default().fg(theme.semantic.text.primary)),
            ];
            spans.extend(cursor_spans);
            if padding > 0 {
                spans.push(Span::raw(" ".repeat(padding)));
            }
            spans.push(Span::styled(
                " ",
                Style::default().fg(theme.semantic.text.primary),
            ));
            spans.push(Span::styled("]", border_style));
            Line::from(spans)
        } else {
            let display = if show_placeholder {
                placeholder.to_string()
            } else {
                display_value
            };
            let truncated: String = display.chars().take(content_width).collect();
            let padding = content_width.saturating_sub(truncated.chars().count());
            let content = format!("{}{}", truncated, " ".repeat(padding));
            if show_placeholder {
                Line::from(vec![
                    Span::styled("[", border_style),
                    Span::styled(
                        format!(" {content} "),
                        Style::default().fg(theme.semantic.text.placeholder),
                    ),
                    Span::styled("]", border_style),
                ])
            } else {
                bracketed_input(&content, border_style, theme)
            }
        };

        let input_para = Paragraph::new(input_line);
        frame.render_widget(input_para, chunks[1]);

        if let Some(err) = error {
            let err_para = Paragraph::new(format!(" {err}"))
                .style(Style::default().fg(theme.semantic.status.error));
            frame.render_widget(err_para, chunks[2]);
        }
    }

    fn render_dropdown_field(
        frame: &mut Frame,
        area: Rect,
        label: &str,
        value: &str,
        is_focused: bool,
        error: Option<&str>,
        theme: &ThemePalette,
    ) {
        let chunks = Layout::horizontal([
            Constraint::Length(LABEL_WIDTH),
            Constraint::Length(INPUT_WIDTH),
            Constraint::Length(ERROR_WIDTH),
        ])
        .split(area);

        let label_style = if is_focused {
            Style::default().fg(theme.semantic.text.secondary).bold()
        } else {
            Style::default().fg(theme.semantic.text.secondary)
        };
        let label_para = Paragraph::new(label).style(label_style);
        frame.render_widget(label_para, chunks[0]);

        let content_width = CONNECTION_INPUT_VISIBLE_WIDTH;
        let display_content = format!("{:<1$} ▼", value, content_width - 2);

        let border_style = theme.modal_input_border_style(is_focused, error.is_some());

        let input_para = Paragraph::new(bracketed_input(&display_content, border_style, theme));
        frame.render_widget(input_para, chunks[1]);

        if let Some(error) = error {
            let error_para = Paragraph::new(format!(" {error}"))
                .style(Style::default().fg(theme.semantic.status.error));
            frame.render_widget(error_para, chunks[2]);
        }
    }

    fn render_dropdown_list(
        frame: &mut Frame,
        field_area: Rect,
        items: impl ExactSizeIterator<Item = &'static str>,
        selected_index: usize,
        theme: &ThemePalette,
    ) {
        Self::render_dropdown(frame, field_area, items, selected_index, theme);
    }

    fn render_dsn_preview(
        frame: &mut Frame,
        area: Rect,
        preview_lines: &[String],
        theme: &ThemePalette,
    ) {
        let lines = preview_lines
            .iter()
            .map(|line| {
                Line::from(Span::styled(
                    line.as_str(),
                    Style::default().fg(theme.semantic.text.secondary),
                ))
            })
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn render_dropdown(
        frame: &mut Frame,
        field_area: Rect,
        items: impl ExactSizeIterator<Item = &'static str>,
        selected_index: usize,
        theme: &ThemePalette,
    ) {
        let chunks = Layout::horizontal([
            Constraint::Length(LABEL_WIDTH),
            Constraint::Length(INPUT_WIDTH),
            Constraint::Length(ERROR_WIDTH),
        ])
        .split(field_area);

        let dropdown_area = Rect {
            x: chunks[1].x,
            y: chunks[1].y + 1,
            width: INPUT_WIDTH,
            height: items.len() as u16 + 2,
        };

        frame.render_widget(Clear, dropdown_area);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(theme.modal_border_style())
            .style(Style::default());
        frame.render_widget(block, dropdown_area);

        let inner = dropdown_area.inner(Margin::new(1, 1));

        for (i, item) in items.enumerate() {
            let item_area = Rect {
                x: inner.x,
                y: inner.y + i as u16,
                width: inner.width,
                height: 1,
            };

            let is_selected = i == selected_index;
            let item_style = if is_selected {
                theme.picker_selected_style()
            } else {
                Style::default().fg(theme.semantic.text.secondary)
            };

            let item_para = Paragraph::new(item).style(item_style);
            frame.render_widget(item_para, item_area);
        }
    }
}

fn ssl_mode_label(state: &ConnectionSetupState) -> String {
    match state.database_type() {
        DatabaseType::MySQL => state.mysql_ssl_mode().to_string(),
        DatabaseType::PostgreSQL | DatabaseType::SQLite => state.ssl_mode().to_string(),
    }
}

fn cleartext_auth_label(state: &ConnectionSetupState) -> &'static str {
    if state.cleartext_auth_plugin_enabled() {
        "enabled"
    } else {
        "disabled"
    }
}

fn get_server_public_key_label(state: &ConnectionSetupState) -> &'static str {
    if state.get_server_public_key_enabled() {
        "enabled"
    } else {
        "disabled"
    }
}

fn focused_placeholder_spans(
    placeholder: &str,
    effective_width: usize,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    if effective_width == 0 {
        return vec![];
    }

    let placeholder_text = take_within_width(placeholder, effective_width);
    let mut chars = placeholder_text.chars();
    let Some(first_char) = chars.next() else {
        return vec![];
    };

    let placeholder_style = Style::default().fg(theme.semantic.text.placeholder);
    let mut spans = vec![Span::styled(
        first_char.to_string(),
        placeholder_style.patch(theme.block_cursor_style()),
    )];

    let remaining: String = chars.collect();
    if !remaining.is_empty() {
        spans.push(Span::styled(remaining, placeholder_style));
    }

    spans
}

fn preview_profile(state: &ConnectionSetupState) -> Option<ConnectionProfile> {
    let uses_hidden_tcp_values = match state.database_type() {
        DatabaseType::MySQL => state.mysql_transport() != MySqlTransport::Tcp,
        DatabaseType::PostgreSQL | DatabaseType::SQLite => false,
    };
    if !uses_hidden_tcp_values {
        state
            .field_value(ConnectionField::Port)
            .trim()
            .parse::<u16>()
            .ok()?;
    }
    let config = state.to_connection_config().ok()?;
    ConnectionProfile::with_id_and_config(ConnectionId::from_string("preview"), "preview", config)
        .ok()
}

fn preview_text(form_state: &ConnectionSetupState) -> Option<String> {
    match form_state.database_type() {
        DatabaseType::SQLite => None,
        DatabaseType::PostgreSQL | DatabaseType::MySQL => {
            let profile = preview_profile(form_state)?;
            let endpoint = ConnectionEndpoint::from(&profile.config);
            Some(mask_password(&build_dsn(&endpoint)))
        }
    }
}

fn preview_lines(dsn: &str, width: usize, max_lines: usize) -> Vec<String> {
    const FIRST_PREFIX: &str = "→ ";
    const CONTINUATION_PREFIX: &str = "  ";

    if width == 0 || max_lines == 0 {
        return vec![];
    }

    let mut remaining = dsn;
    let mut lines = Vec::new();

    for index in 0..max_lines {
        let prefix = if index == 0 {
            preview_prefix(FIRST_PREFIX, width)
        } else {
            preview_prefix(CONTINUATION_PREFIX, width)
        };
        let available = width.saturating_sub(UnicodeWidthStr::width(prefix));

        if index + 1 == max_lines {
            let last_segment = truncate_to_width_with(remaining, available, "…");
            lines.push(format!("{prefix}{last_segment}"));
            break;
        }

        let segment = take_within_width(remaining, available);
        remaining = &remaining[segment.len()..];
        lines.push(format!("{prefix}{segment}"));

        if remaining.is_empty() {
            break;
        }
    }

    lines
}

fn preview_prefix(prefix: &'static str, width: usize) -> &'static str {
    if UnicodeWidthStr::width(prefix) >= width {
        ""
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::model::shared::input_mode::InputMode;
    use crate::app::model::shared::settings::KeymapPreset;
    use crate::domain::connection::ConnectionConfig;

    fn focus_field(state: &mut ConnectionSetupState, field: ConnectionField) {
        while state.focused_field() != field {
            state.focus_next_field();
        }
    }

    #[test]
    fn masked_wide_password_displays_every_fitting_character() {
        use crate::theme::DEFAULT_THEME;
        use ratatui::{Terminal, backend::TestBackend};
        let mut state = ConnectionSetupState::default();
        focus_field(&mut state, ConnectionField::Password);
        let input = state.input_mut(ConnectionField::Password).unwrap();
        input.set_content("界".repeat(13));
        input.update_viewport(CONNECTION_INPUT_VISIBLE_WIDTH);
        let mut terminal = Terminal::new(TestBackend::new(80, 1)).unwrap();
        terminal
            .draw(|frame| {
                ConnectionSetup::render_text_field(
                    frame,
                    frame.area(),
                    &state,
                    ConnectionField::Password,
                    true,
                    &DEFAULT_THEME,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let stars = (0..80)
            .filter(|&x| buffer.cell((x, 0)).unwrap().symbol() == "*")
            .count();
        assert_eq!(stars, 13);
    }

    #[test]
    fn masked_graphemes_follow_cursor_and_deletion() {
        use crate::app::model::shared::cursor::CursorMove;
        use crate::theme::DEFAULT_THEME;
        use ratatui::{Terminal, backend::TestBackend};

        fn render(state: &ConnectionSetupState) -> (usize, Vec<u16>) {
            let mut terminal = Terminal::new(TestBackend::new(80, 1)).unwrap();
            terminal
                .draw(|frame| {
                    ConnectionSetup::render_text_field(
                        frame,
                        frame.area(),
                        state,
                        ConnectionField::Password,
                        true,
                        &DEFAULT_THEME,
                    );
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            let stars = (0..80)
                .filter(|&x| buffer.cell((x, 0)).unwrap().symbol() == "*")
                .count();
            let cursor_positions = (0..80)
                .filter(|&x| buffer.cell((x, 0)).unwrap().bg == DEFAULT_THEME.semantic.cursor.bg)
                .collect();
            (stars, cursor_positions)
        }

        let mut state = ConnectionSetupState::default();
        focus_field(&mut state, ConnectionField::Password);
        let input = state.input_mut(ConnectionField::Password).unwrap();
        input.set_content("👩‍💻e\u{301}x".to_string());
        input.set_cursor(0);
        assert_eq!(render(&state), (3, vec![LABEL_WIDTH + 2]));
        state
            .focused_input_mut()
            .unwrap()
            .move_cursor(CursorMove::Right);
        assert_eq!(render(&state), (3, vec![LABEL_WIDTH + 3]));
        state.focused_input_mut().unwrap().delete();
        assert_eq!(state.focused_input().unwrap().content(), "👩‍💻x");
        assert_eq!(render(&state), (2, vec![LABEL_WIDTH + 3]));
    }

    #[test]
    fn setup_hints_follow_dropdown_and_preset() {
        let mut state = AppState::new("test".to_string());
        state.modal.set_mode(InputMode::ConnectionSetup);
        state.settings.load_keymap_preset(KeymapPreset::Ide);
        focus_field(&mut state.connection_setup, ConnectionField::SslMode);
        let hints = connection_setup_hints(HintSurface::Border, &KeyContext::from_state(&state));
        assert!(
            hints
                .iter()
                .any(|hint| hint.key == "Enter" && hint.short == "Toggle")
        );
        assert!(
            hints
                .iter()
                .any(|hint| hint.key == "^S" && hint.short == "Connect")
        );
        state.connection_setup.toggle_focused_dropdown();
        let hints = connection_setup_hints(HintSurface::Border, &KeyContext::from_state(&state));
        assert!(
            hints
                .iter()
                .any(|hint| hint.key == "Enter" && hint.short == "Select")
        );
        assert!(
            hints
                .iter()
                .any(|hint| hint.key == "^S" && hint.short == "Connect")
        );
    }

    #[test]
    fn preview_profile_trims_host_user_and_database() {
        let mut form_state = ConnectionSetupState::default();
        form_state
            .input_mut(ConnectionField::Host)
            .unwrap()
            .set_content("  localhost  ".to_string());
        form_state
            .input_mut(ConnectionField::Database)
            .unwrap()
            .set_content("  app_db  ".to_string());
        form_state
            .input_mut(ConnectionField::User)
            .unwrap()
            .set_content("  postgres  ".to_string());
        form_state
            .input_mut(ConnectionField::Password)
            .unwrap()
            .set_content("  pass  ".to_string());

        let profile = preview_profile(&form_state).unwrap();

        let ConnectionConfig::PostgreSQL(config) = profile.config else {
            panic!("preview profile must be PostgreSQL");
        };
        assert_eq!(config.host, "localhost");
        assert_eq!(config.database, "app_db");
        assert_eq!(config.username, "postgres");
        assert_eq!(config.password, "  pass  ");
    }

    #[test]
    fn invalid_mysql_host_does_not_panic_during_preview() {
        let mut form_state = ConnectionSetupState::default();
        form_state.set_database_type(DatabaseType::MySQL);
        form_state
            .input_mut(ConnectionField::Host)
            .unwrap()
            .set_content("db example".to_string());

        assert!(preview_profile(&form_state).is_none());
    }

    #[test]
    fn invalid_port_does_not_panic_during_preview() {
        let mut form_state = ConnectionSetupState::default();
        form_state
            .input_mut(ConnectionField::Port)
            .unwrap()
            .set_content("invalid".to_string());

        assert!(preview_profile(&form_state).is_none());
    }

    #[test]
    fn mysql_preview_profile_includes_saved_tls_paths() {
        let expected_ssl_mode = MySqlSslMode::VerifyIdentity;
        let mut form_state = ConnectionSetupState::default();
        form_state.set_database_type(DatabaseType::MySQL);
        while form_state.focused_field() != ConnectionField::SslMode {
            form_state.focus_next_field();
        }
        form_state.toggle_focused_dropdown();
        for _ in 0..MySqlSslMode::all_variants().len() {
            let (_, index) = form_state.open_dropdown().unwrap();
            if MySqlSslMode::all_variants()[index] == expected_ssl_mode {
                break;
            }
            form_state.dropdown_next();
        }
        form_state.confirm_dropdown();
        form_state
            .input_mut(ConnectionField::SslCa)
            .unwrap()
            .set_content("/etc/mysql/ca.pem".to_string());
        form_state
            .input_mut(ConnectionField::SslCert)
            .unwrap()
            .set_content("/etc/mysql/client.pem".to_string());
        form_state
            .input_mut(ConnectionField::SslKey)
            .unwrap()
            .set_content("/etc/mysql/client-key.pem".to_string());
        form_state
            .input_mut(ConnectionField::ServerPublicKeyPath)
            .unwrap()
            .set_content("/etc/mysql/server-public.pem".to_string());

        let profile = preview_profile(&form_state).unwrap();

        let ConnectionConfig::MySQL(config) = profile.config else {
            panic!("preview profile must be MySQL");
        };
        assert_eq!(config.ssl_mode, expected_ssl_mode);
        assert_eq!(config.ssl_ca.as_deref(), Some("/etc/mysql/ca.pem"));
        assert_eq!(config.ssl_cert.as_deref(), Some("/etc/mysql/client.pem"));
        assert_eq!(config.ssl_key.as_deref(), Some("/etc/mysql/client-key.pem"));
        assert_eq!(
            config.server_public_key_path.as_deref(),
            Some("/etc/mysql/server-public.pem")
        );
    }

    #[test]
    fn preview_lines_preserve_ascii_and_unicode_rows() {
        let cases = [
            (
                "host='localhost' port='5432'",
                12,
                2,
                vec!["→ host='loca".to_string(), "  lhost' po…".to_string()],
            ),
            (
                "dbname='日本語db' sslmode='prefer'",
                12,
                2,
                vec!["→ dbname='日".to_string(), "  本語db' s…".to_string()],
            ),
        ];

        for (input, width, rows, expected) in cases {
            let lines = preview_lines(input, width, rows);

            assert_eq!(lines, expected);
            assert!(
                lines
                    .iter()
                    .all(|line| UnicodeWidthStr::width(line.as_str()) <= width)
            );
        }
    }

    #[test]
    fn preview_lines_expand_beyond_two_rows_before_truncating() {
        assert_eq!(
            preview_lines("abcdefghijklmnopqrstuvwx", 8, 4),
            vec![
                "→ abcdef".to_string(),
                "  ghijkl".to_string(),
                "  mnopqr".to_string(),
                "  stuvwx".to_string(),
            ]
        );
    }

    #[test]
    fn preview_lines_truncate_on_last_available_row() {
        assert_eq!(
            preview_lines("abcdefghijklmnopqrstuvwxyz", 8, 4),
            vec![
                "→ abcdef".to_string(),
                "  ghijkl".to_string(),
                "  mnopqr".to_string(),
                "  stuvw…".to_string(),
            ]
        );
    }
}
