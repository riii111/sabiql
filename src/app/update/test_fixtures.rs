use crate::cmd::effect::Effect;
use crate::domain::{ConnectionId, DatabaseType, QueryResult, QuerySource, QueryValue};
use crate::model::app_state::AppState;
use crate::model::browse::query_execution::PostDeleteRowSelection;
use crate::model::shared::confirm_dialog::ConfirmIntent;
use crate::model::shared::input_mode::InputMode;
use crate::policy::write::write_guardrails::{
    GuardrailDecision, TargetSummary, WriteOperation, WritePreview,
};
use crate::test_support::endpoint;
use crate::test_support::table::minimal as minimal_table;
use crate::update::action::{Action, ConnectionTarget, QueryContext};
use crate::update::action::{ScrollAmount, ScrollDirection, ScrollTarget, WriteOutcome};
use crate::update::connection::lifecycle;
use crate::update::reducer::{reduce, route};
use std::sync::Arc;
use std::time::Instant;

pub(super) trait TestActions {
    fn route_now(&mut self, action: Action) -> Vec<Effect>;
    fn reduce_now(&mut self, action: Action) -> Vec<Effect>;
}

impl TestActions for AppState {
    fn route_now(&mut self, action: Action) -> Vec<Effect> {
        route(self, action, Instant::now())
    }

    fn reduce_now(&mut self, action: Action) -> Vec<Effect> {
        reduce(self, action, Instant::now())
    }
}

pub(super) fn preview_row<const N: usize>(
    sql: &str,
    cells: [(&str, &str); N],
    elapsed_ms: u64,
) -> Arc<QueryResult> {
    let (columns, row) = cells
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .unzip();
    Arc::new(QueryResult::success(
        sql.to_owned(),
        columns,
        vec![row],
        elapsed_ms,
        QuerySource::Preview,
    ))
}

pub(super) fn typed_preview_row<const N: usize>(
    sql: &str,
    cells: [(&str, QueryValue); N],
    elapsed_ms: u64,
) -> Arc<QueryResult> {
    let (columns, row) = cells
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .unzip();
    Arc::new(QueryResult::success_with_values(
        sql.to_owned(),
        columns,
        vec![row],
        elapsed_ms,
        QuerySource::Preview,
    ))
}

pub(super) fn sql_modal_state() -> AppState {
    let mut state = AppState::new("test".to_string());
    state.modal.set_mode(InputMode::SqlModal);
    state
}

pub(super) fn sql_modal_with_query(sql: &str) -> AppState {
    let mut state = sql_modal_state();
    state.sql_modal.editor.set_content(sql.to_string());
    state
}

pub fn activate_postgres_connection(state: &mut AppState, label: &str) {
    state
        .session
        .activate_connection(&ConnectionId::new(), "postgres", &endpoint::postgres(label));
}

pub fn activate_sqlite_connection(state: &mut AppState, path: &str) {
    state
        .session
        .activate_connection(&ConnectionId::new(), "sqlite", &endpoint::sqlite(path));
}

pub fn activate_mysql_connection(state: &mut AppState, label: &str) {
    state
        .session
        .activate_connection(&ConnectionId::new(), "mysql", &endpoint::mysql(label, None));
}

pub fn activate_fixed_sqlite(state: &mut AppState) {
    state.session.activate_connection(
        &ConnectionId::from_string("sqlite-test"),
        "sqlite",
        &endpoint::sqlite("sqlite:///tmp/app.db"),
    );
}

pub fn activate_fixed_mysql(state: &mut AppState) {
    state.session.activate_connection(
        &ConnectionId::from_string("mysql-test"),
        "mysql",
        &endpoint::mysql("mysql://localhost/test", None),
    );
}

pub fn state_after_delete_success() -> AppState {
    let mut state = AppState::new("test_project".to_string());
    activate_postgres_connection(&mut state, "postgres://localhost/test");
    state.modal.set_mode(InputMode::ConfirmDialog);
    state.result_interaction.set_write_preview(WritePreview {
        operation: WriteOperation::Delete,
        sql: "DELETE FROM \"public\".\"users\" WHERE \"id\" = '2';".to_string(),
        target_summary: TargetSummary {
            table: "users".to_string(),
            key_values: vec![("id".to_string(), QueryValue::text("2"))],
        },
        diff: vec![],
        guardrail: GuardrailDecision {
            blocked: false,
            reason: None,
        },
    });
    state.query.set_delete_refresh_target(0, Some(499), 1);
    state.confirm_dialog.open(
        "",
        "",
        ConfirmIntent::ExecuteWrite {
            sql: "DELETE FROM \"public\".\"users\" WHERE \"id\" = '2';".to_string(),
            blocked: false,
        },
    );

    let now = Instant::now();
    let effects = reduce(&mut state, Action::ConfirmDialogConfirm, now);
    let run_id = match effects.as_slice() {
        [Effect::ExecuteWrite { run_id, .. }] => *run_id,
        other => panic!("expected ExecuteWrite, got {other:?}"),
    };
    let effects = reduce(
        &mut state,
        Action::WriteExecuted {
            run_id,
            outcome: Ok(WriteOutcome {
                affected_rows: 1,
                diagnostics: Vec::new(),
            }),
        },
        now,
    );

    assert!(matches!(
        effects.as_slice(),
        [Effect::ExecutePreview { .. }]
    ));
    assert_eq!(
        state.query.post_delete_row_selection(),
        PostDeleteRowSelection::Select(499)
    );
    state
}

pub fn complete_table_preview(state: &mut AppState, now: Instant) {
    let generation = state.session.selection_generation();
    state.query.pagination.reset_for_table("public", "users");
    let run_id = state.query.begin_running(now);
    reduce(
        state,
        Action::QueryCompleted {
            run_id,
            context: QueryContext::Preview {
                generation,
                target_page: 0,
            },
            outcome: Ok(preview_row("SELECT * FROM users", [("id", "1")], 1)),
        },
        now,
    );
}

pub fn assert_connection_save_fetch_effects(effects: &[Effect], database_type: DatabaseType) {
    match database_type {
        DatabaseType::SQLite => {
            assert_eq!(effects.len(), 2);
            assert!(matches!(effects[0], Effect::CancelTrackedTasks));
            assert!(matches!(effects[1], Effect::FetchMetadata { .. }));
        }
        DatabaseType::PostgreSQL => {
            assert_eq!(effects.len(), 2);
            assert!(matches!(effects[0], Effect::CancelTrackedTasks));
            assert!(matches!(effects[1], Effect::FetchEffectiveUser { .. }));
        }
        DatabaseType::MySQL => {
            assert!(effects.is_empty());
        }
    }
}

pub fn seed_table_detail_cache(state: &mut AppState, qualified_name: &str) {
    let (schema, name) = qualified_name
        .split_once('.')
        .expect("qualified name should contain a schema");
    state
        .table_detail_cache
        .insert(qualified_name.to_string(), minimal_table(schema, name));
}

pub fn scroll_action(
    target: ScrollTarget,
    direction: ScrollDirection,
    amount: ScrollAmount,
) -> Action {
    Action::Scroll {
        target,
        direction,
        amount,
    }
}

pub fn switch_connection(state: &mut AppState, target: ConnectionTarget) -> Vec<Effect> {
    lifecycle::switch_connection(state, target)
}
