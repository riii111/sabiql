pub mod column;
pub mod connection;
pub use crate::domain::test_support::{endpoint, table};

pub fn begin_sql_confirmation(
    state: &mut crate::model::app_state::AppState,
    notice: crate::model::sql_editor::modal::ConfirmationNotice,
    analyze: bool,
) {
    let confirmation = crate::model::sql_editor::modal::Confirmation {
        notice,
        query: state.sql_modal.editor().content().trim().to_string(),
        editor_revision: state.sql_modal.editor().content_revision(),
        database_generation: state.session.database_generation(),
        endpoint: state.session.endpoint().cloned(),
        read_only: state.session.is_read_only(),
    };
    state.sql_modal.begin_confirmation(confirmation, analyze);
}
