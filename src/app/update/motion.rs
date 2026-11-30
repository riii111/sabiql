use std::time::Instant;

use crate::model::app_state::AppState;
use crate::model::shared::focused_pane::FocusedPane;
use crate::model::shared::motion::ScrolledPane;
use crate::update::action::{Action, ScrollAmount, ScrollDirection, ScrollTarget};

/// What was on screen before an action, so transitions start from it.
pub(super) struct MotionProbe {
    focused_pane: FocusedPane,
    shows_overlay: bool,
    scroll_before: Option<(ScrolledPane, usize)>,
    column_before: usize,
    horizontal_scroll: bool,
    result_generation: u64,
}

impl MotionProbe {
    pub(super) fn capture(state: &AppState, action: &Action) -> Self {
        Self {
            focused_pane: state.ui.focused_pane(),
            shows_overlay: state.input_mode().shows_overlay(),
            column_before: state.result_interaction.horizontal_offset(),
            horizontal_scroll: matches!(
                action,
                Action::Scroll {
                    target: ScrollTarget::Result,
                    direction: ScrollDirection::Left | ScrollDirection::Right,
                    amount: ScrollAmount::Line,
                }
            ),
            result_generation: state.query.result_generation(),
            scroll_before: animated_scroll_pane(state, action)
                .map(|pane| (pane, scroll_offset(state, pane))),
        }
    }

    pub(super) fn record(self, state: &mut AppState, now: Instant) {
        let shows_overlay = state.input_mode().shows_overlay();
        // Switching between modals keeps the scrim, so only a modal opened over the panes fades in.
        if shows_overlay && !self.shows_overlay {
            state.motion.begin_modal(now);
        }
        if !shows_overlay && self.shows_overlay {
            state.motion.begin_modal_close(now);
        }
        // Pane borders are hidden under a modal, so a focus change there needs no transition.
        if !shows_overlay {
            state
                .motion
                .begin_focus(self.focused_pane, state.ui.focused_pane(), now);
        }
        // A scroll animation only ever shows the way to the confirmed offset, so any other change to that pane ends it.
        if let Some((pane, target)) = state.motion.scroll_target()
            && (scroll_offset(state, pane) != target || !is_animatable(state, pane))
        {
            state.motion.cancel_scroll();
        }
        let column = state.result_interaction.horizontal_offset();
        if self.result_generation != state.query.result_generation()
            || !is_animatable(state, ScrolledPane::Result)
        {
            state.motion.cancel_column_scroll();
        } else if column != self.column_before {
            if self.horizontal_scroll {
                state
                    .motion
                    .begin_column_scroll(self.column_before, column, now);
            } else {
                state.motion.cancel_column_scroll();
            }
        }
        if let Some((pane, before)) = self.scroll_before {
            let after = scroll_offset(state, pane);
            state.motion.begin_scroll(pane, before, after, now);
        }
    }
}

fn animated_scroll_pane(state: &AppState, action: &Action) -> Option<ScrolledPane> {
    let pane = match action {
        // Line steps stay immediate because key repeat and the mouse wheel already move one row at a time.
        Action::Scroll { target, amount, .. } if *amount != ScrollAmount::Line => {
            scrolled_pane(*target)?
        }
        _ => return None,
    };
    is_animatable(state, pane).then_some(pane)
}

fn scrolled_pane(target: ScrollTarget) -> Option<ScrolledPane> {
    Some(match target {
        ScrollTarget::Result => ScrolledPane::Result,
        ScrollTarget::Inspector => ScrolledPane::Inspector,
        ScrollTarget::Help => ScrolledPane::Help,
        // Detail views keep their offset private, the other views only scroll by lines, and the explorer moves a selection.
        ScrollTarget::ExplainPlan
        | ScrollTarget::ExplainCompare
        | ScrollTarget::SqliteDiagnostics
        | ScrollTarget::CellDetail
        | ScrollTarget::RowDetail
        | ScrollTarget::ConnectionError
        | ScrollTarget::ConfirmDialog
        | ScrollTarget::ExplainConfirm
        | ScrollTarget::Explorer => return None,
    })
}

// A selected row or cell must stay in view on every frame, so the result pane animates only while nothing is selected.
fn is_animatable(state: &AppState, pane: ScrolledPane) -> bool {
    pane != ScrolledPane::Result || state.result_interaction.selection().row().is_none()
}

