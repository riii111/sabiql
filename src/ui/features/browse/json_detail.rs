use crate::app::model::shared::input_mode::InputMode;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::model::app_state::AppState;
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::model::shared::render_output::JsonDetailLayout;
use crate::app::update::input::keymap::{KeyContext, border_hints};
use crate::features::browse::detail_view::render_detail_search;
use crate::primitives::atoms::scroll_indicator::{
    VerticalScrollParams, clamp_scroll_offset, render_vertical_scroll_indicator_bar,
};
use crate::primitives::atoms::{
    CursorKind, ModalTextSurface, apply_yank_flash, build_modal_text_surface_lines,
    render_modal_text_surface,
};
use crate::primitives::molecules::{FooterHintBar, render_modal};
use crate::theme::ThemePalette;

pub(crate) struct JsonDetail;

impl JsonDetail {
    pub(crate) fn render(
        frame: &mut Frame,
        state: &AppState,
        now: std::time::Instant,
        theme: &ThemePalette,
    ) -> Option<JsonDetailLayout> {
        if !state.json_detail.is_active() {
            return None;
        }

        let is_editing = state.input_mode() == InputMode::JsonEdit;
        let title = if is_editing {
            format!(
                " JSON Edit \u{2500}\u{2500} {} (json) ",
                state.json_detail.column_name()
            )
        } else {
            format!(
                " JSON Detail \u{2500}\u{2500} {}",
                state.json_detail.column_name()
            )
        };
        let hints = border_hints(&KeyContext::from_state(state));

        let (_area, inner) = render_modal(
            frame,
            Constraint::Percentage(80),
            Constraint::Percentage(70),
            &title,
            FooterHintBar::new(hints),
            theme,
        );

        let (editor_area, status_area, search_area) = if state.json_detail.search().is_active() {
            let [editor_area, status_area, search_area] = Layout::vertical([
                Constraint::Min(1),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .areas(inner);
            (editor_area, status_area, Some(search_area))
        } else {
            let [editor_area, status_area] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
            (editor_area, status_area, None)
        };

        Self::render_editor_content(frame, editor_area, state, is_editing, now, theme);
        Self::render_status(frame, status_area, state, theme);
        if let Some(search_area) = search_area {
            Self::render_search(frame, search_area, state, theme);
        }

        Some(JsonDetailLayout {
            editor_visible_rows: editor_area.height as usize,
        })
    }

    fn render_editor_content(
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        is_editing: bool,
        now: std::time::Instant,
        theme: &ThemePalette,
    ) {
        let editor = state.json_detail.editor();
        let content = editor.content();
        let content_line_count = editor.content_line_count();
        let total_lines = content_line_count.max(1);
        let has_vertical_scrollbar = total_lines > area.height as usize;
        let content_area = Rect {
            x: area.x,
            y: area.y,
            width: area.width.saturating_sub(u16::from(has_vertical_scrollbar)),
            height: area.height,
        };
        let scroll_row =
            clamp_scroll_offset(editor.scroll_row(), area.height as usize, total_lines);
        let (cursor_row, cursor_col) = editor.cursor_to_position();
        let cursor_kind = if is_editing {
            CursorKind::Insert
        } else {
            CursorKind::Block
        };
        let surface = ModalTextSurface {
            content,
            content_line_count,
            cursor_row,
            cursor_col,
            scroll_row,
            cursor_kind,
            empty_placeholder: if is_editing {
                " Enter JSON..."
            } else {
                " No JSON content"
            },
            base_style: Style::default().fg(theme.semantic.text.primary),
            current_line_style: Style::default().bg(theme.component.editor.current_line_bg),
        };

        // Paragraph scrolls in wrapped rows, so it still needs the prefix before the viewport.
        let max_lines = usize::from(scroll_row as u16) + usize::from(content_area.height);
        let line_spans = content
            .lines()
            .take(max_lines)
            .map(|line| vec![Span::raw(line)]);
        let mut lines = build_modal_text_surface_lines(surface, line_spans, theme);

        let flash_active = state.flash_timers.is_active(FlashId::JsonDetail, now);
        apply_yank_flash(&mut lines, flash_active, theme);

        render_modal_text_surface(frame, content_area, surface, lines);

        if has_vertical_scrollbar {
            render_vertical_scroll_indicator_bar(
                frame,
                area,
                VerticalScrollParams {
                    position: scroll_row,
                    viewport_size: area.height as usize,
                    total_items: total_lines,
                    has_horizontal_scrollbar: false,
                },
                theme,
            );
        }
    }

    fn render_status(frame: &mut Frame, area: Rect, state: &AppState, theme: &ThemePalette) {
        let mut spans = Vec::new();

        if state.json_detail.has_pending_changes() {
            spans.push(Span::styled(
                "\u{25cf} Modified  ",
                Style::default().fg(theme.semantic.status.pending),
            ));
        }

        if let Some(err) = state.json_detail.validation_error() {
            spans.push(Span::styled(
                format!("\u{2717} {err}"),
                Style::default().fg(theme.semantic.status.error),
            ));
        } else {
            spans.push(Span::styled(
                "\u{2713} Valid JSON",
                Style::default().fg(theme.semantic.status.success),
            ));
        }

        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_search(frame: &mut Frame, area: Rect, state: &AppState, theme: &ThemePalette) {
        render_detail_search(frame, area, state.json_detail.search(), theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DEFAULT_THEME;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn scrolled_editor_keeps_wrapped_rows_from_an_earlier_json_line() {
        let content =
            "[\n  \"aaaa bbbb cccc dddd\",\n  \"second\",\n  \"third\",\n  \"fourth\"\n]\n";
        let mut state = AppState::new("test".to_string());
        let editor = state.json_detail.editor_mut();
        editor.set_content_with_cursor(content.to_string(), content.find("fourth").unwrap());
        editor.update_scroll(3);
        assert_eq!(editor.scroll_row(), 2);

        let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
        terminal
            .draw(|frame| {
                JsonDetail::render_editor_content(
                    frame,
                    frame.area(),
                    &state,
                    true,
                    std::time::Instant::now(),
                    &DEFAULT_THEME,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let first_row: String = (0..12).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(first_row.contains("bbbb"), "{first_row}");
    }
}
