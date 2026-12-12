use crate::model::app_state::AppState;
use crate::model::explain_context::ExplainContext;
use crate::update::action::{ScrollAmount, ScrollDirection};

pub(in crate::update) fn scroll_explain_confirm(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match amount {
        ScrollAmount::Line => {
            let content_lines = state
                .sql_modal
                .editor
                .content()
                .chars()
                .count()
                .saturating_add(32);
            let modal_inner = ExplainContext::modal_inner_height(state.ui.terminal_height);
            let max = content_lines.saturating_sub(modal_inner);
            let max = state.explain.confirmation_max_scroll(max);
            let offset = &mut state.explain.confirm_scroll_offset;
            offset.scroll(direction, 1, max);
        }
        _ => debug_assert!(
            false,
            "unsupported SqlConfirmation scroll: {direction:?} {amount:?}"
        ),
    }
}

pub(in crate::update) fn scroll_explain_plan(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match amount {
        ScrollAmount::Line => {
            let max = state.explain.plan_max_scroll(state.ui.terminal_height);
            let offset = &mut state.explain.scroll_offset;
            offset.scroll(direction, 1, max);
        }
        _ => debug_assert!(
            false,
            "unsupported ExplainPlan scroll: {direction:?} {amount:?}"
        ),
    }
}

pub(in crate::update) fn scroll_explain_compare(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match amount {
        ScrollAmount::Line => {
            let max = state.explain.compare_max_scroll(state.ui.terminal_height);
            let offset = &mut state.explain.compare_scroll_offset;
            offset.scroll(direction, 1, max);
        }
        _ => debug_assert!(
            false,
            "unsupported ExplainCompare scroll: {direction:?} {amount:?}"
        ),
    }
}
