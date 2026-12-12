use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::model::app_state::AppState;
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::model::shared::render_output::ExplainViewport;
use crate::app::model::sql_editor::modal::SqlModalStatus;
use crate::primitives::atoms::{
    CursorKind, ModalTextSurface, apply_yank_flash, build_modal_text_surface_lines,
    build_modal_text_surface_lines_at, highlight_sql_viewport_spans_at,
    render_modal_text_surface_window,
};
use crate::theme::ThemePalette;

pub(super) fn render_editor(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    now: Instant,
    theme: &ThemePalette,
) -> Option<ExplainViewport> {
    let content = state.sql_modal.editor().content();

    // Cursor and highlight are omitted to reinforce that the SQL is not editable here.
    if let SqlModalStatus::Confirming(confirmation) = state.sql_modal.status() {
        let mut lines = Vec::new();
        let mut start = 0;
        for notice in &confirmation.statement_notices {
            lines.extend(confirmation.query[start..notice.start].lines().map(|line| {
                Line::styled(
                    line.to_string(),
                    Style::default().fg(theme.semantic.text.muted),
                )
            }));
            for message in super::confirmation::messages(notice.reason, notice.executes_analyze) {
                lines.push(Line::styled(
                    format!("⚠ Statement {}: {message}", notice.statement),
                    Style::default().fg(theme.semantic.status.warning),
                ));
            }
            start = notice.start;
        }
        let remaining = if confirmation.statement_notices.is_empty() {
            content
        } else {
            &confirmation.query[start..]
        };
        lines.extend(remaining.lines().map(|line| {
            Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(theme.semantic.text.muted),
            ))
        }));
        return Some(super::scroll::render_confirmation(
            frame,
            area,
            lines,
            state.explain.confirm_scroll_offset(),
        ));
    }

    let is_normal = matches!(
        state.sql_modal.status(),
        SqlModalStatus::Normal | SqlModalStatus::Success(_) | SqlModalStatus::Error(_)
    );

    let (cursor_row, cursor_col) = state.sql_modal.editor().cursor_to_position();
    let cursor_kind = if is_normal {
        CursorKind::Block
    } else {
        CursorKind::Insert
    };
    let surface = ModalTextSurface {
        content,
        content_line_count: state.sql_modal.editor().content_line_count(),
        cursor_row,
        cursor_col,
        scroll_row: state.sql_modal.editor().scroll_row(),
        cursor_kind,
        empty_placeholder: if is_normal {
            " No SQL query"
        } else {
            " Enter SQL query..."
        },
        base_style: Style::default(),
        current_line_style: Style::default().bg(theme.component.editor.current_line_bg),
    };
    let (mut lines, paragraph_scroll_row) = state.sql_modal.with_highlight_tokens(
        state.session.active_database_type_or_default(),
        |tokens, line_starts, max_line_bytes, contains_control| {
            // Byte length also bounds Ratatui's terminal-specific grapheme widths.
            if area.width > 0 && !contains_control && max_line_bytes < area.width as usize {
                let first_line = surface.scroll_row;
                let line_spans = highlight_sql_viewport_spans_at(
                    content,
                    tokens,
                    line_starts,
                    first_line,
                    area.height as usize,
                    theme,
                );
                (
                    build_modal_text_surface_lines_at(surface, line_spans, first_line, theme),
                    0,
                )
            } else {
                let line_spans = highlight_sql_viewport_spans_at(
                    content,
                    tokens,
                    line_starts,
                    0,
                    surface.content_line_count,
                    theme,
                );
                (
                    build_modal_text_surface_lines(surface, line_spans, theme),
                    surface.scroll_row,
                )
            }
        },
    );

    let flash_active = state.flash_timers.is_active(FlashId::SqlModal, now);
    apply_yank_flash(&mut lines, flash_active, theme);

    render_modal_text_surface_window(frame, area, surface, lines, paragraph_scroll_row);
    None
}
