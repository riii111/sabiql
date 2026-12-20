use crate::cmd::effect::Effect;
use crate::model::app_state::AppState;
use crate::model::browse::row_detail::RowDetailState;
use crate::model::shared::flash_timer::FlashId;
use crate::model::shared::input_mode::InputMode;
use crate::update::action::CopyTarget;
use crate::update::action::{ScrollAmount, ScrollDirection};

pub(in crate::update) fn open_modal_row_detail(state: &mut AppState) -> Vec<Effect> {
    let result = match state.query.visible_result() {
        Some(r) if !r.is_error() && r.data_row_count() > 0 => r,
        _ => return vec![],
    };

    let Some(row_idx) = state.result_interaction.selection().row() else {
        return vec![];
    };

    state.row_detail = if result.has_typed_values() {
        let Some(values) = result.values().get(row_idx) else {
            return vec![];
        };
        RowDetailState::open_with_values(&result.columns, values)
    } else {
        let Some(cells) = result.display_row_at(row_idx) else {
            return vec![];
        };
        RowDetailState::open(&result.columns, &cells)
    };
    state.modal.push_mode(InputMode::RowDetail);
    vec![]
}

pub(in crate::update) fn close_modal_row_detail(state: &mut AppState) -> Vec<Effect> {
    state.row_detail.close();
    state.modal.pop_mode();
    vec![]
}

pub(in crate::update) fn row_detail_yank(state: &AppState) -> Vec<Effect> {
    let content = state.row_detail.content_for_yank();
    vec![Effect::CopyToClipboard {
        content,
        target: CopyTarget::Panel(FlashId::RowDetail),
    }]
}

pub(in crate::update) fn row_detail_yank_json(state: &AppState) -> Vec<Effect> {
    let content = state.row_detail.json_for_yank();
    vec![Effect::CopyToClipboard {
        content,
        target: CopyTarget::Panel(FlashId::RowDetail),
    }]
}

