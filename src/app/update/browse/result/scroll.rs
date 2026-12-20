use crate::cmd::effect::Effect;
use crate::domain::QueryResult;
use crate::model::app_state::AppState;
use crate::model::shared::key_sequence::KeySequenceState;
use crate::model::shared::viewport::{
    calculate_next_column_offset, calculate_prev_column_offset, max_scroll_offset,
};
use crate::update::action::{CursorPosition, ScrollAmount, ScrollDirection};

pub(super) fn result_row_count(state: &AppState) -> usize {
    state
        .query
        .visible_result()
        .map_or(0, QueryResult::data_row_count)
}

pub(super) fn result_col_count(state: &AppState) -> usize {
    state.query.visible_result().map_or(0, |r| r.columns.len())
}

pub(super) fn result_max_scroll(state: &AppState) -> usize {
    let visible = state.result_visible_rows();
    max_scroll_offset(result_row_count(state), visible)
}

fn ensure_row_visible(state: &mut AppState) {
    if let Some(row) = state.result_interaction.selection().row() {
        let visible = state.result_visible_rows();
        if visible == 0 {
            return;
        }
        let scroll_offset = state.result_interaction.scroll_offset();
        if row < scroll_offset {
            state.result_interaction.set_scroll_offset(row);
        } else if row >= scroll_offset + visible {
            state
                .result_interaction
                .set_scroll_offset(row - visible + 1);
        }
    }
}

fn move_row_or_scroll(state: &mut AppState, new_row: usize, scroll_fn: impl FnOnce(&mut AppState)) {
    if state.result_interaction.selection().row().is_some() {
        state.result_interaction.move_row(new_row);
        ensure_row_visible(state);
    } else {
        scroll_fn(state);
    }
}

fn page_scroll_delta(state: &AppState, amount: ScrollAmount) -> Option<usize> {
    amount.page_delta(state.result_visible_rows())
}

fn scroll_result_by(state: &mut AppState, direction: ScrollDirection, delta: usize) {
    let max_scroll = result_max_scroll(state);
    state
        .result_interaction
        .set_scroll_offset(direction.clamp_vertical_offset(
            state.result_interaction.scroll_offset(),
            max_scroll,
            delta,
        ));
}

fn move_result_row_and_scroll(state: &mut AppState, direction: ScrollDirection, delta: usize) {
    let max_row = result_row_count(state).saturating_sub(1);
    if let Some(row) = state.result_interaction.selection().row() {
        let new_row = match direction {
            ScrollDirection::Down => (row + delta).min(max_row),
            ScrollDirection::Up => row.saturating_sub(delta),
            _ => row,
        };
        state.result_interaction.move_row(new_row);
    }
    scroll_result_by(state, direction, delta);
}

