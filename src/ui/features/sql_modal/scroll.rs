use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

// Scroll by logical lines until the last screen is full. An oversized final
// line gets additional offsets for its wrapped rows so its end is reachable.
pub(super) fn max_line_scroll<'a>(
    line_count: usize,
    area: Rect,
    lines_from_end: impl Iterator<Item = Line<'a>>,
) -> usize {
    if area.is_empty() {
        return 0;
    }
    let mut remaining = usize::from(area.height);
    let mut first = line_count;
    for line in lines_from_end {
        let height = Paragraph::new(line)
            .wrap(Wrap { trim: false })
            .line_count(area.width);
        if height > remaining {
            if first == line_count {
                let extra = (height - remaining).min(usize::from(u16::MAX));
                return line_count.saturating_sub(1) + extra;
            }
            break;
        }
        first -= 1;
        remaining -= height;
        if remaining == 0 {
            break;
        }
    }
    first
}

pub(super) fn line_scroll_position(offset: usize, line_count: usize) -> (usize, u16) {
    let line = offset.min(line_count.saturating_sub(1));
    (line, (offset - line) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_limit_only_measures_the_last_screen_of_a_large_plan() {
        let mut inspected = 0;
        let lines = (0..10_000).rev().map(|_| {
            inspected += 1;
            Line::raw("Seq Scan")
        });
        assert_eq!(
            max_line_scroll(10_000, Rect::new(0, 0, 40, 5), lines),
            9_995
        );
        assert_eq!(inspected, 5);
    }
}
