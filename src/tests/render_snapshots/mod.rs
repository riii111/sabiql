use crate::tests::harness;

use harness::fixtures;
use harness::{
    create_test_state, create_test_terminal, create_test_terminal_sized, postgres_connected_state,
    render_and_get_buffer_at, render_footer_to_string, render_modal_to_string, render_to_string,
    test_instant,
};

use std::sync::Arc;

use sabiql_app::model::app_state::AppState;
use sabiql_app::model::connection::error::ConnectionErrorInfo;
use sabiql_app::model::connection::setup::ConnectionField;
use sabiql_app::model::shared::focused_pane::FocusedPane;
use sabiql_app::model::shared::input_mode::InputMode;
use sabiql_app::model::shared::text_input::TextInputState;
use sabiql_app::model::sql_editor::completion::{CompletionCandidate, CompletionKind};
use sabiql_app::model::sql_editor::modal::{AdhocSuccessSnapshot, SqlModalTab};
use sabiql_app::policy::json::json_diff::compute_json_diff;
use sabiql_app::policy::write::write_guardrails::{
    ColumnDiff, GuardrailDecision, TargetSummary, WriteOperation, WritePreview,
};
use sabiql_app::ports::outbound::{ConnectionFailureKind, DbOperationError};
use sabiql_domain::test_support::endpoint;
use sabiql_domain::test_support::table;
use sabiql_domain::{
    ColumnAttributes, CommandTag, DatabaseType, FkAction, ForeignKey, Index, IndexAttributes,
    IndexType, QuerySource,
};

mod confirm_dialogs;
mod connection_flow;
mod connection_management;
mod er_diagram;
mod explain_scroll;
mod initial_state;
mod inspector;
mod overlays;
mod result_pane;
mod style_assertions;
mod table_explorer;

fn default_screen(state: &mut AppState) -> String {
    render_to_string(&mut create_test_terminal(), state)
}

fn default_footer(state: &mut AppState) -> String {
    render_footer_to_string(&mut create_test_terminal(), state)
}

fn default_modal(state: &mut AppState) -> String {
    render_modal_to_string(&mut create_test_terminal(), state)
}

fn selected_json_cell() -> (AppState, std::time::Instant) {
    use sabiql_domain::{Column, QueryResult};
    let now = test_instant();
    let mut state = postgres_connected_state();
    let mut table = fixtures::sample_postgres_table_detail();
    table.columns.push(Column {
        name: "settings".to_string(),
        data_type: "jsonb".to_string(),
        attributes: ColumnAttributes::NULLABLE,
        default: None,
        comment: None,
        ordinal_position: 4,
        character_set_name: None,
        collation_name: None,
        generation_expression: None,
        generation_kind: None,
    });
    let _ = state.session.set_table_detail(table, 0);
    state
        .query
        .set_current_result(Arc::new(QueryResult::success(
            "SELECT id, name, email, settings FROM users LIMIT 100".to_string(),
            vec![
                "id".to_string(),
                "name".to_string(),
                "email".to_string(),
                "settings".to_string(),
            ],
            vec![vec![
                "1".to_string(),
                "Alice".to_string(),
                "alice@example.com".to_string(),
                r#"{"theme":"dark","count":5,"nested":{"enabled":true,"roles":["admin","writer"]}}"#
                    .to_string(),
            ]],
            1,
            QuerySource::Preview,
        )));
    state.query.pagination.reset_for_table("public", "users");
    state.focus_pane(FocusedPane::Result);
    state.result_interaction.activate_cell(0, 3);
    (state, now)
}
