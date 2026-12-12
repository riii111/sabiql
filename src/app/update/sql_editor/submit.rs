use std::time::Instant;

use crate::cmd::effect::Effect;
use crate::domain::DatabaseType;
use crate::model::app_state::AppState;
use crate::model::sql_editor::modal::{ConfirmationNotice, SqlModalStatus};
use crate::policy::write::sql_risk::{
    ConfirmationType, MultiStatementDecision, SqlRiskDecision, StatementNotice,
    evaluate_multi_statement_for_database_with_context,
    evaluate_mysql_multi_statement_with_lower_case_table_names,
};
use crate::update::helpers::reject_pending_mysql_connection_probe;

use super::confirmation::confirmation;
use super::helpers::start_adhoc_if_connected;

fn into_submit_result<Statement>(
    decision: MultiStatementDecision<Statement>,
) -> Result<(SqlRiskDecision, Vec<StatementNotice>), String> {
    match decision {
        MultiStatementDecision::Block { reason } => Err(reason),
        MultiStatementDecision::Allow { risk, notices, .. } => Ok((risk, notices)),
    }
}

pub(in crate::update) fn sql_modal_submit(state: &mut AppState, now: Instant) -> Vec<Effect> {
    if matches!(
        state.sql_modal.status(),
        SqlModalStatus::Confirming(_)
            | SqlModalStatus::ConfirmingAnalyze(_)
            | SqlModalStatus::Running
    ) {
        return vec![];
    }
    if reject_pending_mysql_connection_probe(state) {
        return vec![];
    }
    let query = state.sql_modal.editor.content().trim().to_string();
    if query.is_empty() {
        return vec![];
    }
    state.sql_modal.dismiss_completion();

    let database_type = state.session.active_database_type_or_default();

    let decision = if database_type == DatabaseType::MySQL {
        into_submit_result(evaluate_mysql_multi_statement_with_lower_case_table_names(
            &query,
            state.session.active_database(),
            state.session.mysql_lower_case_table_names(),
        ))
    } else {
        into_submit_result(evaluate_multi_statement_for_database_with_context(
            database_type,
            state.session.active_database(),
            &query,
        ))
    };

    match decision {
        Err(reason) => {
            state.sql_modal.finish_adhoc_error(reason);
            vec![]
        }
        Ok((risk, notices)) => handle_allowed_query(state, query, now, risk, notices),
    }
}

fn handle_allowed_query(
    state: &mut AppState,
    query: String,
    now: Instant,
    risk: SqlRiskDecision,
    notices: Vec<StatementNotice>,
) -> Vec<Effect> {
    if state.session.is_read_only() && !risk.read_only_allowed {
        state
            .sql_modal
            .finish_adhoc_error("Read-only mode: write operations are disabled".to_string());
        return vec![];
    }

    let notice = ConfirmationNotice {
        reason: risk.confirmation_reason,
        executes_analyze: risk.executes_analyze,
    };
    match risk.confirmation {
        ConfirmationType::Immediate => start_adhoc_if_connected(state, query, now),
        ConfirmationType::Acknowledge { .. } | ConfirmationType::TableNameInput { .. } => {
            let mut confirmation = confirmation(state, notice);
            confirmation.statement_notices = notices;
            state.explain.reset_confirmation_viewport();
            state.sql_modal.begin_confirmation(confirmation, false);
            vec![]
        }
    }
}
