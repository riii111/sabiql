use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::model::explain_context::ExplainLineLayout;
use crate::app::model::shared::render_output::ExplainViewport;

// One grapheme can start at most one wrapped row, even in a one-column pane.
const MAX_CHUNK_GRAPHEMES: usize = 32_768;

fn byte_len(line: &Line<'_>) -> usize {
    line.spans.iter().map(|span| span.content.len()).sum()
}

fn wrapped_height(line: Line<'_>, width: u16) -> usize {
    Paragraph::new(line)
        .wrap(Wrap { trim: false })
        .line_count(width)
}

// Paragraph's vertical scroll is u16. Split only lines that actually exceed
// that range. Both measurement and painting use these same paragraph breaks.
fn chunks(line: &Line<'_>) -> Vec<Line<'static>> {
    let empty = Line {
        style: line.style,
        alignment: line.alignment,
        ..Line::default()
    };
    let mut chunks = Vec::new();
    let mut chunk = empty.clone();
    let mut graphemes = 0;
    for span in &line.spans {
        let mut start = 0;
        for (index, symbol) in span.content.grapheme_indices(true) {
            // Prefer a word boundary, but also bound a single unbroken value.
            if graphemes >= MAX_CHUNK_GRAPHEMES
                || (graphemes >= MAX_CHUNK_GRAPHEMES / 2 && symbol.chars().all(char::is_whitespace))
            {
                if start < index {
                    chunk.spans.push(Span::styled(
                        span.content[start..index].to_owned(),
                        span.style,
                    ));
                }
                chunks.push(std::mem::replace(&mut chunk, empty.clone()));
                start = index;
                graphemes = 0;
            }
            graphemes += 1;
        }
        if start < span.content.len() {
            chunk
                .spans
                .push(Span::styled(span.content[start..].to_owned(), span.style));
        }
    }
    chunks.push(chunk);
    chunks
}

pub(super) fn measure_line(line: Line<'_>, width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    let bytes = byte_len(&line);
    if bytes <= usize::from(width) {
        return 1;
    }
    if u16::try_from(bytes).is_ok() {
        return wrapped_height(line, width);
    }
    let height = wrapped_height(line.clone(), width);
    if u16::try_from(height).is_ok() {
        return height;
    }
    chunks(&line)
        .into_iter()
        .map(|chunk| wrapped_height(chunk, width))
        .sum()
}

pub(super) fn render_confirmation(
    frame: &mut Frame,
    area: Rect,
    lines: Vec<Line<'_>>,
    offset: usize,
) -> ExplainViewport {
    let layout = ExplainLineLayout::new(
        area.width,
        lines
            .iter()
            .cloned()
            .map(|line| measure_line(line, area.width)),
    );
    let max_scroll = layout.max_scroll(area.height);
    let (start, wrapped_offset) = layout.position(offset.min(max_scroll));
    let visible = lines
        .into_iter()
        .skip(start)
        .take(usize::from(area.height))
        .collect();
    render_lines(frame, area, visible, wrapped_offset);
    ExplainViewport { layout, max_scroll }
}

pub(super) fn render_lines(
    frame: &mut Frame,
    area: Rect,
    mut lines: Vec<Line<'_>>,
    mut wrapped_offset: usize,
) {
    if area.is_empty() {
        return;
    }
    // Work backwards so replacing a logical line does not move the remaining candidates.
    for index in (0..lines.len()).rev() {
        let line = &lines[index];
        if u16::try_from(byte_len(line)).is_ok()
            || u16::try_from(wrapped_height(line.clone(), area.width)).is_ok()
        {
            continue;
        }
        let visible = chunks(line).into_iter().skip_while(|chunk| {
            if index != 0 || wrapped_offset == 0 {
                return false;
            }
            let height = wrapped_height(chunk.clone(), area.width);
            if wrapped_offset < height {
                return false;
            }
            wrapped_offset -= height;
            true
        });
        lines.splice(index..=index, visible.take(usize::from(area.height)));
    }
    let scroll = u16::try_from(wrapped_offset).expect("wrapped offset is inside a paragraph chunk");
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    #[test]
    fn a_single_logical_line_scrolls_beyond_u16_wrapped_rows() {
        let line = Line::from(vec![
            Span::raw("a".repeat(2 * 65_540)),
            Span::styled("界", Color::Green),
            Span::styled("e\u{301}X", Color::Red),
        ]);
        assert_eq!(measure_line(line.clone(), 2), 65_542);

        let mut terminal = Terminal::new(TestBackend::new(2, 4)).unwrap();
        terminal
            .draw(|frame| {
                render_lines(frame, frame.area(), vec![line, Line::raw("ok")], 65_539);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(0, 0)].symbol(), "a");
        assert_eq!(buffer[(0, 1)].symbol(), "界");
        assert_eq!(buffer[(0, 1)].fg, Color::Green);
        assert_eq!(buffer[(0, 2)].symbol(), "e\u{301}");
        assert_eq!(buffer[(0, 2)].fg, Color::Red);
        assert_eq!(buffer[(1, 2)].symbol(), "X");
        assert_eq!(buffer[(0, 3)].symbol(), "o");
    }
}
