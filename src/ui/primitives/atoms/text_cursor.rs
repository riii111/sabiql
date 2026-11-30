use std::cmp::Ordering;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::theme::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorKind {
    Block,
    Insert,
}

impl CursorKind {
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Block => " ",
            Self::Insert => "\u{258f}",
        }
    }
}

fn cursor_style_for(kind: CursorKind, theme: &ThemePalette) -> Style {
    match kind {
        CursorKind::Block => theme.block_cursor_style(),
        CursorKind::Insert => theme.insert_cursor_style(),
    }
}

pub(crate) fn text_cursor_spans(
    content: &str,
    cursor: usize,
    viewport_offset: usize,
    visible_width: usize,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    text_cursor_spans_with_kind(
        content,
        cursor,
        viewport_offset,
        visible_width,
        CursorKind::Block,
        theme,
    )
}

pub(crate) fn text_cursor_spans_with_kind(
    content: &str,
    cursor: usize,
    viewport_offset: usize,
    visible_width: usize,
    kind: CursorKind,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    if visible_width == 0 {
        return vec![];
    }

    let block_at_end = matches!(kind, CursorKind::Block) && content.chars().nth(cursor).is_none();
    let text_width = if block_at_end {
        visible_width.saturating_sub(1)
    } else {
        visible_width
    };
    let mut char_index = 0usize;
    let mut used = 0usize;
    let mut visible = Vec::new();
    for grapheme in content.graphemes(true) {
        let start = char_index;
        char_index += grapheme.chars().count();
        if char_index <= viewport_offset {
            continue;
        }
        let next = used.saturating_add(UnicodeWidthStr::width(grapheme));
        if next > text_width {
            break;
        }
        used = next;
        visible.push((start, char_index, grapheme));
    }
    let cursor_style = cursor_style_for(kind, theme);
    let text = |slice: &[(usize, usize, &str)]| slice.iter().map(|g| g.2).collect::<String>();
    match kind {
        CursorKind::Block if block_at_end => vec![
            Span::raw(text(&visible)),
            Span::styled(kind.glyph(), cursor_style),
        ],
        CursorKind::Block => {
            if let Some(index) = visible
                .iter()
                .position(|&(start, end, _)| start <= cursor && cursor < end)
            {
                vec![
                    Span::raw(text(&visible[..index])),
                    Span::styled(visible[index].2.to_string(), cursor_style),
                    Span::raw(text(&visible[index + 1..])),
                ]
            } else {
                vec![Span::raw(text(&visible))]
            }
        }
        CursorKind::Insert => vec![Span::raw(text(&visible))],
    }
}

pub(crate) fn insert_cursor_span_with_kind<'a>(
    spans: Vec<Span<'a>>,
    cursor_col: usize,
    kind: CursorKind,
    theme: &ThemePalette,
) -> Vec<Span<'a>> {
    let cursor_style = cursor_style_for(kind, theme);
    let mut output = Vec::new();
    let mut remaining = cursor_col;
    let mut iter = spans.into_iter().peekable();

    while let Some(span) = iter.next() {
        let content = span.content.as_ref();
        let len = content.chars().count();

        if remaining > len {
            remaining -= len;
            output.push(span);
            continue;
        }

        if remaining == len {
            output.push(span);
            if iter.peek().is_none() && matches!(kind, CursorKind::Block) {
                output.push(Span::styled(kind.glyph(), cursor_style));
                return output;
            }

            if iter.peek().is_none() {
                return output;
            }

            if matches!(kind, CursorKind::Insert) {
                output.extend(iter);
                return output;
            }

            remaining = 0;
            continue;
        }

        let (before, current, after) = split_at_cursor(content, remaining);
        if !before.is_empty() {
            output.push(Span::styled(before, span.style));
        }

        match kind {
            CursorKind::Block => {
                output.push(Span::styled(current, span.style.patch(cursor_style)));
                if !after.is_empty() {
                    output.push(Span::styled(after, span.style));
                }
            }
            CursorKind::Insert => {
                let mut remainder = current;
                remainder.push_str(&after);
                if !remainder.is_empty() {
                    output.push(Span::styled(remainder, span.style));
                }
                output.extend(iter);
                return output;
            }
        }
        output.extend(iter);
        return output;
    }

    if matches!(kind, CursorKind::Block) {
        output.push(Span::styled(kind.glyph(), cursor_style));
    }
    output
}