pub(in crate::update) fn scroll_result(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match (direction, amount) {
        (ScrollDirection::Up, ScrollAmount::Line) => {
            let new_row = state
                .result_interaction
                .selection()
                .row()
                .and_then(|r| r.checked_sub(1));
            match new_row {
                Some(r) => move_row_or_scroll(state, r, |_| {}),
                None if state.result_interaction.selection().row().is_none() => {
                    state.result_interaction.set_scroll_offset(
                        state.result_interaction.scroll_offset().saturating_sub(1),
                    );
                }
                _ => {} // row == 0, no-op
            }
        }
        (ScrollDirection::Down, ScrollAmount::Line) => {
            let max_row = result_row_count(state).saturating_sub(1);
            let new_row = state
                .result_interaction
                .selection()
                .row()
                .map_or(0, |r| (r + 1).min(max_row));
            move_row_or_scroll(state, new_row, |s| {
                let max_scroll = result_max_scroll(s);
                if s.result_interaction.scroll_offset() < max_scroll {
                    s.result_interaction
                        .set_scroll_offset(s.result_interaction.scroll_offset() + 1);
                }
            });
        }
        (ScrollDirection::Up, ScrollAmount::ToStart) => {
            move_row_or_scroll(state, 0, |s| s.result_interaction.set_scroll_offset(0));
        }
        (ScrollDirection::Down, ScrollAmount::ToEnd) => {
            let max_row = result_row_count(state).saturating_sub(1);
            let max_scroll = result_max_scroll(state);
            move_row_or_scroll(state, max_row, |s| {
                s.result_interaction.set_scroll_offset(max_scroll);
            });
        }
        (ScrollDirection::Up, ScrollAmount::ViewportMiddle | ScrollAmount::ViewportTop)
        | (ScrollDirection::Down, ScrollAmount::ViewportBottom) => {
            if state.result_interaction.selection().row().is_some() {
                let position = match amount {
                    ScrollAmount::ViewportTop => CursorPosition::Top,
                    ScrollAmount::ViewportMiddle => CursorPosition::Center,
                    _ => CursorPosition::Bottom,
                };
                let target = position.viewport_item(
                    state.result_interaction.scroll_offset(),
                    state.result_visible_rows(),
                    result_row_count(state),
                );
                state.result_interaction.move_row(target);
                ensure_row_visible(state);
            }
        }
        (
            ScrollDirection::Down | ScrollDirection::Up,
            ScrollAmount::HalfPage | ScrollAmount::FullPage,
        ) => {
            let delta = page_scroll_delta(state, amount).unwrap_or(0);
            if delta > 0 {
                move_result_row_and_scroll(state, direction, delta);
            }
        }
        (ScrollDirection::Left, ScrollAmount::Line) => {
            state
                .result_interaction
                .set_horizontal_offset(calculate_prev_column_offset(
                    state.result_interaction.horizontal_offset(),
                ));
        }
        (ScrollDirection::Right, ScrollAmount::Line) => {
            state
                .result_interaction
                .set_horizontal_offset(calculate_next_column_offset(
                    state.result_interaction.horizontal_offset(),
                    state.ui.result_viewport_plan.max_offset,
                ));
        }
        _ => debug_assert!(false, "unsupported Result scroll: {direction:?} {amount:?}"),
    }
}

