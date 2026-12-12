use std::borrow::Cow;

use super::render_output::PickerLayout;
use super::text_input::TextInputState;
use crate::model::shared::text_input::{TextEdit, apply_filter_edit};

#[derive(Debug, Clone, Default)]
pub struct PickerState {
    selected: usize,
    scroll_offset: usize,
    pane_height: u16,
    filter_visible_width: usize,
    filtered_item_count: Option<usize>,
    filter_input: TextInputState,
}

impl PickerState {
    pub fn filter_input(&self) -> &TextInputState {
        &self.filter_input
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn filtered_item_count(&self) -> Option<usize> {
        self.filtered_item_count
    }

    pub fn set_filtered_item_count(&mut self, count: usize) {
        self.filtered_item_count = Some(count);
    }

    pub fn set_pane_height(&mut self, height: u16) {
        self.pane_height = height;
    }

    pub fn set_filter_visible_width(&mut self, width: usize) {
        self.filter_visible_width = width;
        self.filter_input.update_viewport(width);
    }

    pub(in crate::model) fn apply_layout(&mut self, layout: PickerLayout) {
        self.set_pane_height(layout.pane_height);
        self.set_filter_visible_width(layout.filter_visible_width);
        if let Some(count) = layout.filtered_item_count {
            self.set_filtered_item_count(count);
        }
    }

    pub fn visible_items(&self) -> usize {
        self.pane_height as usize
    }

    pub fn set_selection(&mut self, index: usize) {
        self.scroll_offset = clamp_scroll_offset(index, self.scroll_offset, self.visible_items());
        self.selected = index;
    }

    pub fn reset(&mut self) {
        self.selected = 0;
        self.scroll_offset = 0;
    }

    pub fn clear_filter_and_reset(&mut self) {
        self.filter_input.clear();
        self.invalidate_filtered_item_count();
        self.reset();
    }

    pub fn clear_filter(&mut self) {
        self.filter_input.clear();
        self.invalidate_filtered_item_count();
    }

    pub fn insert_filter_str(&mut self, text: &str) {
        self.edit_filter(|input| input.insert_str(&sanitize_filter_text(text)));
    }

    pub fn edit_filter<R>(&mut self, edit: impl FnOnce(&mut TextInputState) -> R) -> R {
        let result = self.update_filter(edit);
        self.invalidate_filtered_item_count();
        self.reset();
        result
    }

    fn update_filter<R>(&mut self, edit: impl FnOnce(&mut TextInputState) -> R) -> R {
        self.filter_input
            .edit_with_viewport(self.filter_visible_width, edit)
    }

    pub fn apply_filter_edit(&mut self, edit: TextEdit, yank_text: Option<&str>) -> String {
        let (result, reset) = self.update_filter(|input| apply_filter_edit(input, edit, yank_text));
        if reset {
            self.invalidate_filtered_item_count();
            self.reset();
        }
        result
    }

    fn invalidate_filtered_item_count(&mut self) {
        self.filtered_item_count = None;
    }
}

pub(crate) fn sanitize_filter_text(text: &str) -> Cow<'_, str> {
    if text.contains(['\n', '\r']) {
        text.chars()
            .filter(|c| *c != '\n' && *c != '\r')
            .collect::<String>()
            .into()
    } else {
        text.into()
    }
}

pub fn clamp_scroll_offset(selected: usize, current_offset: usize, viewport: usize) -> usize {
    if viewport == 0 {
        return 0;
    }
    let bottom_edge = current_offset + viewport.saturating_sub(1);
    if selected > bottom_edge {
        selected - viewport.saturating_sub(1)
    } else if selected < current_offset {
        selected
    } else {
        current_offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    mod visible_items {
        use super::*;

        #[test]
        fn zero_pane_height_returns_zero() {
            let state = PickerState::default();
            assert_eq!(state.visible_items(), 0);
        }

        #[test]
        fn matches_pane_height() {
            let state = PickerState {
                pane_height: 20,
                ..Default::default()
            };
            assert_eq!(state.visible_items(), 20);
        }
    }

    mod filtered_item_count {
        use super::*;

        #[test]
        fn filter_edit_invalidates_count() {
            let mut state = PickerState::default();
            state.set_filtered_item_count(4);

            state.insert_filter_str("user");

            assert_eq!(state.filtered_item_count(), None);
        }
    }

    mod reset {
        use super::*;

        #[test]
        fn clears_selected_and_scroll_offset() {
            let mut state = PickerState {
                selected: 5,
                scroll_offset: 3,
                pane_height: 10,
                filter_visible_width: 40,
                filtered_item_count: None,
                filter_input: TextInputState::new("hello", 5),
            };

            state.reset();

            assert_eq!(state.selected, 0);
            assert_eq!(state.scroll_offset, 0);
            // filter_input is intentionally preserved — caller clears it on open
            assert_eq!(state.filter_input.content(), "hello");
        }
    }

    mod set_selection {
        use super::*;

        #[test]
        fn scroll_offset_stays_zero_when_within_viewport() {
            let mut state = PickerState {
                pane_height: 10,
                ..Default::default()
            };

            state.set_selection(5);

            assert_eq!(state.scroll_offset, 0);
            assert_eq!(state.selected, 5);
        }

        #[test]
        fn scroll_offset_advances_when_selection_falls_below_viewport() {
            let mut state = PickerState {
                pane_height: 5,
                ..Default::default()
            };

            state.set_selection(7);

            // viewport = 5, selected = 7 → offset = 7 - (5-1) = 3
            assert_eq!(state.scroll_offset, 3);
            assert_eq!(state.selected, 7);
        }

        #[test]
        fn scroll_offset_retreats_when_selection_rises_above_viewport() {
            let mut state = PickerState {
                selected: 8,
                scroll_offset: 5,
                pane_height: 5,
                ..Default::default()
            };

            state.set_selection(2);

            assert_eq!(state.scroll_offset, 2);
            assert_eq!(state.selected, 2);
        }

        #[rstest]
        #[case(0, 0, 10, 0)]
        #[case(9, 0, 10, 0)]
        #[case(10, 0, 10, 1)]
        #[case(4, 3, 5, 3)]
        #[case(2, 3, 5, 2)]
        fn clamp_scroll_offset_cases(
            #[case] selected: usize,
            #[case] current_offset: usize,
            #[case] viewport: usize,
            #[case] expected_offset: usize,
        ) {
            assert_eq!(
                clamp_scroll_offset(selected, current_offset, viewport),
                expected_offset
            );
        }

        #[test]
        fn clamp_scroll_offset_zero_viewport_returns_zero() {
            assert_eq!(clamp_scroll_offset(5, 3, 0), 0);
        }
    }
}