pub(crate) fn set_terminal_cursor(
    frame: &mut Frame,
    area: Rect,
    content: &str,
    cursor_row: usize,
    cursor_col: usize,
    scroll_row: usize,
    x_offset: u16,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let available_width = area.width.saturating_sub(x_offset) as usize;
    if available_width == 0 {
        return;
    }

    let Some((visible_row, visible_col)) =
        visual_cursor_position(content, cursor_row, cursor_col, scroll_row, available_width)
    else {
        return;
    };
    if visible_row >= area.height as usize {
        return;
    }

    let x = area
        .x
        .saturating_add(x_offset)
        .saturating_add(visible_col as u16)
        .min(area.right().saturating_sub(1));
    let y = area.y.saturating_add(visible_row as u16);

    frame.set_cursor_position((x, y));
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ModalTextSurface<'a> {
    pub(crate) content: &'a str,
    pub(crate) content_line_count: usize,
    pub(crate) cursor_row: usize,
    pub(crate) cursor_col: usize,
    pub(crate) scroll_row: usize,
    pub(crate) cursor_kind: CursorKind,
    pub(crate) empty_placeholder: &'a str,
    pub(crate) base_style: Style,
    pub(crate) current_line_style: Style,
}

pub(crate) fn build_modal_text_surface_lines<'a>(
    surface: ModalTextSurface<'_>,
    line_spans: impl IntoIterator<Item = Vec<Span<'a>>>,
    theme: &ThemePalette,
) -> Vec<Line<'a>> {
    let placeholder_span = placeholder_span(surface.cursor_kind, theme);

    let mut lines = if surface.content.is_empty() {
        vec![
            Line::from(vec![
                placeholder_span.clone(),
                Span::styled(
                    surface.empty_placeholder.to_string(),
                    Style::default().fg(theme.semantic.text.placeholder),
                ),
            ])
            .style(surface.current_line_style),
        ]
    } else {
        line_spans
            .into_iter()
            .enumerate()
            .map(|(row, spans)| {
                if row == surface.cursor_row {
                    let spans = insert_cursor_span_with_kind(
                        spans,
                        surface.cursor_col,
                        surface.cursor_kind,
                        theme,
                    );
                    Line::from(spans).style(surface.current_line_style)
                } else {
                    Line::from(spans)
                }
            })
            .collect()
    };

    if surface.content.ends_with('\n') && surface.cursor_row == surface.content_line_count {
        lines.push(Line::from(vec![placeholder_span]).style(surface.current_line_style));
    }

    lines
}

pub(crate) fn build_modal_text_surface_lines_at<'a>(
    surface: ModalTextSurface<'_>,
    line_spans: Vec<Vec<Span<'a>>>,
    first_line: usize,
    theme: &ThemePalette,
) -> Vec<Line<'a>> {
    if surface.content.is_empty() && first_line != 0 {
        return vec![];
    }

    let window_surface = ModalTextSurface {
        cursor_row: surface
            .cursor_row
            .checked_sub(first_line)
            .unwrap_or(usize::MAX),
        content_line_count: surface.content_line_count.saturating_sub(first_line),
        scroll_row: 0,
        ..surface
    };
    build_modal_text_surface_lines(window_surface, line_spans, theme)
}

pub(crate) fn render_modal_text_surface(
    frame: &mut Frame,
    area: Rect,
    surface: ModalTextSurface<'_>,
    lines: Vec<Line<'_>>,
) {
    render_modal_text_surface_window(frame, area, surface, lines, surface.scroll_row);
}