pub(in crate::update) fn scroll_row_detail(
    state: &mut AppState,
    direction: ScrollDirection,
    amount: ScrollAmount,
) {
    match (direction, amount) {
        (ScrollDirection::Up, ScrollAmount::Line) => {
            state.row_detail.scroll_up_by(1);
        }
        (ScrollDirection::Down, ScrollAmount::Line) => {
            state
                .row_detail
                .scroll_down_by(1, state.row_detail_content_visible_rows());
        }
        (ScrollDirection::Up, ScrollAmount::ToStart) => {
            state.row_detail.scroll_to_start();
        }
        (ScrollDirection::Down, ScrollAmount::ToEnd) => {
            state
                .row_detail
                .scroll_to_end(state.row_detail_content_visible_rows());
        }
        (ScrollDirection::Left, ScrollAmount::Line) => {
            state.row_detail.scroll_left_by(1);
        }
        (ScrollDirection::Right, ScrollAmount::Line) => {
            state
                .row_detail
                .scroll_right_by(1, state.row_detail_content_visible_columns());
        }
        (_, ScrollAmount::HalfPage | ScrollAmount::FullPage) => {
            let visible = state.row_detail_content_visible_rows();
            if let Some(delta) = amount.page_delta(visible) {
                match direction {
                    ScrollDirection::Up => state.row_detail.scroll_up_by(delta),
                    ScrollDirection::Down => state.row_detail.scroll_down_by(delta, visible),
                    ScrollDirection::Left | ScrollDirection::Right => {}
                }
            }
        }
        _ => debug_assert!(
            false,
            "unsupported RowDetail scroll: {direction:?} {amount:?}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::action::Action;
    use crate::update::action::ScrollAmount::{FullPage, HalfPage, Line, ToEnd};
    use crate::update::action::ScrollDirection::{Down, Right, Up};
    use crate::update::test_fixtures::{
        TestActions, preview_row, scroll_action, typed_preview_row,
    };
    use std::sync::Arc;

    use crate::domain::{QueryResult, QuerySource, QueryValue};
    use crate::update::action::{ModalKind, ScrollTarget};

    fn state_with_result() -> AppState {
        let mut state = AppState::new("test".to_string());
        state.query.set_current_result(preview_row(
            "SELECT * FROM users",
            [("id", "1"), ("name", "alice")],
            1,
        ));
        state.result_interaction.activate_cell(0, 0);
        state
    }

    fn state_with_row_detail() -> AppState {
        let mut state = state_with_result();
        state.route_now(Action::OpenModal(ModalKind::RowDetail));
        state
    }

    #[test]
    fn open_builds_row_detail() {
        let mut state = state_with_result();

        state.route_now(Action::OpenModal(ModalKind::RowDetail));

        assert!(state.row_detail.is_active());
        assert_eq!(state.input_mode(), InputMode::RowDetail);
        assert!(state.row_detail.content().contains("id\n  1"));
        assert!(state.row_detail.content().contains("name\n  alice"));
        assert!(state.row_detail.json_for_yank().contains("\"id\": 1"));
        assert!(
            state
                .row_detail
                .json_for_yank()
                .contains("\"name\": \"alice\"")
        );
    }

    #[test]
    fn open_builds_row_detail_from_typed_values() {
        let mut state = AppState::new("test".to_string());
        state.query.set_current_result(typed_preview_row(
            "SELECT payload",
            [("payload", QueryValue::Blob(vec![0xAB, 0xCD]))],
            1,
        ));
        state.result_interaction.activate_cell(0, 0);

        state.route_now(Action::OpenModal(ModalKind::RowDetail));

        assert!(state.row_detail.content().contains("BLOB (2 bytes) AB CD"));
        assert!(state.row_detail.json_for_yank().contains("X'ABCD'"));
    }

    #[test]
    fn open_without_selection_is_noop() {
        let mut state = AppState::new("test".to_string());
        state
            .query
            .set_current_result(preview_row("SELECT 1", [("id", "1")], 1));

        state.route_now(Action::OpenModal(ModalKind::RowDetail));

        assert!(!state.row_detail.is_active());
        assert_eq!(state.input_mode(), InputMode::Normal);
    }

    #[test]
    fn close_clears_state() {
        let mut state = state_with_result();
        state.route_now(Action::OpenModal(ModalKind::RowDetail));
        assert!(state.row_detail.is_active());

        state.route_now(Action::CloseModal(ModalKind::RowDetail));

        assert!(!state.row_detail.is_active());
        assert_eq!(state.input_mode(), InputMode::Normal);
    }

    #[test]
    fn yank_display_text_returns_clipboard_effect() {
        let mut state = state_with_row_detail();

        let effects = state.route_now(Action::RowDetailYank);

        assert_eq!(effects.len(), 1);
        assert!(matches!(
            &effects[0],
            Effect::CopyToClipboard { content, target }
            if content.contains("id\n  1") && *target == CopyTarget::Panel(FlashId::RowDetail)
        ));
    }

    #[test]
    fn yank_json_returns_clipboard_effect() {
        let mut state = state_with_row_detail();

        let effects = state.route_now(Action::RowDetailYankJson);

        assert_eq!(effects.len(), 1);
        assert!(matches!(
            &effects[0],
            Effect::CopyToClipboard { content, target }
            if content.contains("\"name\": \"alice\"") && *target == CopyTarget::Panel(FlashId::RowDetail)
        ));
    }

    #[test]
    fn scroll_down_clamps_to_bottom_of_viewport() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 3;
        let line_count = state.row_detail.line_count();
        assert!(line_count > 3, "test content should span more than 3 lines");
        state.row_detail.scroll_down_by(line_count - 2, 1);

        state.route_now(scroll_action(ScrollTarget::RowDetail, Down, Line));

        assert_eq!(
            state.row_detail.scroll_offset(),
            line_count.saturating_sub(3)
        );
    }

    #[test]
    fn scroll_to_end_clamps_to_bottom_of_viewport() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 3;
        let line_count = state.row_detail.line_count();
        assert!(line_count > 3, "test content should span more than 3 lines");

        state.route_now(scroll_action(ScrollTarget::RowDetail, Down, ToEnd));

        assert_eq!(
            state.row_detail.scroll_offset(),
            line_count.saturating_sub(3)
        );
    }

    #[test]
    fn horizontal_scroll_right_clamps_to_content_width() {
        let mut state = AppState::new("test".to_string());
        state.query.set_current_result(preview_row(
            "SELECT * FROM users",
            [("note", "abcdefghijklmnopqrstuvwxyz")],
            1,
        ));
        state.result_interaction.activate_cell(0, 0);
        state.route_now(Action::OpenModal(ModalKind::RowDetail));
        state.ui.row_detail_content_visible_columns = 10;

        for _ in 0..100 {
            state.route_now(scroll_action(ScrollTarget::RowDetail, Right, Line));
        }

        assert_eq!(
            state.row_detail.horizontal_offset(),
            state.row_detail.content_width().saturating_sub(10)
        );
    }

    #[test]
    fn open_on_error_result_is_noop() {
        let mut state = AppState::new("test".to_string());
        state.query.set_current_result(Arc::new(QueryResult::error(
            "SELECT 1".to_string(),
            "boom".to_string(),
            0,
            QuerySource::Preview,
        )));

        state.route_now(Action::OpenModal(ModalKind::RowDetail));

        assert!(!state.row_detail.is_active());
        assert_eq!(state.input_mode(), InputMode::Normal);
    }

    #[test]
    fn open_on_empty_rows_is_noop() {
        let mut state = AppState::new("test".to_string());
        state
            .query
            .set_current_result(Arc::new(QueryResult::success(
                "SELECT 1".to_string(),
                vec!["id".to_string()],
                vec![],
                0,
                QuerySource::Preview,
            )));

        state.route_now(Action::OpenModal(ModalKind::RowDetail));

        assert!(!state.row_detail.is_active());
        assert_eq!(state.input_mode(), InputMode::Normal);
    }

    #[test]
    fn scroll_full_page_down_clamps_to_bottom() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 3;
        let line_count = state.row_detail.line_count();
        assert!(line_count > 3);

        state.route_now(scroll_action(ScrollTarget::RowDetail, Down, FullPage));

        assert_eq!(
            state.row_detail.scroll_offset(),
            line_count.saturating_sub(3)
        );
    }

    #[test]
    fn scroll_full_page_up_from_bottom_stops_at_top() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 3;
        let line_count = state.row_detail.line_count();
        state
            .row_detail
            .scroll_down_by(line_count.saturating_sub(3), 3);

        state.route_now(scroll_action(ScrollTarget::RowDetail, Up, FullPage));

        assert_eq!(state.row_detail.scroll_offset(), 0);
    }

    #[test]
    fn scroll_half_page_down_clamps_to_bottom() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 3;
        let line_count = state.row_detail.line_count();
        let max_scroll = line_count.saturating_sub(3);
        state.row_detail.scroll_down_by(max_scroll, 3);

        state.route_now(scroll_action(ScrollTarget::RowDetail, Down, HalfPage));

        assert_eq!(state.row_detail.scroll_offset(), max_scroll);
    }

    #[test]
    fn scroll_half_page_down_moves_by_half_visible_rows() {
        let mut state = state_with_row_detail();
        state.ui.row_detail_content_visible_rows = 2;

        state.route_now(scroll_action(ScrollTarget::RowDetail, Down, HalfPage));

        assert_eq!(state.row_detail.scroll_offset(), 1);
    }

    #[test]
    fn scroll_half_page_up_from_bottom_stops_at_top() {
        let mut state = state_with_row_detail();
        // Make the half-page delta (visible / 2 = 5) larger than the starting
        // offset so the test actually exercises saturating_sub clamping.
        state.row_detail.scroll_down_by(2, 1);
        state.ui.row_detail_content_visible_rows = 10;

        state.route_now(scroll_action(ScrollTarget::RowDetail, Up, HalfPage));

        assert_eq!(state.row_detail.scroll_offset(), 0);
    }
}
