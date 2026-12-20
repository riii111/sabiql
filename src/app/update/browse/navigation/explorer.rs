use crate::cmd::effect::Effect;
use crate::model::app_state::AppState;
use crate::model::shared::focused_pane::FocusedPane;
use crate::model::shared::key_sequence::KeySequenceState;
use crate::model::shared::ui_state::scroll_max_offset;
use crate::update::action::{CursorPosition, ScrollAmount, ScrollDirection, SelectMotion};

use super::explorer_item_count;

pub(in crate::update) fn select_explorer(
    state: &mut AppState,
    motion: SelectMotion,
) -> Vec<Effect> {
    match motion {
        SelectMotion::Next => {
            if state.ui.focused_pane() == FocusedPane::Explorer {
                step_explorer_selection(state, ScrollDirection::Down);
            }
        }
        SelectMotion::Previous => {
            if state.ui.focused_pane() == FocusedPane::Explorer {
                step_explorer_selection(state, ScrollDirection::Up);
            }
        }
        SelectMotion::First => {
            if state.ui.focused_pane() == FocusedPane::Explorer && !state.tables().is_empty() {
                state.ui.set_explorer_selection(Some(0));
            }
        }
        SelectMotion::Last => {
            if state.ui.focused_pane() == FocusedPane::Explorer {
                let len = state.tables().len();
                if len > 0 {
                    state.ui.set_explorer_selection(Some(len - 1));
                }
            }
        }
        SelectMotion::ViewportTop | SelectMotion::ViewportMiddle | SelectMotion::ViewportBottom => {
            if state.ui.focused_pane() == FocusedPane::Explorer {
                let len = explorer_item_count(state);
                let visible = state.ui.explorer_visible_items();
                if len > 0 && (visible > 0 || motion == SelectMotion::ViewportTop) {
                    let position = match motion {
                        SelectMotion::ViewportTop => CursorPosition::Top,
                        SelectMotion::ViewportMiddle => CursorPosition::Center,
                        _ => CursorPosition::Bottom,
                    };
                    let offset = if position == CursorPosition::Top {
                        state.ui.explorer_scroll_offset.min(len.saturating_sub(1))
                    } else {
                        state.ui.explorer_scroll_offset
                    };
                    let target = position.viewport_item(offset, visible, len);
                    state.ui.set_explorer_selection(Some(target));
                }
            }
        }
        SelectMotion::HalfPageDown | SelectMotion::FullPageDown => {
            let len = explorer_item_count(state);
            let visible = state.ui.explorer_visible_items();
            let delta = match motion {
                SelectMotion::HalfPageDown => (visible / 2).max(1),
                _ => visible.max(1),
            };
            state.ui.scroll_explorer_page_down(len, delta);
        }
        SelectMotion::HalfPageUp | SelectMotion::FullPageUp => {
            let len = explorer_item_count(state);
            let visible = state.ui.explorer_visible_items();
            let delta = match motion {
                SelectMotion::HalfPageUp => (visible / 2).max(1),
                _ => visible.max(1),
            };
            state.ui.scroll_explorer_page_up(len, delta);
        }
    }
    vec![]
}

pub(in crate::update) fn scroll_to_cursor_explorer(
    state: &mut AppState,
    position: CursorPosition,
) -> Vec<Effect> {
    state.ui.key_sequence = KeySequenceState::Idle;
    let len = explorer_item_count(state);
    let visible = state.ui.explorer_visible_items();
    if len > 0
        && let Some(offset) = position.scroll_offset(
            state.ui.explorer_selected(),
            visible,
            len.saturating_sub(visible),
        )
    {
        state.ui.explorer_scroll_offset = offset;
    }
    vec![]
}

fn step_explorer_selection(state: &mut AppState, direction: ScrollDirection) {
    let len = state.tables().len();
    let selected = state.ui.explorer_selected();
    match direction {
        ScrollDirection::Down if selected + 1 < len => {
            state.ui.set_explorer_selection(Some(selected + 1));
        }
        ScrollDirection::Up if len > 0 => {
            state
                .ui
                .set_explorer_selection(Some(selected.saturating_sub(1)));
        }
        _ => {}
    }
}

