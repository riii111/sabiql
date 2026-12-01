use crate::primitives::atoms::render_empty_state;
use std::sync::Arc;

use ratatui::Frame;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget, Wrap};
use unicode_casefold::UnicodeCaseFold;

use crate::app::model::app_state::AppState;
use crate::app::model::shared::detail_view::{DetailContentState, DetailDisplayMode};
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::model::shared::render_output::CellDetailViewport;
use crate::app::update::input::keymap::{HintSurface, KeyContext, cell_detail_hints};
use crate::features::browse::detail_view::{render_detail_search, search_match_status};
use crate::primitives::atoms::apply_yank_flash;
use crate::primitives::molecules::{FooterHintBar, render_modal};
use crate::theme::ThemePalette;

#[derive(Default)]
pub(crate) struct CellDetail {
    page: Option<DetailPage>,
}

struct DetailPage {
    content: Arc<DetailContentState>,
    highlight: Option<(usize, String)>,
    theme: ThemePalette,
    flash: bool,
    first_row: usize,
    buffer: Buffer,
}

impl CellDetail {
    pub(crate) fn render(
        &mut self,
        frame: &mut Frame,
        state: &AppState,
        now: std::time::Instant,
        theme: &ThemePalette,
    ) -> Option<CellDetailViewport> {
        if !state.cell_detail.is_active() {
            return None;
        }

        let title = if state.er_failure_previous_detail.is_some() {
            " ER diagram failures ".to_string()
        } else {
            format!(
                " Cell Detail \u{2500}\u{2500} {}",
                state.cell_detail.column_name()
            )
        };
        let hints = cell_detail_hints(HintSurface::Border, &KeyContext::from_state(state));
        let (_area, inner) = render_modal(
            frame,
            Constraint::Percentage(80),
            Constraint::Percentage(70),
            &title,
            FooterHintBar::new(hints),
            theme,
        );

        let (content_area, status_area, search_area) = if state.cell_detail.search().is_active() {
            let [content_area, status_area, search_area] = Layout::vertical([
                Constraint::Min(1),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .areas(inner);
            (content_area, status_area, Some(search_area))
        } else {
            let [content_area, status_area] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
            (content_area, status_area, None)
        };

        self.render_content(frame, content_area, state, now, theme);
        Self::render_status(frame, status_area, state, theme);
        if let Some(search_area) = search_area {
            Self::render_search(frame, search_area, state, theme);
        }

        Some(CellDetailViewport {
            visible_rows: content_area.height as usize,
            viewport_width: content_area.width as usize,
        })
    }

    fn render_content(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        now: std::time::Instant,
        theme: &ThemePalette,
    ) {
        if area.is_empty() {
            return;
        }
        let detail = &state.cell_detail;
        let scroll = usize::from(detail.scroll_offset() as u16);
        let search = detail.search();
        let highlight = search
            .matches()
            .get(search.current_match())
            .map(|&pos| (pos, search.input().content()));
        let flash = state.flash_timers.is_active(FlashId::CellDetail, now);
        if detail.content().is_empty() {
            self.page = None;
            let style = if flash {
                crate::primitives::atoms::yank_flash_style(theme)
            } else {
                Style::default().fg(theme.semantic.text.placeholder)
            };
            render_empty_state(frame, area, "No content", style);
            return;
        }
        let page = self
            .page
            .take_if(|page| {
                Arc::ptr_eq(&page.content, detail.shared_content())
                    && page.buffer.area.width == area.width
                    && scroll >= page.first_row
                    && scroll + usize::from(area.height)
                        <= page.first_row + usize::from(page.buffer.area.height)
                    && page.theme == *theme
                    && page.flash == flash
                    && page
                        .highlight
                        .as_ref()
                        .map(|(pos, query)| (*pos, query.as_str()))
                        == highlight
            })
            .unwrap_or_else(|| {
                // Ratatui wraps an entire logical line at once, so retain adjacent rows for repeated scrolls.
                let height = page_height(detail.content(), area, scroll);
                let padding = (height - area.height) / 2;
                let first_row = scroll.saturating_sub(usize::from(padding));
                let bounds = Rect::new(0, 0, area.width, height);
                let mut buffer = Buffer::empty(bounds);
                let mut lines = content_lines(state, first_row + usize::from(height), theme);
                apply_yank_flash(&mut lines, flash, theme);
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((first_row as u16, 0))
                    .style(Style::default().fg(theme.semantic.text.primary))
                    .render(bounds, &mut buffer);
                DetailPage {
                    content: Arc::clone(detail.shared_content()),
                    highlight: highlight.map(|(pos, query)| (pos, query.to_owned())),
                    theme: *theme,
                    flash,
                    first_row,
                    buffer,
                }
            });
        let width = usize::from(area.width);
        let dst = frame.buffer_mut();
        for (row, y) in (area.top()..area.bottom()).enumerate() {
            let source = (scroll - page.first_row + row) * width;
            let target = dst.index_of(area.x, y);
            dst.content[target..target + width]
                .clone_from_slice(&page.buffer.content[source..source + width]);
        }
        self.page = Some(page);
    }

    fn render_status(frame: &mut Frame, area: Rect, state: &AppState, theme: &ThemePalette) {
        let search = state.cell_detail.search();
        let status = if search.is_active() {
            search_match_status(search)
        } else if state.cell_detail.display_mode() == DetailDisplayMode::FormattedJson {
            format!(
                "Formatted JSON | {} chars raw",
                state.cell_detail.original_content().chars().count()
            )
        } else {
            format!("{} chars", state.cell_detail.content().chars().count())
        };

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                status,
                Style::default().fg(theme.semantic.text.muted),
            ))),
            area,
        );
    }

    fn render_search(frame: &mut Frame, area: Rect, state: &AppState, theme: &ThemePalette) {
        render_detail_search(frame, area, state.cell_detail.search(), theme);
    }
}

