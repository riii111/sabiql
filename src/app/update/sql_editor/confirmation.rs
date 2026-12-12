use std::sync::Arc;
use std::time::Instant;

use crate::cmd::effect::Effect;
use crate::model::app_state::AppState;
use crate::model::shared::key_sequence::KeySequenceState;
use crate::model::sql_editor::modal::{Confirmation, ConfirmationNotice, SqlModalStatus};
use crate::update::helpers::reject_pending_mysql_connection_probe;

use super::helpers::start_adhoc_if_connected;

pub(in crate::update) fn confirmation(
    state: &AppState,
    notice: ConfirmationNotice,
) -> Confirmation {
    Confirmation {
        notice,
        statement_notices: Vec::new(),
        query: state.sql_modal.editor.content().trim().to_string(),
        editor_revision: state.sql_modal.editor.content_revision(),
        database_generation: state.session.database_generation(),
        endpoint: state.session.endpoint().cloned(),
        read_only: state.session.is_read_only(),
    }
}

pub(in crate::update) fn is_current(state: &AppState, confirmation: &Confirmation) -> bool {
    confirmation.editor_revision == state.sql_modal.editor.content_revision()
        && confirmation.database_generation == state.session.database_generation()
        && confirmation.read_only == state.session.is_read_only()
        && match (&confirmation.endpoint, state.session.endpoint()) {
            (Some(expected), Some(current)) => Arc::ptr_eq(expected, current),
            (None, None) => true,
            _ => false,
        }
}

pub(in crate::update) fn sql_modal_cancel_confirm(state: &mut AppState) -> Vec<Effect> {
    if matches!(state.sql_modal.status(), SqlModalStatus::Confirming(_)) {
        state.sql_modal.cancel_confirmation();
        state.ui.key_sequence = KeySequenceState::Idle;
    }
    vec![]
}

pub(in crate::update) fn sql_modal_confirm_execute(
    state: &mut AppState,
    now: Instant,
) -> Vec<Effect> {
    if reject_pending_mysql_connection_probe(state) {
        state.sql_modal.cancel_confirmation();
        return vec![];
    }
    let SqlModalStatus::Confirming(confirmation) = state.sql_modal.status() else {
        return vec![];
    };
    if !is_current(state, confirmation) {
        state.sql_modal.cancel_confirmation();
        return vec![];
    }
    let query = confirmation.query.clone();
    start_adhoc_if_connected(state, query, now)
}
