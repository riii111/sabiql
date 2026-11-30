use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, Clear, List, ListItem};

use crate::app::model::app_state::AppState;
use crate::app::model::sql_editor::completion::CompletionKind;
use crate::theme::ThemePalette;

pub(super) fn render_completion_popup(
    frame: &mut Frame,
    inner: Rect,
    editor_area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) {
    let (cursor_row, cursor_col) = state.sql_modal.editor().cursor_to_position();
    let scroll_row = state.sql_modal.editor().scroll_row();

    let completion = state.sql_modal.completion();
    // The title holds clickable tabs. Keep the popup and its selected candidate inside the modal.
    let max_items = usize::from(inner.height.saturating_sub(2)).min(8);
    if max_items == 0 {
        return;
    }
    let visible_count = completion.candidates.len().min(max_items);
    let popup_height = (visible_count as u16) + 2;
    let popup_width = 45u16.min(inner.width);

    let popup_x = if inner.width < popup_width {
        inner.x
    } else {
        (editor_area.x + cursor_col as u16).min(inner.right().saturating_sub(popup_width))
    };
    let visible_row = cursor_row.saturating_sub(scroll_row);
    let cursor_screen_y = editor_area.y + visible_row as u16;

    let popup_y = if cursor_screen_y + 1 + popup_height > inner.bottom() {
        cursor_screen_y
            .saturating_sub(popup_height)
            .clamp(inner.y, inner.bottom() - popup_height)
    } else {
        cursor_screen_y + 1
    };

    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    frame.render_widget(Clear, popup_area);

    let selected = completion.selected_index;
    let total = completion.candidates.len();
    let scroll_offset = if total <= max_items {
        0
    } else {
        let half = max_items / 2;
        if selected < half {
            0
        } else if selected >= total - half {
            total - max_items
        } else {
            selected - half
        }
    };

    let max_text_width = completion
        .candidates
        .iter()
        .skip(scroll_offset)
        .take(max_items)
        .map(|c| c.text.len())
        .max()
        .unwrap_or(0);

    let items: Vec<ListItem> = completion
        .candidates
        .iter()
        .enumerate()
        .skip(scroll_offset)
        .take(max_items)
        .map(|(i, candidate)| {
            let is_selected = i == selected;

            let kind_label = match candidate.kind {
                CompletionKind::Keyword => "keyword",
                CompletionKind::Database => "database",
                CompletionKind::Table => "table",
                CompletionKind::Column => "column",
            };

            let padding = max_text_width.saturating_sub(candidate.text.len()) + 2;
            let text = format!(
                " {}{:padding$}{}",
                candidate.text,
                "",
                kind_label,
                padding = padding
            );

            let style = if is_selected {
                theme.picker_selected_style()
            } else {
                Style::default().fg(theme.semantic.text.secondary)
            };

            ListItem::new(text).style(style)
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(theme.modal_border_style())
            .style(Style::default()),
    );

    frame.render_widget(list, popup_area);
}
