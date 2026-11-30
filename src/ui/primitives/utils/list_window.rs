use ratatui::widgets::ListState;

use crate::app::model::shared::ui_state::clamp_scroll_offset;

pub(crate) fn visible_table_rows<T>(
    tables: &[T],
    height: u16,
    selected: usize,
    offset: usize,
) -> (&[T], ListState) {
    let Some(last) = tables.len().checked_sub(1) else {
        return (tables, ListState::default().with_offset(offset));
    };
    let height = usize::from(height);
    let selected = selected.min(last);
    let first = clamp_scroll_offset(selected, offset.min(last), height);
    let end = (first + height).min(tables.len());
    let state = ListState::default()
        .with_selected(Some(selected - first))
        .with_offset(offset.saturating_sub(first));
    (&tables[first..end], state)
}