fn page_height(content: &str, area: Rect, scroll: usize) -> u16 {
    let height = area.height.saturating_mul(3);
    let visible_end = scroll + usize::from(area.height);
    let page_end =
        scroll.saturating_sub(usize::from((height - area.height) / 2)) + usize::from(height);
    let width = usize::from(area.width);
    let page_cells = usize::from(height) * width;
    let mut row = 0;
    let lines = content.split('\n').take(page_end);
    let Some((last_long, _)) = lines
        .clone()
        .enumerate()
        .filter(|(_, line)| line.len() > page_cells)
        .last()
    else {
        return height;
    };
    for (index, line) in lines.enumerate() {
        if line.len() > page_cells && row >= visible_end {
            // WordWrapper consumes a whole logical line even if only one more screen row is needed.
            return area.height;
        }
        if index == last_long {
            break;
        }
        if line.len() <= width {
            row += 1;
        } else {
            let needed = (page_end - row) * width;
            if line.len() >= needed && fills_wrapped_cells(line, width, needed) {
                break;
            }
            row += Paragraph::new(line)
                .wrap(Wrap { trim: false })
                .line_count(area.width);
        }
        if row >= page_end {
            break;
        }
    }
    height
}

fn fills_wrapped_cells(line: &str, width: usize, needed: usize) -> bool {
    let mut cells = 0;
    for grapheme in Span::raw(line).styled_graphemes(Style::default()) {
        let size = usize::from(grapheme.symbol.cell_width());
        // Word wrapping can discard whitespace and symbols wider than an entire row.
        if size <= width && !grapheme.is_whitespace() {
            cells += size;
            if cells >= needed {
                return true;
            }
        }
    }
    false
}

fn content_lines<'a>(state: &'a AppState, max_lines: usize, theme: &ThemePalette) -> Vec<Line<'a>> {
    let content = state.cell_detail.content();
    let current_match = state
        .cell_detail
        .search()
        .matches()
        .get(state.cell_detail.search().current_match())
        .copied();
    let query = state.cell_detail.search().input().content();
    let mut char_offset = 0;

    content
        .split('\n')
        .take(max_lines)
        .map(|line| {
            let line_len = line.chars().count();
            let line_start = char_offset;
            let line_end = line_start + line_len;
            char_offset = line_end + 1;

            match current_match {
                Some(pos) if !query.is_empty() && pos >= line_start && pos < line_end => {
                    highlighted_line(line, pos - line_start, query, theme)
                }
                _ => Line::from(Span::raw(line)),
            }
        })
        .collect()
}

