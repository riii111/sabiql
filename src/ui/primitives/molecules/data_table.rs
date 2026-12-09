use crate::primitives::atoms::render_empty_state;
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Cell, Row, Table};

use crate::primitives::atoms::scroll_indicator::{
    VerticalScrollParams, clamp_scroll_offset, render_vertical_scroll_indicator_bar,
};
use crate::theme::ThemePalette;

pub(crate) struct StripedTableConfig<'b> {
    pub(crate) headers: &'b [&'b str],
    pub(crate) widths: &'b [Constraint],
    pub(crate) total_items: usize,
    pub(crate) empty_message: &'b str,
}

pub(crate) fn render_striped_table<'a>(
    frame: &mut Frame,
    area: Rect,
    config: &StripedTableConfig<'_>,
    scroll_offset: usize,
    theme: &ThemePalette,
    row_fn: impl Fn(usize) -> Vec<Cell<'a>>,
) {
    if config.total_items == 0 {
        render_empty_state(
            frame,
            area,
            config.empty_message,
            Style::default().fg(theme.semantic.text.primary),
        );
        return;
    }

    let header = Row::new(config.headers.iter().map(|&h| Cell::from(h)))
        .style(
            Style::default()
                .add_modifier(Modifier::BOLD)
                .add_modifier(Modifier::UNDERLINED)
                .fg(theme.semantic.text.primary),
        )
        .height(1);

    // -2: header (1) + scroll indicator (1)
    let visible_rows = area.height.saturating_sub(2) as usize;
    let clamped_scroll_offset =
        clamp_scroll_offset(scroll_offset, visible_rows, config.total_items);

    let rows: Vec<Row> = (clamped_scroll_offset..config.total_items)
        .take(visible_rows)
        .enumerate()
        .map(|(visual_idx, item_idx)| {
            let style = if visual_idx % 2 == 1 {
                Style::default().bg(theme.component.table.striped_row_bg)
            } else {
                Style::default()
            };
            Row::new(row_fn(item_idx)).style(style)
        })
        .collect();

    let table_widget = Table::new(rows, config.widths)
        .header(header)
        .style(Style::default().fg(theme.semantic.text.primary));
    frame.render_widget(table_widget, area);

    render_vertical_scroll_indicator_bar(
        frame,
        area,
        VerticalScrollParams {
            position: clamped_scroll_offset,
            viewport_size: visible_rows,
            total_items: config.total_items,
            has_horizontal_scrollbar: false,
        },
        theme,
    );
}