// Scroll-to-cursor (zz/zt/zb): only meaningful with an active cell
pub(in crate::update) fn scroll_to_cursor_result(
    state: &mut AppState,
    position: CursorPosition,
) -> Vec<Effect> {
    state.ui.key_sequence = KeySequenceState::Idle;
    if let Some(row) = state.result_interaction.selection().row()
        && let Some(offset) =
            position.scroll_offset(row, state.result_visible_rows(), result_max_scroll(state))
    {
        state.result_interaction.set_scroll_offset(offset);
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use crate::update::test_fixtures::TestActions;
    use std::sync::Arc;

    use super::*;
    use crate::domain::QuerySource;
    use crate::model::shared::key_sequence::Prefix;
    use crate::update::action::{Action, ScrollTarget, ScrollToCursorTarget};
    use crate::update::reducer::reduce;
    use std::time::Instant;

    fn state_with_result_rows(rows: usize, pane_height: u16) -> AppState {
        let mut state = AppState::new("test".to_string());
        state.ui.set_result_pane_height(pane_height);
        let result_rows: Vec<Vec<String>> = (0..rows).map(|i| vec![format!("{}", i)]).collect();
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                String::new(),
                vec!["id".to_string()],
                result_rows,
                1,
                QuerySource::Preview,
            )));
        state
    }

    #[test]
    fn scroll_at_a_boundary_only_redraws_when_something_visible_changes() {
        let mut state = state_with_result_rows(100, 25);
        let scroll = |direction| Action::Scroll {
            target: ScrollTarget::Result,
            direction,
            amount: ScrollAmount::Line,
        };
        let now = Instant::now();
        state.clear_dirty();
        reduce(&mut state, scroll(ScrollDirection::Up), now);
        reduce(&mut state, scroll(ScrollDirection::Left), now);
        assert!(!state.render_dirty);

        reduce(&mut state, scroll(ScrollDirection::Down), now);
        assert!(state.render_dirty);
        state.clear_dirty();
        state.ui.result_viewport_plan.max_offset = 1;
        reduce(&mut state, scroll(ScrollDirection::Right), now);
        assert!(state.render_dirty);
        state.clear_dirty();
        reduce(&mut state, scroll(ScrollDirection::Right), now);
        assert!(!state.render_dirty);

        state.result_interaction.activate_cell(0, 0);
        reduce(&mut state, Action::ResultCellLeft, now);
        assert!(!state.render_dirty);
        state.result_interaction.start_yank_operator();
        reduce(&mut state, Action::ResultCellLeft, now);
        assert!(state.render_dirty);
        assert!(!state.result_interaction.is_yank_operator_pending());

        state.clear_dirty();
        state.messages.set_error("previous error".into());
        state.dismiss_input_error();
        reduce(&mut state, Action::ResultCellLeft, now);
        assert!(state.render_dirty);
        assert!(state.messages.last_error().is_none());
    }

    mod page_scroll {
        use super::*;

        fn scroll(state: &mut AppState, direction: ScrollDirection, amount: ScrollAmount) {
            state.route_now(Action::Scroll {
                target: ScrollTarget::Result,
                direction,
                amount,
            });
        }

        mod scroll_mode {
            use super::*;

            #[test]
            fn half_page_down_from_top() {
                let mut state = state_with_result_rows(100, 25);
                // visible = 25 - 5 = 20, half = 10
                scroll(&mut state, ScrollDirection::Down, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.scroll_offset(), 10);
            }

            #[test]
            fn half_page_up_from_middle() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.set_scroll_offset(50);

                scroll(&mut state, ScrollDirection::Up, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.scroll_offset(), 40);
            }

            #[test]
            fn full_page_down_clamped_at_max() {
                let mut state = state_with_result_rows(30, 25);
                // visible = 20, max_scroll = 30-20 = 10
                state.result_interaction.set_scroll_offset(5);

                scroll(&mut state, ScrollDirection::Down, ScrollAmount::FullPage);

                assert_eq!(state.result_interaction.scroll_offset(), 10);
            }

            #[test]
            fn full_page_up_clamped_at_zero() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.set_scroll_offset(5);

                scroll(&mut state, ScrollDirection::Up, ScrollAmount::FullPage);

                assert_eq!(state.result_interaction.scroll_offset(), 0);
            }
        }

        mod viewport_position {
            use super::*;

            #[test]
            fn scroll_middle_moves_row_to_viewport_center_in_cell_active() {
                let mut state = state_with_result_rows(100, 25);
                // visible = 20, mid_viewport = 10, target = 0 + 10 = 10
                state.result_interaction.activate_cell(0, 0);

                scroll(
                    &mut state,
                    ScrollDirection::Up,
                    ScrollAmount::ViewportMiddle,
                );

                assert_eq!(state.result_interaction.selection().row(), Some(10));
            }

            #[test]
            fn scroll_middle_is_noop_in_scroll_mode() {
                let mut state = state_with_result_rows(100, 25);

                scroll(
                    &mut state,
                    ScrollDirection::Up,
                    ScrollAmount::ViewportMiddle,
                );

                assert_eq!(state.result_interaction.scroll_offset(), 0);
            }
        }

        mod cell_active {
            use super::*;

            #[test]
            fn half_page_up_moves_both_cursor_and_viewport() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(30, 0);
                state.result_interaction.set_scroll_offset(25);

                scroll(&mut state, ScrollDirection::Up, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.selection().row(), Some(20));
                assert_eq!(state.result_interaction.scroll_offset(), 15);
            }

            #[test]
            fn half_page_down_preserves_relative_position() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(15, 3);
                state.result_interaction.set_scroll_offset(10);

                scroll(&mut state, ScrollDirection::Down, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.selection().row(), Some(25));
                assert_eq!(state.result_interaction.selection().cell(), Some(3));
                assert_eq!(state.result_interaction.scroll_offset(), 20);
                let relative = state.result_interaction.selection().row().unwrap()
                    - state.result_interaction.scroll_offset();
                assert_eq!(relative, 5);
            }

            #[test]
            fn half_page_down_preserves_column() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(10, 3);
                state.result_interaction.set_scroll_offset(5);

                scroll(&mut state, ScrollDirection::Down, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.selection().row(), Some(20));
                assert_eq!(state.result_interaction.selection().cell(), Some(3));
                assert_eq!(state.result_interaction.scroll_offset(), 15);
            }

            #[test]
            fn full_page_down_moves_both() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(10, 0);
                state.result_interaction.set_scroll_offset(5);

                scroll(&mut state, ScrollDirection::Down, ScrollAmount::FullPage);

                assert_eq!(state.result_interaction.selection().row(), Some(30));
                assert_eq!(state.result_interaction.scroll_offset(), 25);
            }

            #[test]
            fn full_page_up_moves_both() {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(40, 0);
                state.result_interaction.set_scroll_offset(30);

                scroll(&mut state, ScrollDirection::Up, ScrollAmount::FullPage);

                assert_eq!(state.result_interaction.selection().row(), Some(20));
                assert_eq!(state.result_interaction.scroll_offset(), 10);
            }
        }

        mod boundary_conditions {
            use super::*;
            use ScrollAmount::{FullPage, HalfPage};
            use ScrollDirection::{Down, Up};

            #[test]
            fn zero_height_scroll_mode_is_noop() {
                let mut state = state_with_result_rows(100, 0);
                scroll(&mut state, ScrollDirection::Down, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.scroll_offset(), 0);
            }

            #[test]
            fn data_fewer_than_viewport_scroll_stays_zero() {
                let mut state = state_with_result_rows(10, 25);
                state.result_interaction.activate_cell(3, 0);

                scroll(&mut state, ScrollDirection::Down, ScrollAmount::HalfPage);

                assert_eq!(state.result_interaction.selection().row(), Some(9));
                assert_eq!(state.result_interaction.scroll_offset(), 0);
            }

            #[rstest::rstest]
            #[case::half_down(HalfPage, Down, (95, 75), (99, 80))]
            #[case::half_up(HalfPage, Up, (5, 3), (0, 0))]
            #[case::full_down(FullPage, Down, (90, 75), (99, 80))]
            #[case::full_up(FullPage, Up, (10, 5), (0, 0))]
            fn page_motion_clamps_selected_row_and_offset(
                #[case] amount: ScrollAmount,
                #[case] direction: ScrollDirection,
                #[case] start: (usize, usize),
                #[case] expected: (usize, usize),
            ) {
                let mut state = state_with_result_rows(100, 25);
                state.result_interaction.activate_cell(start.0, 0);
                state.result_interaction.set_scroll_offset(start.1);

                scroll(&mut state, direction, amount);

                assert_eq!(state.result_interaction.selection().row(), Some(expected.0));
                assert_eq!(state.result_interaction.scroll_offset(), expected.1);
            }

            #[rstest::rstest]
            #[case::half(HalfPage)]
            #[case::full(FullPage)]
            fn zero_visible_rows_leave_the_cell_and_offset_unchanged(#[case] amount: ScrollAmount) {
                let mut state = state_with_result_rows(100, 0);
                state.result_interaction.activate_cell(5, 1);
                state.result_interaction.set_scroll_offset(3);

                scroll(&mut state, ScrollDirection::Down, amount);

                assert_eq!(state.result_interaction.selection().row(), Some(5));
                assert_eq!(state.result_interaction.selection().cell(), Some(1));
                assert_eq!(state.result_interaction.scroll_offset(), 3);
            }
        }
    }

    mod result_scroll_to_cursor {
        use super::*;

        #[rstest::rstest]
        #[case::center(CursorPosition::Center, 50, 50, 40)]
        #[case::top(CursorPosition::Top, 30, 20, 30)]
        #[case::bottom(CursorPosition::Bottom, 30, 30, 11)]
        #[case::clamp_top(CursorPosition::Top, 95, 80, 80)]
        fn positions_selected_row_and_consumes_z(
            #[case] position: CursorPosition,
            #[case] row: usize,
            #[case] offset: usize,
            #[case] expected: usize,
        ) {
            let mut state = state_with_result_rows(100, 25);
            state.result_interaction.activate_cell(row, 0);
            state.result_interaction.set_scroll_offset(offset);
            state.ui.key_sequence = KeySequenceState::WaitingSecondKey(Prefix::Z);

            state.route_now(Action::ScrollToCursor {
                target: ScrollToCursorTarget::Result,
                position,
            });

            assert_eq!(state.result_interaction.scroll_offset(), expected);
            assert_eq!(state.ui.key_sequence, KeySequenceState::Idle);
        }

        #[test]
        fn scroll_cursor_center_is_noop_in_scroll_mode() {
            let mut state = state_with_result_rows(100, 25);
            state.result_interaction.set_scroll_offset(20);
            state.ui.key_sequence = KeySequenceState::WaitingSecondKey(Prefix::Z);

            state.route_now(Action::ScrollToCursor {
                target: ScrollToCursorTarget::Result,
                position: CursorPosition::Center,
            });

            // No row selected, offset unchanged
            assert_eq!(state.result_interaction.scroll_offset(), 20);
            assert_eq!(state.ui.key_sequence, KeySequenceState::Idle);
        }
    }
}