fn highlighted_line(
    line: &str,
    match_start: usize,
    query: &str,
    theme: &ThemePalette,
) -> Line<'static> {
    let match_len = folded_match_len(line, match_start, query);
    let mut before = String::new();
    let mut matched = String::new();
    let mut after = String::new();

    for (idx, ch) in line.chars().enumerate() {
        if idx < match_start {
            before.push(ch);
        } else if idx < match_start + match_len {
            matched.push(ch);
        } else {
            after.push(ch);
        }
    }

    Line::from(vec![
        Span::raw(before),
        Span::styled(
            matched,
            Style::default()
                .fg(theme.semantic.text.primary)
                .bg(theme.semantic.text.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(after),
    ])
}

fn folded_match_len(line: &str, match_start: usize, query: &str) -> usize {
    let target_len = query.case_fold().collect::<String>().chars().count();
    let mut folded_len = 0;
    let mut original_len = 0;

    for ch in line.chars().skip(match_start) {
        folded_len += ch.case_fold().count();
        original_len += 1;
        if folded_len >= target_len {
            break;
        }
    }

    original_len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_scroll_matches_a_fresh_paragraph_after_resize_and_search() {
        use crate::app::model::shared::detail_view::ReadOnlyDetailState;
        use crate::app::update::action::{ScrollAmount, ScrollDirection};
        use crate::theme::DEFAULT_THEME;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let content = (0..50)
            .map(|i| format!("row {i}: 👩‍💻 é"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut state = AppState::new("test".into());
        state.cell_detail =
            ReadOnlyDetailState::open(0, 0, "value".into(), content.clone(), content);
        let mut terminal = Terminal::new(TestBackend::new(60, 10)).unwrap();
        let mut detail = CellDetail::default();
        let now = std::time::Instant::now();
        for (width, movement, highlight) in [
            (15, ScrollAmount::ToStart, false),
            (15, ScrollAmount::Line, false),
            (15, ScrollAmount::Line, true),
            (32, ScrollAmount::ToEnd, false),
        ] {
            let area = Rect::new(3, 2, width, 5);
            state
                .cell_detail
                .set_viewport_metrics(5, usize::from(width));
            state.cell_detail.scroll(ScrollDirection::Down, movement);
            if highlight {
                let row = state.cell_detail.content().find("row 3").unwrap();
                let pos = state.cell_detail.content()[..row].chars().count();
                let search = state.cell_detail.search_mut();
                search.input_mut().insert_str("row");
                search.set_matches(vec![pos]);
            }
            let mut expected = Buffer::empty(Rect::new(0, 0, 60, 10));
            Paragraph::new(content_lines(&state, usize::MAX, &DEFAULT_THEME))
                .wrap(Wrap { trim: false })
                .scroll((state.cell_detail.scroll_offset() as u16, 0))
                .style(Style::default().fg(DEFAULT_THEME.semantic.text.primary))
                .render(area, &mut expected);
            let frame = terminal
                .draw(|f| {
                    detail.render_content(f, area, &state, now, &DEFAULT_THEME);
                })
                .unwrap();
            assert_eq!(frame.buffer, &expected);
        }
    }

    #[test]
    fn scrolling_across_a_wrapped_line_keeps_the_bottom_row_visible() {
        use std::time::Instant;

        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        use crate::app::model::shared::detail_view::ReadOnlyDetailState;
        use crate::app::update::action::{ScrollAmount, ScrollDirection};
        use crate::theme::DEFAULT_THEME;

        let mut state = AppState::new("test".into());
        let text = "1234567890\nabc\n\nlast\nfinal\nafter";
        state.cell_detail =
            ReadOnlyDetailState::open(0, 0, "body".into(), text.into(), text.into());
        state.cell_detail.set_viewport_metrics(3, 5);
        state
            .cell_detail
            .scroll(ScrollDirection::Down, ScrollAmount::FullPage);

        let mut terminal = Terminal::new(TestBackend::new(5, 3)).unwrap();
        terminal
            .draw(|frame| {
                CellDetail::default().render_content(
                    frame,
                    frame.area(),
                    &state,
                    Instant::now(),
                    &DEFAULT_THEME,
                );
            })
            .unwrap();
        let text_style = Style::default().fg(DEFAULT_THEME.semantic.text.primary);
        terminal.backend().assert_buffer_lines(
            ["     ", "last ", "final"].map(|text| Line::styled(text, text_style)),
        );
    }

    #[test]
    fn page_prefetch_waits_until_a_long_line_is_visible() {
        let content = format!("{}{}", "short\n".repeat(30), "x".repeat(10_000));
        let area = Rect::new(0, 0, 90, 24);
        assert_eq!(page_height(&content, area, 6), 24);
        assert_eq!(page_height(&content, area, 7), 72);
        let consecutive = format!("{}\n{}", "x".repeat(10_000), "y".repeat(10_000));
        assert_eq!(page_height(&consecutive, area, 1), 72);
        let control = format!("{}\n{}", "\x1b[31mX\x1b[0m".repeat(650), "y".repeat(10_000));
        assert_eq!(page_height(&control, area, 0), 24);
    }

    #[test]
    fn folded_match_len_keeps_sharp_s_to_one_original_char() {
        assert_eq!(folded_match_len("straße", 4, "ss"), 1);
    }

    #[test]
    fn folded_match_len_keeps_ascii_query_length() {
        assert_eq!(folded_match_len("alphabet", 2, "pha"), 3);
    }
}