pub(crate) fn render_modal_text_surface_window(
    frame: &mut Frame,
    area: Rect,
    surface: ModalTextSurface<'_>,
    lines: Vec<Line<'_>>,
    paragraph_scroll_row: usize,
) {
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((paragraph_scroll_row as u16, 0))
            .style(surface.base_style),
        area,
    );

    if matches!(surface.cursor_kind, CursorKind::Insert) {
        set_terminal_cursor(
            frame,
            area,
            surface.content,
            surface.cursor_row,
            surface.cursor_col,
            surface.scroll_row,
            0,
        );
    }
}

fn display_width_up_to_char(text: &str, cursor_col: usize) -> u16 {
    let byte_idx = text
        .char_indices()
        .nth(cursor_col)
        .map_or(text.len(), |(idx, _)| idx);
    UnicodeWidthStr::width(&text[..byte_idx]).min(u16::MAX as usize) as u16
}

fn placeholder_span(kind: CursorKind, theme: &ThemePalette) -> Span<'static> {
    match kind {
        CursorKind::Block => Span::styled(kind.glyph(), cursor_style_for(kind, theme)),
        CursorKind::Insert => Span::raw(" "),
    }
}

fn visual_cursor_position(
    content: &str,
    cursor_row: usize,
    cursor_col: usize,
    scroll_row: usize,
    available_width: usize,
) -> Option<(usize, usize)> {
    if available_width == 0 || cursor_row < scroll_row {
        return None;
    }

    let mut wrapped_rows_before_cursor = 0;
    let mut current_line = "";

    for (row, line) in content.split('\n').enumerate() {
        if row < scroll_row {
            continue;
        }

        match row.cmp(&cursor_row) {
            Ordering::Less => {
                wrapped_rows_before_cursor += wrapped_visual_rows(line, available_width);
            }
            Ordering::Equal => {
                current_line = line;
                break;
            }
            Ordering::Greater => return None,
        }
    }

    let cursor_display_width = display_width_up_to_char(current_line, cursor_col) as usize;

    Some((
        wrapped_rows_before_cursor + cursor_display_width / available_width,
        cursor_display_width % available_width,
    ))
}

fn wrapped_visual_rows(line: &str, available_width: usize) -> usize {
    UnicodeWidthStr::width(line)
        .max(1)
        .div_ceil(available_width)
}

