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

        let flash_active = state.flash_timers.is_active(FlashId::JsonDetail, now);
        if let Some(visible_content) = Self::visible_editor_content(
            surface,
            content_area.height as usize,
            content_area.width as usize,
        ) {
            let visible_surface = Self::visible_editor_surface(
                surface,
                visible_content,
                content_area.height as usize,
            );
            let line_spans = visible_content.lines().map(|line| vec![Span::raw(line)]);
            let mut lines = build_modal_text_surface_lines(visible_surface, line_spans, theme);
            apply_yank_flash(&mut lines, flash_active, theme);
            render_modal_text_surface(frame, content_area, visible_surface, lines);
        } else {
            // Paragraph scrolls in wrapped rows, so it still needs the prefix before the viewport.
            let max_lines = usize::from(scroll_row as u16) + usize::from(content_area.height);
            let line_spans = content
                .lines()
                .take(max_lines)
                .map(|line| vec![Span::raw(line)]);
            let mut lines = build_modal_text_surface_lines(surface, line_spans, theme);
            apply_yank_flash(&mut lines, flash_active, theme);
            render_modal_text_surface(frame, content_area, surface, lines);
        }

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

    fn visible_editor_content(
        surface: ModalTextSurface<'_>,
        visible_rows: usize,
        visible_width: usize,
    ) -> Option<&str> {
        if surface.content.is_empty()
            || visible_width == 0
            || surface.scroll_row > u16::MAX as usize
        {
            return None;
        }

        let visible_end = surface.scroll_row.saturating_add(visible_rows);
        let mut byte_offset = 0;
        let mut visible_start = None;
        let mut visible_end_byte = None;
        for (row, line_with_ending) in surface
            .content
            .split_inclusive('\n')
            .enumerate()
            .take(visible_end)
        {
            if line_with_ending.contains("\r\n") {
                return None;
            }
            let line = line_with_ending
                .strip_suffix('\n')
                .unwrap_or(line_with_ending);
            if line.chars().any(char::is_control) || line.len() > visible_width {
                return None;
            }

            let next_offset = byte_offset + line_with_ending.len();
            if row == surface.scroll_row {
                visible_start = Some(byte_offset);
            }
            if row >= surface.scroll_row {
                visible_end_byte = Some(next_offset);
            }
            byte_offset = next_offset;
        }

        let (Some(start), Some(end)) = (visible_start, visible_end_byte) else {
            return None;
        };
        surface.content.get(start..end)
    }

    fn visible_editor_surface<'a>(
        surface: ModalTextSurface<'a>,
        content: &'a str,
        visible_rows: usize,
    ) -> ModalTextSurface<'a> {
        let cursor_visible = (surface.scroll_row..surface.scroll_row.saturating_add(visible_rows))
            .contains(&surface.cursor_row);
        ModalTextSurface {
            content,
            content_line_count: content.lines().count(),
            cursor_row: if cursor_visible {
                surface.cursor_row - surface.scroll_row
            } else {
                usize::MAX
            },
            cursor_col: surface.cursor_col,
            scroll_row: 0,
            cursor_kind: if cursor_visible {
                surface.cursor_kind
            } else {
                CursorKind::Block
            },
            empty_placeholder: surface.empty_placeholder,
            base_style: surface.base_style,
            current_line_style: surface.current_line_style,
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
    use ratatui::layout::Position;
    use ratatui::style::Color;
    use unicode_width::UnicodeWidthStr;

    fn test_surface(
        content: &str,
        cursor_row: usize,
        cursor_col: usize,
        scroll_row: usize,
        cursor_kind: CursorKind,
    ) -> ModalTextSurface<'_> {
        ModalTextSurface {
            content,
            content_line_count: content.lines().count(),
            cursor_row,
            cursor_col,
            scroll_row,
            cursor_kind,
            empty_placeholder: " Enter JSON...",
            base_style: Style::default(),
            current_line_style: Style::default().bg(Color::Blue),
        }
    }

    fn reference_lines(surface: ModalTextSurface<'_>) -> Vec<Line<'static>> {
        let line_spans: Vec<Vec<Span<'static>>> = surface
            .content
            .lines()
            .map(|line| vec![Span::raw(line.to_owned())])
            .collect();
        build_modal_text_surface_lines(surface, line_spans, &DEFAULT_THEME)
    }

    #[test]
    fn visible_lines_match_full_renderer_after_scroll_with_cursor() {
        let surface = test_surface(
            "one\n世界 e\u{301} 🚀\nthree\nfour",
            1,
            3,
            1,
            CursorKind::Block,
        );
        let expected = reference_lines(surface)
            .into_iter()
            .skip(surface.scroll_row)
            .take(2)
            .collect::<Vec<_>>();

        let visible_content = JsonDetail::visible_editor_content(surface, 2, 20).unwrap();
        let local_surface = JsonDetail::visible_editor_surface(surface, visible_content, 2);
        let actual = reference_lines(local_surface);

        assert_eq!(actual, expected);
    }

    #[test]
    fn visible_lines_match_full_renderer_for_trailing_newline_cursor() {
        let surface = test_surface("one\ntwo\n", 2, 0, 1, CursorKind::Insert);
        let expected = reference_lines(surface)
            .into_iter()
            .skip(surface.scroll_row)
            .take(2)
            .collect::<Vec<_>>();

        let visible_content = JsonDetail::visible_editor_content(surface, 2, 12).unwrap();
        let local_surface = JsonDetail::visible_editor_surface(surface, visible_content, 2);
        let actual = reference_lines(local_surface);

        assert_eq!(actual, expected);
    }

    #[test]
    fn visible_blank_json_row_matches_full_renderer_and_yank_style() {
        for cursor_kind in [CursorKind::Insert, CursorKind::Block] {
            let surface = test_surface("[\n\n0\n]", 1, 0, 1, cursor_kind);
            let visible_content = JsonDetail::visible_editor_content(surface, 1, 3).unwrap();
            assert_eq!(visible_content, "\n");

            let visible_surface = JsonDetail::visible_editor_surface(surface, visible_content, 1);
            let visible_spans = visible_content
                .lines()
                .map(|line| vec![Span::raw(line)])
                .collect::<Vec<_>>();
            let mut actual =
                build_modal_text_surface_lines(visible_surface, visible_spans, &DEFAULT_THEME);
            let mut expected = reference_lines(surface)
                .into_iter()
                .skip(surface.scroll_row)
                .take(1)
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{cursor_kind:?}");

            apply_yank_flash(&mut actual, true, &DEFAULT_THEME);
            apply_yank_flash(&mut expected, true, &DEFAULT_THEME);
            assert_eq!(actual, expected, "{cursor_kind:?} with yank flash");
        }

        let content = "[\n\n0\n]";
        let mut state = AppState::new("test".to_string());
        let editor = state.json_detail.editor_mut();
        editor.set_content_with_cursor(content.to_string(), 2);
        editor.update_scroll(1);

        let mut actual = Terminal::new(TestBackend::new(4, 1)).unwrap();
        actual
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

        let surface = ModalTextSurface {
            content,
            content_line_count: content.lines().count(),
            cursor_row: 1,
            cursor_col: 0,
            scroll_row: 1,
            cursor_kind: CursorKind::Insert,
            empty_placeholder: " Enter JSON...",
            base_style: Style::default().fg(DEFAULT_THEME.semantic.text.primary),
            current_line_style: Style::default().bg(DEFAULT_THEME.component.editor.current_line_bg),
        };
        let mut expected = Terminal::new(TestBackend::new(3, 1)).unwrap();
        expected
            .draw(|frame| {
                render_modal_text_surface(frame, frame.area(), surface, reference_lines(surface));
            })
            .unwrap();

        assert_eq!(buffer_rows(&actual, 3, 1), buffer_rows(&expected, 3, 1));
        assert_eq!(actual.get_cursor_position().unwrap(), Position::new(0, 0));
        assert_eq!(
            actual.get_cursor_position().unwrap(),
            expected.get_cursor_position().unwrap()
        );
    }

    fn buffer_rows(terminal: &Terminal<TestBackend>, width: u16, height: u16) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width).fold(String::new(), |mut row, x| {
                    row.push_str(buffer[(x, y)].symbol());
                    row
                })
            })
            .collect()
    }

    #[test]
    fn wrapped_json_prefix_keeps_ratatui_grapheme_width_after_scroll() {
        for key in ["ｶﾞ", "لا"] {
            let content = format!("{{\"{key}\":0,\n\"a\":2,\n\"b\":3\n}}");
            let first_line = content.lines().next().unwrap();
            let visible_width = UnicodeWidthStr::width(first_line) as u16;
            assert!(first_line.len() > visible_width as usize, "{key:?}");
            let cursor = content[..content.find("\"b\"").unwrap()].chars().count();
            let mut state = AppState::new("test".to_string());
            let editor = state.json_detail.editor_mut();
            editor.set_content_with_cursor(content.clone(), cursor);
            editor.update_scroll(2);
            assert_eq!(editor.scroll_row(), 1);

            let terminal_width = visible_width + 1;
            let mut actual = Terminal::new(TestBackend::new(terminal_width, 2)).unwrap();
            actual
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

            let mut expected = Terminal::new(TestBackend::new(terminal_width, 2)).unwrap();
            expected
                .draw(|frame| {
                    let surface = test_surface(&content, 2, 0, 1, CursorKind::Insert);
                    render_modal_text_surface(
                        frame,
                        Rect::new(0, 0, visible_width, 2),
                        surface,
                        reference_lines(surface),
                    );
                })
                .unwrap();

            assert_eq!(
                buffer_rows(&actual, visible_width, 2),
                buffer_rows(&expected, visible_width, 2),
                "{key:?}"
            );
        }
    }

    #[test]
    fn crlf_cursor_position_matches_full_renderer() {
        let content = "[0,\r\n1]";
        let cursor = content[..content.find("1]").unwrap()].chars().count();
        let surface = test_surface(content, 1, 0, 0, CursorKind::Insert);
        assert!(JsonDetail::visible_editor_content(surface, 3, 3).is_none());

        let mut state = AppState::new("test".to_string());
        let editor = state.json_detail.editor_mut();
        editor.set_content_with_cursor(content.to_string(), cursor);
        editor.update_scroll(3);
        assert_eq!(editor.cursor_to_position(), (1, 0));

        let mut actual = Terminal::new(TestBackend::new(3, 3)).unwrap();
        actual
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

        let mut expected = Terminal::new(TestBackend::new(3, 3)).unwrap();
        expected
            .draw(|frame| {
                render_modal_text_surface(frame, frame.area(), surface, reference_lines(surface));
            })
            .unwrap();

        assert_eq!(buffer_rows(&actual, 3, 3), buffer_rows(&expected, 3, 3));
        assert_eq!(
            actual.get_cursor_position().unwrap(),
            expected.get_cursor_position().unwrap()
        );
        assert_eq!(expected.get_cursor_position().unwrap(), Position::new(0, 2));
        assert_eq!(actual.get_cursor_position().unwrap(), Position::new(0, 2));
    }

    #[test]
    fn control_characters_use_full_renderer() {
        let surface = test_surface("a\tb\nvisible", 1, 0, 1, CursorKind::Insert);

        assert!(JsonDetail::visible_editor_content(surface, 1, 8).is_none());
    }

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