fn scroll_offset(state: &AppState, pane: ScrolledPane) -> usize {
    match pane {
        ScrolledPane::Result => state.result_interaction.scroll_offset(),
        ScrolledPane::Inspector => state.ui.inspector_scroll_offset,
        ScrolledPane::Help => state.ui.help().scroll_offset(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use std::sync::Arc;

    use crate::domain::{QueryResult, QuerySource};
    use crate::model::shared::input_mode::InputMode;
    use crate::update::reducer::reduce;

    fn motion_state() -> AppState {
        let mut state = AppState::new("test".to_string());
        state.motion.enable();
        state
    }

    fn page_down() -> Action {
        Action::Scroll {
            target: ScrollTarget::Result,
            direction: ScrollDirection::Down,
            amount: ScrollAmount::HalfPage,
        }
    }

    #[test]
    fn opening_modal_over_panes_starts_fade() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &Action::None);

        state.modal.set_mode(InputMode::Help);
        probe.record(&mut state, now);

        assert!(state.motion.modal_progress(now).is_some());
    }

    #[test]
    fn switching_between_modals_keeps_scrim_settled() {
        let mut state = motion_state();
        state.modal.set_mode(InputMode::CommandPalette);
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &Action::None);

        state.modal.replace_mode(InputMode::Settings);
        probe.record(&mut state, now);

        assert_eq!(state.motion.modal_progress(now), None);
    }

    #[test]
    fn focus_change_in_browse_starts_transition() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &Action::None);

        state.focus_pane(FocusedPane::Result);
        probe.record(&mut state, now);

        let transition = state.motion.focus_transition(now).expect("transition");
        assert_eq!(transition.from, FocusedPane::Explorer);
        assert_eq!(transition.to, FocusedPane::Result);
    }

    #[test]
    fn focus_change_under_modal_skips_transition() {
        let mut state = motion_state();
        state.modal.set_mode(InputMode::Help);
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &Action::None);

        state.focus_pane(FocusedPane::Result);
        probe.record(&mut state, now);

        assert_eq!(state.motion.focus_transition(now), None);
    }

    #[test]
    fn page_scroll_animates_from_previous_offset() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());

        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);

        assert_eq!(state.motion.scroll_offset(ScrolledPane::Result, 20, now), 0);
        assert_eq!(
            state
                .motion
                .scroll_offset(ScrolledPane::Result, 20, now + Duration::from_secs(1)),
            20
        );
    }

    #[test]
    fn closing_modal_to_panes_starts_fade_out() {
        let mut state = motion_state();
        state.modal.set_mode(InputMode::Help);
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &Action::None);

        state.modal.set_mode(InputMode::Normal);
        probe.record(&mut state, now);

        assert_eq!(state.motion.modal_close_dim(now), Some(1.0));
    }

    #[test]
    fn help_page_scroll_animates() {
        let mut state = motion_state();
        state.modal.set_mode(InputMode::Help);
        let now = Instant::now();
        let action = Action::Scroll {
            target: ScrollTarget::Help,
            direction: ScrollDirection::Down,
            amount: ScrollAmount::HalfPage,
        };
        let probe = MotionProbe::capture(&state, &action);

        state.ui.help_mut().set_scroll_offset(12);
        probe.record(&mut state, now);

        assert_eq!(state.motion.scroll_offset(ScrolledPane::Help, 12, now), 0);
    }

    #[test]
    fn line_scroll_after_page_jump_ends_the_animation() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);
        let line_up = Action::Scroll {
            target: ScrollTarget::Result,
            direction: ScrollDirection::Up,
            amount: ScrollAmount::Line,
        };

        let probe = MotionProbe::capture(&state, &line_up);
        state.result_interaction.set_scroll_offset(19);
        probe.record(&mut state, now);
        let probe = MotionProbe::capture(&state, &line_up);
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);

        assert_eq!(
            state.motion.scroll_offset(ScrolledPane::Result, 20, now),
            20
        );
    }

    #[test]
    fn page_jump_with_a_selected_cell_moves_at_once() {
        let mut state = motion_state();
        state.result_interaction.activate_cell(0, 0);
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());

        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);

        assert_eq!(
            state.motion.scroll_offset(ScrolledPane::Result, 20, now),
            20
        );
    }

    #[test]
    fn selecting_a_cell_during_page_animation_ends_it() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);

        let probe = MotionProbe::capture(&state, &Action::None);
        state.result_interaction.activate_cell(25, 0);
        probe.record(&mut state, now);

        assert_eq!(
            state.motion.scroll_offset(ScrolledPane::Result, 20, now),
            20
        );
    }

    #[test]
    fn second_page_jump_starts_from_confirmed_offset() {
        let mut state = motion_state();
        let start = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, start);
        let midway = start + Duration::from_millis(40);

        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(40);
        probe.record(&mut state, midway);

        assert_eq!(
            state.motion.scroll_offset(ScrolledPane::Result, 40, midway),
            20
        );
    }

    #[test]
    fn selecting_a_cell_mid_animation_settles_on_the_page_target() {
        let mut state = motion_state();
        let rows = (0..60).map(|i| vec![i.to_string()]).collect();
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                "SELECT id".to_string(),
                vec!["id".to_string()],
                rows,
                1,
                QuerySource::Preview,
            )));
        let start = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, start);
        let midway = start + Duration::from_millis(30);

        reduce(&mut state, Action::ResultActivateCell, midway);

        assert_eq!(state.result_interaction.selection().row(), Some(20));
        assert_eq!(state.motion.scroll_target(), None);
    }

    #[test]
    fn animation_tick_keeps_the_scroll_animation() {
        let mut state = motion_state();
        let now = Instant::now();
        let probe = MotionProbe::capture(&state, &page_down());
        state.result_interaction.set_scroll_offset(20);
        probe.record(&mut state, now);

        reduce(&mut state, Action::Render, now);

        assert_eq!(state.motion.scroll_offset(ScrolledPane::Result, 20, now), 0);
    }

    #[test]
    fn line_step_mid_animation_settles_on_the_page_target_first() {
        let mut state = motion_state();
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                "SELECT id".to_string(),
                vec!["id".to_string()],
                (0..60).map(|i| vec![i.to_string()]).collect(),
                1,
                QuerySource::Preview,
            )));
        state.ui.set_result_pane_height(24);
        let start = Instant::now();
        reduce(&mut state, page_down(), start);
        let target = state.result_interaction.scroll_offset();
        let line_up = Action::Scroll {
            target: ScrollTarget::Result,
            direction: ScrollDirection::Up,
            amount: ScrollAmount::Line,
        };

        reduce(&mut state, line_up, start + Duration::from_millis(30));

        assert_eq!(state.result_interaction.scroll_offset(), target - 1);
        assert_eq!(state.motion.scroll_target(), None);
    }

    #[test]
    fn horizontal_step_mid_animation_keeps_the_page_jump() {
        let mut state = motion_state();
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                "SELECT a, b".to_string(),
                vec!["a".to_string(), "b".to_string()],
                (0..60)
                    .map(|i| vec![i.to_string(), i.to_string()])
                    .collect(),
                1,
                QuerySource::Preview,
            )));
        state.ui.set_result_pane_height(24);
        let start = Instant::now();
        reduce(&mut state, page_down(), start);
        let target = state.result_interaction.scroll_offset();
        let drawn_at = start + Duration::from_millis(30);
        state.motion.note_frame(drawn_at);
        let right = Action::Scroll {
            target: ScrollTarget::Result,
            direction: ScrollDirection::Right,
            amount: ScrollAmount::Line,
        };

        state.ui.result_viewport_plan.max_offset = 1;
        reduce(&mut state, right, drawn_at);

        assert_eq!(state.result_interaction.horizontal_offset(), 1);
        assert!(state.motion.result_column_position(1, drawn_at) < 1.0);

        assert_eq!(state.result_interaction.scroll_offset(), target);
        assert_eq!(
            state.motion.scroll_target(),
            Some((ScrolledPane::Result, target))
        );
    }

    #[test]
    fn selecting_a_cell_during_horizontal_scroll_settles_on_its_column() {
        let mut state = motion_state();
        state.ui.result_viewport_plan.max_offset = 1;
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                String::new(),
                vec!["a".into(), "b".into()],
                vec![vec!["1".into(), "2".into()]],
                0,
                QuerySource::Preview,
            )));
        let start = Instant::now();
        reduce(
            &mut state,
            Action::Scroll {
                target: ScrollTarget::Result,
                direction: ScrollDirection::Right,
                amount: ScrollAmount::Line,
            },
            start,
        );
        assert!(state.motion.next_frame(start).is_some());

        let midway = start + Duration::from_millis(30);
        reduce(&mut state, Action::ResultActivateCell, midway);
        assert_eq!(state.result_interaction.selection().cell(), Some(1));
        assert!(state.motion.next_frame(midway).is_none());
    }

    #[test]
    fn line_scroll_draws_new_offset_immediately() {
        let mut state = motion_state();
        let now = Instant::now();
        let line_down = Action::Scroll {
            target: ScrollTarget::Result,
            direction: ScrollDirection::Down,
            amount: ScrollAmount::Line,
        };
        let probe = MotionProbe::capture(&state, &line_down);

        state.result_interaction.set_scroll_offset(1);
        probe.record(&mut state, now);

        assert_eq!(state.motion.scroll_offset(ScrolledPane::Result, 1, now), 1);
    }
}