fn split_at_cursor(text: &str, cursor_col: usize) -> (String, String, String) {
    let mut before = String::new();
    let mut current = String::new();
    let mut after = String::new();

    for (idx, ch) in text.chars().enumerate() {
        match idx.cmp(&cursor_col) {
            Ordering::Less => before.push(ch),
            Ordering::Equal => current.push(ch),
            Ordering::Greater => after.push(ch),
        }
    }

    (before, current, after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DEFAULT_THEME;
    use ratatui::style::Modifier;
    use rstest::rstest;

    fn spans_to_strings(spans: &[Span<'_>]) -> Vec<String> {
        spans.iter().map(|s| s.content.to_string()).collect()
    }

    mod display_geometry {
        use super::*;

        #[test]
        fn display_width_uses_terminal_cell_width() {
            assert_eq!(display_width_up_to_char("a語b", 0), 0);
            assert_eq!(display_width_up_to_char("a語b", 1), 1);
            assert_eq!(display_width_up_to_char("a語b", 2), 3);
            assert_eq!(display_width_up_to_char("a語b", 3), 4);
        }

        #[test]
        fn visual_cursor_position_wraps_with_display_width() {
            assert_eq!(visual_cursor_position("a語b", 0, 2, 0, 2), Some((1, 1)));
        }
    }

    mod text_cursor_spans {
        use super::*;

        mod block_cursor {
            use super::*;

            #[test]
            fn grapheme_cursor_tracks_single_line_edits() {
                use crate::app::model::shared::cursor::CursorMove;
                use crate::app::model::shared::text_input::TextInputState;
                let mut input = TextInputState::new("e\u{301}👩‍💻x", 0);
                input.move_cursor(CursorMove::Right);
                let spans =
                    text_cursor_spans(input.content(), input.cursor(), 0, 10, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec!["e\u{301}", "👩‍💻", "x"]);
                input.delete();
                let spans =
                    text_cursor_spans(input.content(), input.cursor(), 0, 10, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec!["e\u{301}", "x", ""]);
                input.backspace();
                assert_eq!(input.content(), "x");
            }

            #[test]
            fn cursor_at_beginning() {
                let spans = text_cursor_spans("abc", 0, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["", "a", "bc"]);
            }

            #[test]
            fn cursor_at_middle() {
                let spans = text_cursor_spans("abc", 1, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["a", "b", "c"]);
            }

            #[test]
            fn cursor_at_end() {
                let spans = text_cursor_spans("abc", 3, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["abc", " "]);
            }

            #[test]
            fn empty_string() {
                let spans = text_cursor_spans("", 0, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["", " "]);
            }

            #[test]
            fn multibyte_characters() {
                let spans = text_cursor_spans("あいう", 1, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["あ", "い", "う"]);
            }

            #[test]
            fn all_positions_return_consistent_cursor_style() {
                let at_start = text_cursor_spans("abc", 0, 0, usize::MAX, &DEFAULT_THEME);
                let at_middle = text_cursor_spans("abc", 1, 0, usize::MAX, &DEFAULT_THEME);
                let at_end = text_cursor_spans("abc", 3, 0, usize::MAX, &DEFAULT_THEME);

                let cursor_start = &at_start[1];
                let cursor_middle = &at_middle[1];
                let cursor_end = at_end.last().unwrap();

                assert_eq!(cursor_start.style, cursor_middle.style);
                assert_eq!(cursor_middle.style, cursor_end.style);
            }
        }

        mod viewport {
            use super::*;

            #[test]
            fn offset_positive() {
                let spans = text_cursor_spans("abcdef", 3, 2, 3, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["c", "d", "e"]);
            }

            #[test]
            fn offset_beyond_text_length() {
                let spans = text_cursor_spans("abc", 3, 10, 5, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["", " "]);
            }

            #[test]
            fn wide_characters_and_end_cursor_fit_in_cells() {
                let spans = text_cursor_spans("日本", 2, 1, 3, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec!["本", " "]);
                let spans = text_cursor_spans("日本", 0, 0, 1, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec![""]);
            }

            #[test]
            fn joined_emoji_is_rendered_as_one_grapheme() {
                let spans = text_cursor_spans("👩‍💻", 3, 0, 3, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec!["👩‍💻", " "]);
                let spans = text_cursor_spans("👩‍💻x", 1, 1, 2, &DEFAULT_THEME);
                assert_eq!(spans_to_strings(&spans), vec!["", "👩‍💻", ""]);
            }

            #[test]
            fn visible_width_one() {
                let spans = text_cursor_spans("abc", 1, 1, 1, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["", "b", ""]);
            }

            #[test]
            fn visible_width_zero() {
                let spans = text_cursor_spans("abc", 1, 0, 0, &DEFAULT_THEME);

                assert!(spans.is_empty());
            }

            #[test]
            fn visible_width_usize_max_sentinel() {
                let spans = text_cursor_spans("hello", 2, 0, usize::MAX, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["he", "l", "lo"]);
            }

            #[test]
            fn cursor_left_of_viewport_returns_text_only() {
                let spans = text_cursor_spans("abcdef", 0, 2, 3, &DEFAULT_THEME);

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["cde"]);
            }
        }

        mod insert_mode {
            use super::*;

            #[rstest]
            #[case(0)]
            #[case(1)]
            #[case(3)]
            fn preserves_text_without_glyph(#[case] cursor: usize) {
                let spans = text_cursor_spans_with_kind(
                    "abc",
                    cursor,
                    0,
                    usize::MAX,
                    CursorKind::Insert,
                    &DEFAULT_THEME,
                );

                let texts = spans_to_strings(&spans);
                assert_eq!(texts, vec!["abc"]);
            }
        }
    }

    mod insert_cursor_span {
        use super::*;

        #[test]
        fn preserves_existing_styles_across_boundary() {
            let spans = vec![
                Span::styled(
                    "ab".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_keyword),
                ),
                Span::styled(
                    "cd".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_string),
                ),
                Span::styled(
                    "ef".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_comment),
                ),
            ];

            let inserted =
                insert_cursor_span_with_kind(spans, 2, CursorKind::Block, &DEFAULT_THEME);

            let texts: Vec<String> = inserted.iter().map(|s| s.content.to_string()).collect();
            assert_eq!(texts, vec!["ab", "c", "d", "ef"]);
            assert_eq!(
                inserted[0].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_keyword)
            );
            assert_eq!(
                inserted[1].style,
                cursor_style_for(CursorKind::Block, &DEFAULT_THEME)
            );
            assert_eq!(
                inserted[2].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_string)
            );
            assert_eq!(
                inserted[3].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_comment)
            );
        }

        #[test]
        fn uses_next_span_at_boundary() {
            let spans = vec![
                Span::styled(
                    "ab".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_keyword),
                ),
                Span::styled(
                    "cd".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_string),
                ),
            ];

            let inserted =
                insert_cursor_span_with_kind(spans, 2, CursorKind::Block, &DEFAULT_THEME);

            let texts: Vec<String> = inserted.iter().map(|s| s.content.to_string()).collect();
            assert_eq!(texts, vec!["ab", "c", "d"]);
            assert_eq!(
                inserted[0].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_keyword)
            );
            assert_eq!(
                inserted[1].style,
                cursor_style_for(CursorKind::Block, &DEFAULT_THEME)
            );
            assert_eq!(
                inserted[2].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_string)
            );
        }

        #[test]
        fn preserves_modifiers_on_cursor_character() {
            let spans = vec![Span::styled(
                "ab".to_string(),
                Style::default()
                    .fg(DEFAULT_THEME.component.syntax.sql_keyword)
                    .add_modifier(Modifier::BOLD),
            )];

            let inserted =
                insert_cursor_span_with_kind(spans, 0, CursorKind::Block, &DEFAULT_THEME);

            assert_eq!(inserted[0].content.as_ref(), "a");
            assert_eq!(inserted[0].style.bg, Some(DEFAULT_THEME.semantic.cursor.bg));
            assert_eq!(
                inserted[0].style.fg,
                Some(DEFAULT_THEME.semantic.cursor.text_fg)
            );
            assert!(inserted[0].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn at_true_end_appends_cursor_cell() {
            let spans = vec![
                Span::styled(
                    "ab".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_keyword),
                ),
                Span::styled(
                    "cd".to_string(),
                    Style::default().fg(DEFAULT_THEME.component.syntax.sql_string),
                ),
            ];

            let inserted =
                insert_cursor_span_with_kind(spans, 4, CursorKind::Block, &DEFAULT_THEME);

            let texts: Vec<String> = inserted.iter().map(|s| s.content.to_string()).collect();
            assert_eq!(texts, vec!["ab", "cd", " "]);
            assert_eq!(
                inserted[2].style,
                cursor_style_for(CursorKind::Block, &DEFAULT_THEME)
            );
        }

        #[test]
        fn with_insert_kind_preserves_text_without_glyph() {
            let spans = vec![Span::styled(
                "abcd".to_string(),
                Style::default().fg(DEFAULT_THEME.component.syntax.sql_keyword),
            )];

            let inserted =
                insert_cursor_span_with_kind(spans, 2, CursorKind::Insert, &DEFAULT_THEME);

            let texts: Vec<String> = inserted.iter().map(|s| s.content.to_string()).collect();
            assert_eq!(texts, vec!["ab", "cd"]);
            assert_eq!(
                inserted[0].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_keyword)
            );
            assert_eq!(
                inserted[1].style.fg,
                Some(DEFAULT_THEME.component.syntax.sql_keyword)
            );
        }
    }
}
