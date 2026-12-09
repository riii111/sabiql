use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::Instant;

use super::focused_pane::FocusedPane;
use crate::domain::ConnectionId;
use crate::model::connection::list::ProfileLoadPurpose;

use super::help::HelpState;
use super::inspector_tab::InspectorTab;
use super::key_sequence::KeySequenceState;
use super::picker::PickerState;
use super::render_output::{ModalTab, PaneArea, PaneAreas};
use super::theme_id::ThemeId;
use super::viewport::{ColumnWidthsCache, ViewportPlan};
use crate::domain::er::er_output_filename_from_ordered_set;
use unicode_width::UnicodeWidthStr;

pub use super::picker::clamp_scroll_offset;

// header (1) + scroll indicators (2), used by rendering (border already excluded)
pub const RESULT_INNER_OVERHEAD: u16 = 3;

// border (2) + inner overhead, used by scroll limit calculation
pub const RESULT_PANE_OVERHEAD: u16 = 2 + RESULT_INNER_OVERHEAD;
pub const EXPLORER_HIGHLIGHT_SYMBOL_WIDTH: u16 = 2;
pub const EXPLORER_SCROLLBAR_RESERVED_WIDTH: u16 = 1;
// Help modal height as a percent of the available terminal height.
pub const HELP_MODAL_WIDTH_PERCENT: u16 = 70;
pub const HELP_MODAL_HEIGHT_PERCENT: u16 = 80;
pub const HELP_MODE_STATUS_HEIGHT: usize = 2;
// Top and bottom modal border rows subtracted from the inner visible area.
pub const MODAL_VERTICAL_BORDER_OVERHEAD: usize = 2;
pub const MODAL_HORIZONTAL_BORDER_OVERHEAD: usize = 2;
pub const HELP_HORIZONTAL_SCROLLBAR_HEIGHT: usize = 1;
pub const HELP_VERTICAL_SCROLLBAR_WIDTH: usize = 1;
pub const DEFAULT_JSON_DETAIL_EDITOR_VISIBLE_ROWS: usize = 8;
pub const DEFAULT_ROW_DETAIL_CONTENT_VISIBLE_ROWS: usize = 8;
pub const DEFAULT_ROW_DETAIL_CONTENT_VISIBLE_COLUMNS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpViewportLayout {
    pub visible_rows: usize,
    pub visible_columns: usize,
    pub has_horizontal_scrollbar: bool,
    pub has_vertical_scrollbar: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultNavMode {
    Scroll,
    CellActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FocusMode {
    #[default]
    Normal,
    Focused {
        previous_pane: FocusedPane,
    },
}

impl FocusMode {
    fn focused(previous_pane: FocusedPane) -> Self {
        Self::Focused { previous_pane }
    }

    fn is_active(self) -> bool {
        matches!(self, Self::Focused { .. })
    }

    fn previous_pane(self) -> Option<FocusedPane> {
        match self {
            Self::Focused { previous_pane } => Some(previous_pane),
            Self::Normal => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct YankFlash {
    pub row: usize,
    pub col: Option<usize>,
    pub until: Instant,
}

// Invariant: `row` and `cell` are both `Some` for CellActive, or both `None` for Scroll.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResultSelection {
    row: Option<usize>,
    cell: Option<usize>,
}

impl ResultSelection {
    fn is_consistent(&self) -> bool {
        self.row.is_some() == self.cell.is_some()
    }

    pub fn mode(&self) -> ResultNavMode {
        if self.row.is_some() && self.cell.is_some() {
            ResultNavMode::CellActive
        } else {
            ResultNavMode::Scroll
        }
    }

    pub fn row(&self) -> Option<usize> {
        if self.is_consistent() { self.row } else { None }
    }

    pub fn cell(&self) -> Option<usize> {
        if self.is_consistent() {
            self.cell
        } else {
            None
        }
    }

    pub fn enter_cell(&mut self, row: usize, col: usize) {
        self.row = Some(row);
        self.cell = Some(col);
        debug_assert!(self.is_consistent());
    }

    pub fn move_row(&mut self, row: usize) {
        debug_assert!(self.is_consistent());
        if self.cell.is_some() {
            self.row = Some(row);
        }
        debug_assert!(self.is_consistent());
    }

    pub fn move_cell(&mut self, col: usize) {
        debug_assert!(self.is_consistent());
        if self.row.is_some() {
            self.cell = Some(col);
        }
        debug_assert!(self.is_consistent());
    }

    pub fn reset(&mut self) {
        self.row = None;
        self.cell = None;
    }
}

#[derive(Debug, Clone, Default)]
pub struct UiState {
    pub theme_id: ThemeId,
    focused_pane: FocusedPane,
    focus_mode: FocusMode,
    explorer_selected: usize,
    pub explorer_scroll_offset: usize,
    pub explorer_horizontal_offset: usize,
    // Default::default() leaves this at 0 until the first render updates it, so
    // scroll_max_offset may temporarily return the full content width.
    pub explorer_content_width: usize,

    profile_load: super::async_run::AsyncRun,
    requested_profile: Option<(ConnectionId, ProfileLoadPurpose)>,
    connection_list_selected: usize,
    connection_list_scroll_offset: usize,
    connection_list_pane_height: u16,

    table_picker: PickerState,
    pub palette_commands: Vec<usize>,

    er_picker: PickerState,
    er_selected_tables: BTreeSet<String>,
    er_output_filename_cache: RefCell<Option<(usize, String)>>,
    pending_er_picker: bool,

    pub inspector_tab: InspectorTab,
    pub(crate) inspector_tab_areas: Vec<(InspectorTab, PaneArea)>,
    pub inspector_scroll_offset: usize,
    pub inspector_horizontal_offset: usize,
    pub inspector_viewport_plan: ViewportPlan,
    pub(crate) inspector_pane_height: u16,

    explorer_pane_height: u16,

    pub result_viewport_plan: ViewportPlan,
    pub result_widths_cache: ColumnWidthsCache,
    result_pane_height: u16,
    pub(crate) pane_areas: PaneAreas,
    pub(crate) modal_tab_areas: Vec<(ModalTab, PaneArea)>,
    pub(crate) json_detail_editor_visible_rows: usize,
    pub row_detail_content_visible_rows: usize,
    pub row_detail_content_visible_columns: usize,

    help: HelpState,

    terminal_width: u16,
    pub terminal_height: u16,

    pub key_sequence: KeySequenceState,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            terminal_width: 80,
            terminal_height: 24,
            json_detail_editor_visible_rows: DEFAULT_JSON_DETAIL_EDITOR_VISIBLE_ROWS,
            row_detail_content_visible_rows: DEFAULT_ROW_DETAIL_CONTENT_VISIBLE_ROWS,
            row_detail_content_visible_columns: DEFAULT_ROW_DETAIL_CONTENT_VISIBLE_COLUMNS,
            ..Default::default()
        }
    }

    pub fn is_focus_mode(&self) -> bool {
        self.focus_mode.is_active()
    }

    pub fn focused_pane(&self) -> FocusedPane {
        self.focused_pane
    }

    // AppState also updates result interaction and input mode when changing panes.
    pub(in crate::model) fn set_focused_pane(&mut self, pane: FocusedPane) {
        self.focused_pane = pane;
    }

    pub fn explorer_selected(&self) -> usize {
        self.explorer_selected
    }

    pub fn scroll_explorer_page_down(&mut self, item_count: usize, delta: usize) {
        if item_count == 0 {
            return;
        }
        let visible = self.explorer_visible_items();
        if visible == 0 {
            return;
        }
        let max_idx = item_count.saturating_sub(1);
        let max_offset = item_count.saturating_sub(visible);
        self.explorer_selected = (self.explorer_selected + delta).min(max_idx);
        self.explorer_scroll_offset = (self.explorer_scroll_offset + delta).min(max_offset);
    }

    pub fn scroll_explorer_page_up(&mut self, item_count: usize, delta: usize) {
        if item_count == 0 {
            return;
        }
        if self.explorer_visible_items() == 0 {
            return;
        }
        self.explorer_selected = self.explorer_selected.saturating_sub(delta);
        self.explorer_scroll_offset = self.explorer_scroll_offset.saturating_sub(delta);
    }

    pub fn connection_list_selected(&self) -> usize {
        self.connection_list_selected
    }

    pub fn connection_list_scroll_offset(&self) -> usize {
        self.connection_list_scroll_offset
    }

    pub fn set_connection_list_pane_height(&mut self, height: u16) {
        self.connection_list_pane_height = height;
    }

    pub fn table_picker(&self) -> &PickerState {
        &self.table_picker
    }

    pub fn table_picker_mut(&mut self) -> &mut PickerState {
        &mut self.table_picker
    }

    pub fn er_picker(&self) -> &PickerState {
        &self.er_picker
    }

    pub fn er_picker_mut(&mut self) -> &mut PickerState {
        &mut self.er_picker
    }

    pub fn er_selected_tables(&self) -> &BTreeSet<String> {
        &self.er_selected_tables
    }

    pub fn clear_er_selected_tables(&mut self) {
        if !self.er_selected_tables.is_empty() {
            self.er_selected_tables.clear();
            self.invalidate_er_output_filename();
        }
    }

    pub fn toggle_er_selected_table(&mut self, table: String) {
        if !self.er_selected_tables.remove(&table) {
            self.er_selected_tables.insert(table);
        }
        self.invalidate_er_output_filename();
    }

    pub fn replace_er_selected_tables(&mut self, tables: impl IntoIterator<Item = String>) {
        let tables = tables.into_iter().collect();
        if self.er_selected_tables != tables {
            self.er_selected_tables = tables;
            self.invalidate_er_output_filename();
        }
    }

    pub fn er_preview_output_filename(&self, total_count: usize) -> Option<String> {
        if self.er_selected_tables.is_empty() {
            return None;
        }

        {
            let cache = self.er_output_filename_cache.borrow();
            if let Some((cached_total, filename)) = cache.as_ref()
                && *cached_total == total_count
            {
                return Some(filename.clone());
            }
        }

        let filename = er_output_filename_from_ordered_set(&self.er_selected_tables, total_count);
        *self.er_output_filename_cache.borrow_mut() = Some((total_count, filename.clone()));
        Some(filename)
    }

    fn invalidate_er_output_filename(&mut self) {
        self.er_output_filename_cache.get_mut().take();
    }

    pub fn set_explorer_pane_height(&mut self, height: u16) {
        self.explorer_pane_height = height;
    }

    pub fn set_result_pane_height(&mut self, height: u16) {
        self.result_pane_height = height;
    }

    pub fn help(&self) -> &HelpState {
        &self.help
    }

    pub fn help_mut(&mut self) -> &mut HelpState {
        &mut self.help
    }

    pub fn set_terminal_width(&mut self, width: u16) {
        self.terminal_width = width;
    }

    pub fn result_visible_rows(&self) -> usize {
        self.result_pane_height.saturating_sub(RESULT_PANE_OVERHEAD) as usize
    }

    pub fn explorer_visible_items(&self) -> usize {
        self.explorer_pane_height.saturating_sub(3) as usize
    }

    pub fn connection_list_visible_items(&self) -> usize {
        self.connection_list_pane_height as usize
    }

    pub fn help_visible_rows(&self, total_lines: usize, content_width: usize) -> usize {
        self.help_viewport_layout(total_lines, content_width)
            .visible_rows
    }

    pub fn help_max_scroll(&self, total_lines: usize, content_width: usize) -> usize {
        total_lines.saturating_sub(self.help_visible_rows(total_lines, content_width))
    }

    pub fn help_visible_columns(&self, total_lines: usize, content_width: usize) -> usize {
        self.help_viewport_layout(total_lines, content_width)
            .visible_columns
    }

    pub fn help_max_horizontal_scroll(&self, total_lines: usize, content_width: usize) -> usize {
        content_width.saturating_sub(self.help_visible_columns(total_lines, content_width))
    }

    pub fn clamp_help_offsets(&mut self, total_lines: usize, content_width: usize) {
        let max_scroll = self.help_max_scroll(total_lines, content_width);
        let max_horizontal_scroll = self.help_max_horizontal_scroll(total_lines, content_width);
        self.help.clamp_offsets(max_scroll, max_horizontal_scroll);
    }

    pub fn help_viewport_layout(
        &self,
        total_lines: usize,
        content_width: usize,
    ) -> HelpViewportLayout {
        let base_rows = (self.terminal_height as usize * HELP_MODAL_HEIGHT_PERCENT as usize / 100)
            .saturating_sub(MODAL_VERTICAL_BORDER_OVERHEAD + HELP_MODE_STATUS_HEIGHT);
        let base_columns = (self.terminal_width as usize * HELP_MODAL_WIDTH_PERCENT as usize / 100)
            .saturating_sub(MODAL_HORIZONTAL_BORDER_OVERHEAD);

        help_viewport_layout_for(base_rows, base_columns, total_lines, content_width)
    }

    pub(in crate::model) fn toggle_focus(&mut self) -> bool {
        if let Some(prev) = self.focus_mode.previous_pane() {
            self.focus_mode = FocusMode::Normal;
            self.focused_pane = prev;
        } else {
            self.focus_mode = FocusMode::focused(self.focused_pane);
            self.focused_pane = FocusedPane::Result;
        }
        true
    }

    pub fn set_explorer_selection(&mut self, index: Option<usize>) {
        if let Some(i) = index {
            self.explorer_scroll_offset = clamp_scroll_offset(
                i,
                self.explorer_scroll_offset,
                self.explorer_visible_items(),
            );
            self.explorer_selected = i;
        } else {
            self.explorer_selected = 0;
            self.explorer_scroll_offset = 0;
        }
    }

    pub(crate) fn request_profile(
        &mut self,
        id: &ConnectionId,
        purpose: ProfileLoadPurpose,
    ) -> Option<u64> {
        if let Some((pending_id, pending_purpose)) = &mut self.requested_profile
            && pending_id == id
        {
            *pending_purpose = purpose;
            return None;
        }
        self.requested_profile = Some((id.clone(), purpose));
        Some(self.profile_load.begin())
    }

    pub(crate) fn cancel_profile_load(&mut self) {
        self.profile_load.clear_active();
        self.requested_profile = None;
    }

    pub(crate) fn finish_profile_load(
        &mut self,
        run_id: u64,
    ) -> Option<(ConnectionId, ProfileLoadPurpose)> {
        if !self.profile_load.is_current(run_id) {
            return None;
        }
        self.profile_load.clear_active();
        self.requested_profile.take()
    }

    pub fn set_connection_list_selection(&mut self, index: Option<usize>) {
        if let Some(i) = index {
            if self.connection_list_selected != i {
                self.cancel_profile_load();
            }
            self.connection_list_scroll_offset = clamp_scroll_offset(
                i,
                self.connection_list_scroll_offset,
                self.connection_list_visible_items(),
            );
            self.connection_list_selected = i;
        } else {
            self.cancel_profile_load();
            self.connection_list_selected = 0;
            self.connection_list_scroll_offset = 0;
        }
    }

    pub fn request_er_picker_after_metadata(&mut self) {
        self.pending_er_picker = true;
    }

    pub fn take_pending_er_picker(&mut self) -> bool {
        let pending = self.pending_er_picker;
        self.pending_er_picker = false;
        pending
    }

    pub fn reset_er_picker_request(&mut self) {
        self.clear_er_selected_tables();
        self.pending_er_picker = false;
    }
}

#[cfg(test)]
pub mod test_support {
    use super::UiState;

    impl UiState {
        pub(crate) fn pending_er_picker(&self) -> bool {
            self.pending_er_picker
        }

        #[doc(hidden)]
        pub fn set_explorer_selected_raw(&mut self, selected: usize) {
            self.explorer_selected = selected;
        }

        #[doc(hidden)]
        pub fn set_connection_list_selected_raw(&mut self, selected: usize) {
            self.connection_list_selected = selected;
        }
    }
}

pub fn help_viewport_layout_for(
    base_rows: usize,
    base_columns: usize,
    total_lines: usize,
    content_width: usize,
) -> HelpViewportLayout {
    let mut has_horizontal_scrollbar = content_width > base_columns;
    let mut has_vertical_scrollbar = total_lines > base_rows;

    for _ in 0..2 {
        let visible_rows = base_rows.saturating_sub(if has_horizontal_scrollbar {
            HELP_HORIZONTAL_SCROLLBAR_HEIGHT
        } else {
            0
        });
        let visible_columns = base_columns.saturating_sub(if has_vertical_scrollbar {
            HELP_VERTICAL_SCROLLBAR_WIDTH
        } else {
            0
        });
        let next_horizontal = content_width > visible_columns;
        let next_vertical = total_lines > visible_rows;

        if next_horizontal == has_horizontal_scrollbar && next_vertical == has_vertical_scrollbar {
            break;
        }

        has_horizontal_scrollbar = next_horizontal;
        has_vertical_scrollbar = next_vertical;
    }

    HelpViewportLayout {
        visible_rows: base_rows.saturating_sub(if has_horizontal_scrollbar {
            HELP_HORIZONTAL_SCROLLBAR_HEIGHT
        } else {
            0
        }),
        visible_columns: base_columns.saturating_sub(if has_vertical_scrollbar {
            HELP_VERTICAL_SCROLLBAR_WIDTH
        } else {
            0
        }),
        has_horizontal_scrollbar,
        has_vertical_scrollbar,
    }
}

pub fn scroll_max_offset(total_items: usize, viewport_size: usize) -> usize {
    total_items.saturating_sub(viewport_size)
}

pub fn text_display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

pub fn explorer_content_width_from_inner_width(inner_width: u16) -> usize {
    inner_width.saturating_sub(EXPLORER_HIGHLIGHT_SYMBOL_WIDTH + EXPLORER_SCROLLBAR_RESERVED_WIDTH)
        as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    mod er_output_filename_cache {
        use super::*;
        use crate::domain::er::er_output_filename;

        #[test]
        fn preview_matches_filename_after_selection_and_total_changes() {
            let mut state = UiState::default();
            let selected = vec!["public.accounts".to_string(), "public.events".to_string()];
            state.replace_er_selected_tables(selected.clone());

            let expected_partial = er_output_filename(&selected, 3);
            assert_eq!(
                state.er_preview_output_filename(3),
                Some(expected_partial.clone())
            );
            assert_eq!(
                state.er_preview_output_filename(3),
                Some(expected_partial.clone())
            );

            assert_eq!(
                state.er_preview_output_filename(2),
                Some("er_full.dot".to_string())
            );
            assert_eq!(state.er_preview_output_filename(3), Some(expected_partial));

            state.toggle_er_selected_table("public.events".to_string());
            let single = vec!["public.accounts".to_string()];
            assert_eq!(
                state.er_preview_output_filename(3),
                Some(er_output_filename(&single, 3))
            );

            state.clear_er_selected_tables();
            assert_eq!(state.er_preview_output_filename(3), None);
        }

        #[test]
        fn reset_er_picker_request_clears_preview_cache() {
            let mut state = UiState::default();
            state.replace_er_selected_tables(["public.accounts".to_string()]);
            assert!(state.er_preview_output_filename(2).is_some());

            state.reset_er_picker_request();

            assert_eq!(state.er_preview_output_filename(2), None);
        }
    }

    mod constructors {
        use super::*;

        #[test]
        fn new_sets_terminal_height() {
            let state = UiState::new();

            assert_eq!(state.terminal_width, 80);
            assert_eq!(state.terminal_height, 24);
        }
    }

    mod horizontal_scroll_helpers {
        use super::*;

        #[test]
        fn inner_width_excludes_list_chrome_from_visible_content_width() {
            assert_eq!(explorer_content_width_from_inner_width(18), 15);
        }

        #[test]
        fn tiny_inner_width_returns_zero_visible_content_width() {
            assert_eq!(explorer_content_width_from_inner_width(2), 0);
        }

        #[test]
        fn larger_content_preserves_remaining_scrollable_range() {
            assert_eq!(scroll_max_offset(30, 15), 15);
        }

        #[test]
        fn fitting_content_returns_zero_max_offset() {
            assert_eq!(scroll_max_offset(10, 15), 0);
        }

        #[test]
        fn double_width_characters_count_as_two_columns() {
            assert_eq!(text_display_width("日本語"), 6);
        }
    }

    mod pane_dimensions {
        use super::*;

        #[test]
        fn default_result_pane_height_returns_zero_visible_rows() {
            let state = UiState::default();

            let visible = state.result_visible_rows();

            assert_eq!(visible, 0);
        }

        #[rstest]
        #[case(10, 5)]
        #[case(15, 10)]
        #[case(20, 15)]
        #[case(30, 25)]
        fn result_pane_height_calculates_correct_visible_rows(
            #[case] pane_height: u16,
            #[case] expected: usize,
        ) {
            let state = UiState {
                result_pane_height: pane_height,
                ..Default::default()
            };

            let visible = state.result_visible_rows();

            assert_eq!(visible, expected);
        }

        #[test]
        fn small_result_pane_height_does_not_underflow() {
            let state = UiState {
                result_pane_height: 2,
                ..Default::default()
            };

            let visible = state.result_visible_rows();

            assert_eq!(visible, 0);
        }
    }

    mod focus_mode {
        use super::*;

        #[test]
        fn toggle_focus_enters_focus_mode() {
            let mut state = UiState {
                focused_pane: FocusedPane::Explorer,
                ..Default::default()
            };

            let result = state.toggle_focus();

            assert!(result);
            assert!(state.is_focus_mode());
            assert_eq!(state.focused_pane, FocusedPane::Result);
            assert_eq!(
                state.focus_mode.previous_pane(),
                Some(FocusedPane::Explorer)
            );
        }

        #[test]
        fn toggle_focus_exits_focus_mode_and_restores_pane() {
            let mut state = UiState {
                focused_pane: FocusedPane::Inspector,
                ..Default::default()
            };
            state.toggle_focus();

            let result = state.toggle_focus();

            assert!(result);
            assert!(!state.is_focus_mode());
            assert_eq!(state.focused_pane, FocusedPane::Inspector);
        }
    }

    mod list_selection {
        use super::*;

        #[test]
        fn set_explorer_selection_with_some_sets_index() {
            let mut state = UiState::default();

            state.set_explorer_selection(Some(5));

            assert_eq!(state.explorer_selected, 5);
        }

        #[test]
        fn set_explorer_selection_with_none_resets_to_zero() {
            let mut state = UiState::default();
            state.set_explorer_selection(Some(10));

            state.set_explorer_selection(None);

            assert_eq!(state.explorer_selected, 0);
        }

        #[test]
        fn set_connection_list_selection_with_some_sets_index() {
            let mut state = UiState::default();

            state.set_connection_list_selection(Some(3));

            assert_eq!(state.connection_list_selected, 3);
        }

        #[test]
        fn set_connection_list_selection_with_none_resets_to_zero() {
            let mut state = UiState::default();
            state.set_connection_list_selection(Some(5));

            state.set_connection_list_selection(None);

            assert_eq!(state.connection_list_selected, 0);
        }
    }

    mod help_scroll {
        use super::*;

        #[test]
        fn help_max_scroll_plus_viewport_equals_content_line_count() {
            let terminal_height: u16 = 24;
            let total_lines = 100;
            let content_width = 80;
            let state = UiState {
                terminal_height,
                ..Default::default()
            };
            let viewport = state.help_visible_rows(total_lines, content_width);

            let max = state.help_max_scroll(total_lines, content_width);

            assert_eq!(
                max + viewport,
                total_lines,
                "max_scroll({max}) + viewport({viewport}) != total_lines({total_lines})"
            );
        }

        #[test]
        fn help_max_scroll_is_zero_when_terminal_very_tall() {
            let total_lines = 100;
            let content_width = 80;
            let state = UiState {
                terminal_height: 1000,
                ..Default::default()
            };

            let max = state.help_max_scroll(total_lines, content_width);

            assert_eq!(max, 0);
        }

        #[test]
        fn help_visible_rows_matches_modal_layout_height() {
            let total_lines = 100;
            let content_width = 80;
            let state = UiState {
                terminal_height: 24,
                ..Default::default()
            };

            assert_eq!(state.help_visible_rows(total_lines, content_width), 14);
        }

        #[test]
        fn help_max_horizontal_scroll_uses_modal_width() {
            let total_lines = 100;
            let content_width = 80;
            let state = UiState {
                terminal_width: 80,
                ..Default::default()
            };

            assert_eq!(
                state.help_max_horizontal_scroll(total_lines, content_width),
                content_width.saturating_sub(53)
            );
        }

        #[test]
        fn help_viewport_layout_does_not_reserve_scrollbars_when_content_fits() {
            let layout = help_viewport_layout_for(10, 20, 10, 20);

            assert_eq!(
                layout,
                HelpViewportLayout {
                    visible_rows: 10,
                    visible_columns: 20,
                    has_horizontal_scrollbar: false,
                    has_vertical_scrollbar: false,
                }
            );
        }

        #[test]
        fn help_viewport_layout_accounts_for_vertical_scrollbar_triggering_horizontal_overflow() {
            let layout = help_viewport_layout_for(10, 20, 11, 20);

            assert_eq!(
                layout,
                HelpViewportLayout {
                    visible_rows: 9,
                    visible_columns: 19,
                    has_horizontal_scrollbar: true,
                    has_vertical_scrollbar: true,
                }
            );
        }

        #[test]
        fn help_viewport_layout_accounts_for_horizontal_scrollbar_triggering_vertical_overflow() {
            let layout = help_viewport_layout_for(10, 20, 10, 21);

            assert_eq!(
                layout,
                HelpViewportLayout {
                    visible_rows: 9,
                    visible_columns: 19,
                    has_horizontal_scrollbar: true,
                    has_vertical_scrollbar: true,
                }
            );
        }
    }

    mod result_selection {
        use super::*;

        #[test]
        fn enter_cell_transitions_to_cell_active() {
            let mut sel = ResultSelection::default();

            sel.enter_cell(5, 7);

            assert_eq!(sel.mode(), ResultNavMode::CellActive);
            assert_eq!(sel.row(), Some(5));
            assert_eq!(sel.cell(), Some(7));
        }

        #[test]
        fn move_cell_updates_column_when_active() {
            let mut sel = ResultSelection::default();
            sel.enter_cell(3, 1);

            sel.move_cell(7);

            assert_eq!(sel.mode(), ResultNavMode::CellActive);
            assert_eq!(sel.row(), Some(3));
            assert_eq!(sel.cell(), Some(7));
        }

        #[test]
        fn move_cell_without_selection_is_noop() {
            let mut sel = ResultSelection::default();

            sel.move_cell(5);

            assert_eq!(sel.mode(), ResultNavMode::Scroll);
        }

        #[test]
        fn reset_clears_both() {
            let mut sel = ResultSelection::default();
            sel.enter_cell(1, 2);

            sel.reset();

            assert_eq!(sel.mode(), ResultNavMode::Scroll);
        }

        #[test]
        fn enter_cell_replaces_previous_selection() {
            let mut sel = ResultSelection::default();
            sel.enter_cell(0, 3);

            sel.enter_cell(5, 1);

            assert_eq!(sel.mode(), ResultNavMode::CellActive);
            assert_eq!(sel.row(), Some(5));
            assert_eq!(sel.cell(), Some(1));
        }

        #[test]
        fn move_row_preserves_cell() {
            let mut sel = ResultSelection::default();
            sel.enter_cell(0, 3);

            sel.move_row(5);

            assert_eq!(sel.mode(), ResultNavMode::CellActive);
            assert_eq!(sel.row(), Some(5));
            assert_eq!(sel.cell(), Some(3));
        }

        #[test]
        fn move_row_in_scroll_mode_is_noop() {
            let mut sel = ResultSelection::default();

            sel.move_row(7);

            assert_eq!(sel.mode(), ResultNavMode::Scroll);
            assert_eq!(sel.row(), None);
        }

        #[test]
        fn accessors_hide_inconsistent_state() {
            let sel = ResultSelection {
                row: Some(1),
                cell: None,
            };

            assert_eq!(sel.row(), None);
            assert_eq!(sel.cell(), None);
            assert_eq!(sel.mode(), ResultNavMode::Scroll);
        }
    }
}
