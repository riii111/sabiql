use std::borrow::Cow;

use ratatui::widgets::Cell;
use unicode_width::UnicodeWidthStr;

use crate::app::model::shared::viewport::{
    ColumnWidthConfig, SelectionContext, ViewportPlan, select_viewport_columns,
};
use crate::primitives::utils::text_utils::{take_within_width, visible_grapheme_indices};

#[derive(Clone, Copy)]
pub(super) struct GridColumn {
    pub(super) index: usize,
    pub(super) width: u16,
    pub(super) content_width: u16,
    hidden_left: u16,
}

impl GridColumn {
    pub(super) fn new(index: usize, width: u16) -> Self {
        Self {
            index,
            width,
            content_width: width,
            hidden_left: 0,
        }
    }

    pub(super) fn cell<'a>(self, text: impl Into<Cow<'a, str>>) -> Cell<'a> {
        let text = text.into();
        if self.hidden_left == 0 {
            return Cell::from(text);
        }

        let mut skip = usize::from(self.hidden_left);
        let line = text.split('\n').next().unwrap_or_default();
        for (i, grapheme) in visible_grapheme_indices(line) {
            if skip == 0 {
                return Cell::from(take_within_width(&line[i..], usize::from(self.width)));
            }
            let width = grapheme.width();
            if skip < width {
                // A clipped wide glyph leaves its remaining terminal cells blank.
                let padding = width - skip;
                let remaining = usize::from(self.width).saturating_sub(padding);
                let text = take_within_width(&line[i + grapheme.len()..], remaining);
                return Cell::from(format!("{}{text}", " ".repeat(padding)));
            }
            skip -= width;
        }
        Cell::default()
    }
}

pub(super) fn visible_columns(
    config: &ColumnWidthConfig<'_>,
    plan: &ViewportPlan,
    position: f64,
) -> Vec<GridColumn> {
    let select = |offset| {
        select_viewport_columns(
            config,
            &SelectionContext {
                horizontal_offset: offset,
                available_width: plan.available_width,
                fixed_count: plan.column_count,
                max_offset: plan.max_offset,
            },
        )
    };
    let offset = position.floor() as usize;
    let fraction = position.fract();
    let (indices, widths) = select(offset);
    if fraction == 0.0 || indices.is_empty() {
        return indices
            .into_iter()
            .zip(widths)
            .map(|(i, w)| GridColumn::new(i, w))
            .collect();
    }

    // Adjacent viewports can give a shared column different widths, especially
    // at the right edge. Interpolate their boundaries as well as their origins.
    let (next_indices, next_widths) = select(offset + 1);
    let first = indices[0];
    let next_first = next_indices[0];
    let last = (first + widths.len()).max(next_first + next_widths.len());
    let pane_width = i32::from(plan.available_width);
    let advance = |w: u16| i32::from(w).min(pane_width) + 1; // includes the separator
    let mut x = 0;
    let mut next_x = -widths
        .iter()
        .take(next_first - first)
        .map(|&w| advance(w))
        .sum::<i32>();
    let interpolate =
        |a: i32, b: i32| f64::from(b - a).mul_add(fraction, f64::from(a)).round() as i32;
    let mut columns = Vec::new();
    for index in first..last {
        let w = widths.get(index - first);
        let next_w = index
            .checked_sub(next_first)
            .and_then(|i| next_widths.get(i));
        // Outside one endpoint, extend its layout with the other endpoint's column.
        let (w, next_w) = match (w, next_w) {
            (Some(&a), Some(&b)) => (a, b),
            (Some(&w), None) | (None, Some(&w)) => (w, w),
            (None, None) => continue,
        };
        let start = interpolate(x, next_x);
        x += advance(w);
        next_x += advance(next_w);
        let end = interpolate(x, next_x) - 1;
        if end >= 0 && start < pane_width {
            columns.push(GridColumn {
                index,
                width: (end.min(pane_width) - start.max(0)) as u16,
                content_width: (end - start) as u16,
                hidden_left: (-start).max(0) as u16,
            });
        }
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_graphemes_keep_following_text_aligned() {
        let column = GridColumn {
            width: 3,
            content_width: 4,
            hidden_left: 1,
            index: 0,
        };
        assert_eq!(column.cell("👩‍💻ab"), Cell::from(" ab"));
        assert_eq!(column.cell("abcd"), Cell::from("bcd"));
        assert_eq!(column.cell("\tabcd"), Cell::from("bcd"));
    }
}