pub(in crate::update) fn scroll_explorer(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match (direction, amount) {
        (ScrollDirection::Up | ScrollDirection::Down, ScrollAmount::Line) => {
            // Scrolling acts on the pane it is aimed at, so unlike `Select` it does not require focus.
            // The list keeps its selection in view, so stepping the selection is how this pane scrolls.
            step_explorer_selection(state, direction);
        }
        (ScrollDirection::Left, ScrollAmount::Line) => {
            state.ui.explorer_horizontal_offset =
                state.ui.explorer_horizontal_offset.saturating_sub(1);
        }
        (ScrollDirection::Right, ScrollAmount::Line) => {
            let max_name_width = state
                .session
                .max_explorer_label_width(state.session.active_database_type_or_default());
            let max_offset = scroll_max_offset(max_name_width, state.ui.explorer_content_width);
            if state.ui.explorer_horizontal_offset < max_offset {
                state.ui.explorer_horizontal_offset += 1;
            }
        }
        _ => debug_assert!(
            false,
            "unsupported Explorer scroll: {direction:?} {amount:?}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{DatabaseMetadata, TableSummary};
    use crate::model::shared::key_sequence::Prefix;
    use crate::test_support::endpoint;
    use crate::update::action::ScrollAmount::Line;
    use crate::update::action::ScrollDirection::{Left, Right};
    use crate::update::action::{Action, ScrollTarget, ScrollToCursorTarget};

    use crate::update::test_fixtures::{TestActions, scroll_action};
    use rstest::rstest;
    use std::sync::Arc;

    fn state_with_tables(count: usize, pane_height: u16) -> AppState {
        let mut state = AppState::new("test".to_string());
        state.ui.set_explorer_pane_height(pane_height);
        state.focus_pane(FocusedPane::Explorer);
        let tables: Vec<TableSummary> = (0..count)
            .map(|i| TableSummary::new("public".to_string(), format!("table_{i}"), Some(0)))
            .collect();
        state.session.set_metadata(Some(Arc::new({
            let mut metadata = DatabaseMetadata::new("test".to_string());
            metadata.table_summaries = tables;
            metadata
        })));
        state.ui.set_explorer_selection(Some(0));
        state
    }

    fn state_with_named_tables(names: &[&str], content_width: usize) -> AppState {
        let mut state = AppState::new("test".to_string());
        state.focus_pane(FocusedPane::Explorer);
        state.ui.explorer_content_width = content_width;
        let tables: Vec<TableSummary> = names
            .iter()
            .map(|name| TableSummary::new("public".to_string(), (*name).to_string(), Some(0)))
            .collect();
        state.session.set_metadata(Some(Arc::new({
            let mut metadata = DatabaseMetadata::new("test".to_string());
            metadata.table_summaries = tables;
            metadata
        })));
        state
    }

    mod page_scroll {
        use super::*;

        #[rstest]
        #[case::half_down(SelectMotion::HalfPageDown, None, 10)]
        #[case::bottom(SelectMotion::HalfPageDown, Some(45), 49)]
        #[case::top(SelectMotion::HalfPageUp, Some(3), 0)]
        #[case::full_down(SelectMotion::FullPageDown, None, 20)]
        fn page_step_stays_in_the_list(
            #[case] motion: SelectMotion,
            #[case] start: Option<usize>,
            #[case] expected: usize,
        ) {
            let mut state = state_with_tables(50, 23);
            if start.is_some() {
                state.ui.set_explorer_selection(start);
            }

            state.route_now(Action::Select(motion));

            assert_eq!(state.ui.explorer_selected(), expected);
        }

        #[test]
        fn empty_list_does_nothing() {
            let mut state = AppState::new("test".to_string());
            state.ui.set_explorer_pane_height(23);

            state.route_now(Action::Select(SelectMotion::HalfPageDown));

            assert_eq!(state.ui.explorer_selected(), 0);
        }

        #[test]
        fn zero_height_pane_is_noop() {
            let mut state = state_with_tables(50, 0);
            state.route_now(Action::Select(SelectMotion::HalfPageDown));

            assert_eq!(state.ui.explorer_selected(), 0);
            assert_eq!(state.ui.explorer_scroll_offset, 0);
        }

        #[rstest]
        #[case::half_down(SelectMotion::HalfPageDown, 50, (15, Some(10)), (25, 20))]
        #[case::half_up(SelectMotion::HalfPageUp, 50, (25, Some(20)), (15, 10))]
        #[case::short_list(SelectMotion::HalfPageDown, 10, (3, None), (9, 0))]
        #[case::full_down(SelectMotion::FullPageDown, 50, (10, Some(5)), (30, 25))]
        #[case::full_up(SelectMotion::FullPageUp, 50, (30, Some(25)), (10, 5))]
        #[case::clamp_bottom(SelectMotion::FullPageDown, 50, (40, Some(25)), (49, 30))]
        #[case::clamp_top(SelectMotion::FullPageUp, 50, (10, Some(5)), (0, 0))]
        fn page_motion_moves_selection_and_offset_together(
            #[case] motion: SelectMotion,
            #[case] count: usize,
            #[case] start: (usize, Option<usize>),
            #[case] expected: (usize, usize),
        ) {
            let mut state = state_with_tables(count, 23);
            let (selected, offset) = start;
            state.ui.set_explorer_selected_raw(selected);
            if let Some(offset) = offset {
                state.ui.explorer_scroll_offset = offset;
            }

            state.route_now(Action::Select(motion));

            let (row, scroll) = expected;
            assert_eq!(state.ui.explorer_selected(), row);
            assert_eq!(state.ui.explorer_scroll_offset, scroll);
        }
    }

    mod viewport_selection {
        use super::*;

        #[rstest]
        #[case::middle(SelectMotion::ViewportMiddle, 50, None, 10, Some(0))]
        #[case::scrolled_middle(SelectMotion::ViewportMiddle, 50, Some((15,15)), 25, Some(15))]
        #[case::top(SelectMotion::ViewportTop, 50, Some((10,20)), 10, None)]
        #[case::bottom(SelectMotion::ViewportBottom, 50, Some((10,15)), 29, None)]
        #[case::short_list(SelectMotion::ViewportBottom, 10, None, 9, None)]
        #[case::near_end_middle(SelectMotion::ViewportMiddle, 50, Some((40,40)), 45, None)]
        #[case::near_end_bottom(SelectMotion::ViewportBottom, 50, Some((40,40)), 49, None)]
        fn selects_within_displayed_items(
            #[case] motion: SelectMotion,
            #[case] count: usize,
            #[case] start: Option<(usize, usize)>,
            #[case] expected: usize,
            #[case] expected_offset: Option<usize>,
        ) {
            let mut state = state_with_tables(count, 23);
            if let Some((offset, selected)) = start {
                state.ui.explorer_scroll_offset = offset;
                state.ui.set_explorer_selected_raw(selected);
            }

            state.route_now(Action::Select(motion));

            assert_eq!(state.ui.explorer_selected(), expected);
            if let Some(offset) = expected_offset {
                assert_eq!(state.ui.explorer_scroll_offset, offset);
            }
        }
    }

    mod cursor_reposition {
        use super::*;

        #[rstest]
        #[case::center(CursorPosition::Center, 30, 30, 20)]
        #[case::top(CursorPosition::Top, 15, 0, 15)]
        #[case::bottom(CursorPosition::Bottom, 25, 25, 6)]
        #[case::clamp_top(CursorPosition::Top, 45, 30, 30)]
        fn repositions_viewport_and_consumes_z(
            #[case] position: CursorPosition,
            #[case] selected: usize,
            #[case] offset: usize,
            #[case] expected: usize,
        ) {
            let mut state = state_with_tables(50, 23);
            state.ui.set_explorer_selected_raw(selected);
            state.ui.explorer_scroll_offset = offset;
            state.ui.key_sequence = KeySequenceState::WaitingSecondKey(Prefix::Z);

            state.route_now(Action::ScrollToCursor {
                target: ScrollToCursorTarget::Explorer,
                position,
            });

            assert_eq!(state.ui.explorer_scroll_offset, expected);
            assert_eq!(state.ui.key_sequence, KeySequenceState::Idle);
        }
    }

    mod horizontal_scroll {
        use super::*;
        use crate::domain::{ConnectionId, TableKindInfo};
        use crate::policy::table_kind::{explorer_table_label, explorer_table_label_width};

        #[rstest]
        #[case(&["abcdefghij"], 4, 32)]
        #[case(&["日本語テスト"], 3, 32)]
        fn repeated_right_scroll_clamps_at_last_visible_column(
            #[case] names: &[&str],
            #[case] content_width: usize,
            #[case] presses: usize,
        ) {
            let mut state = state_with_named_tables(names, content_width);
            let expected = explorer_table_label_width(
                &state.tables()[0],
                state.session.active_database_type_or_default(),
            )
            .saturating_sub(content_width);

            for _ in 0..presses {
                state.route_now(scroll_action(ScrollTarget::Explorer, Right, Line));
            }

            assert_eq!(state.ui.explorer_horizontal_offset, expected);
        }

        #[test]
        fn right_presses_past_end_do_not_increase_offset() {
            let mut state = state_with_named_tables(&["abcdefghij"], 4);
            state.ui.explorer_horizontal_offset = explorer_table_label_width(
                &state.tables()[0],
                state.session.active_database_type_or_default(),
            )
            .saturating_sub(state.ui.explorer_content_width);

            for _ in 0..3 {
                state.route_now(scroll_action(ScrollTarget::Explorer, Right, Line));
            }

            assert_eq!(
                state.ui.explorer_horizontal_offset,
                explorer_table_label_width(
                    &state.tables()[0],
                    state.session.active_database_type_or_default(),
                )
                .saturating_sub(state.ui.explorer_content_width)
            );
        }

        #[test]
        fn left_press_after_end_recovers_one_column() {
            let mut state = state_with_named_tables(&["abcdefghij"], 4);
            state.ui.explorer_horizontal_offset = explorer_table_label_width(
                &state.tables()[0],
                state.session.active_database_type_or_default(),
            )
            .saturating_sub(state.ui.explorer_content_width);

            state.route_now(scroll_action(ScrollTarget::Explorer, Left, Line));

            assert_eq!(
                state.ui.explorer_horizontal_offset,
                explorer_table_label_width(
                    &state.tables()[0],
                    state.session.active_database_type_or_default(),
                )
                .saturating_sub(state.ui.explorer_content_width)
                .saturating_sub(1)
            );
        }

        #[test]
        fn right_scroll_uses_sqlite_table_name_width() {
            let mut state = AppState::new("test".to_string());
            state.focus_pane(FocusedPane::Explorer);
            state.ui.explorer_content_width = 4;
            state.session.activate_connection(
                &ConnectionId::from_string("sqlite-test"),
                "sqlite",
                &endpoint::sqlite("sqlite:///tmp/test.db"),
            );
            let summary = TableSummary::new("main".to_string(), "settings".to_string(), None)
                .with_kind_info(TableKindInfo {
                    without_rowid: true,
                    ..TableKindInfo::default()
                });
            state.session.set_metadata(Some(Arc::new({
                let mut metadata = DatabaseMetadata::new("test".to_string());
                metadata.table_summaries = vec![summary];
                metadata
            })));

            let expected = explorer_table_label_width(
                &state.tables()[0],
                state.session.active_database_type_or_default(),
            )
            .saturating_sub(4);
            for _ in 0..32 {
                state.route_now(scroll_action(ScrollTarget::Explorer, Right, Line));
            }

            assert_eq!(state.ui.explorer_horizontal_offset, expected);
            assert_eq!(expected, 4);
            assert_eq!(
                explorer_table_label(
                    &state.tables()[0],
                    state.session.active_database_type_or_default(),
                ),
                "settings"
            );
        }
    }
}
