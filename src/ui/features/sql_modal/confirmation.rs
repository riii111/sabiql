use crate::app::policy::write::sql_risk::ConfirmationReason;

pub(super) fn explanation(reason: ConfirmationReason) -> &'static str {
    match reason {
        ConfirmationReason::UpdateAllRows => "No WHERE clause: all rows will be updated.",
        ConfirmationReason::DeleteAllRows => "No WHERE clause: all rows will be deleted.",
        ConfirmationReason::MissingWhere => "No WHERE clause: review the affected range.",
        ConfirmationReason::DropTable => "The specified tables and their data will be deleted.",
        ConfirmationReason::DropObject => "The specified object will be deleted.",
        ConfirmationReason::Truncate => "All rows will be deleted; the table definition remains.",
        ConfirmationReason::Replace => "Conflicting existing rows may be replaced.",
        ConfirmationReason::AlterTable => "The table definition or data may change.",
        ConfirmationReason::NonAtomic => "Some changes may remain if the script fails.",
        ConfirmationReason::Analyze => "EXPLAIN ANALYZE executes the statement.",
        ConfirmationReason::UnknownEffect => {
            "The effects are unknown; review the SQL before executing."
        }
        ConfirmationReason::Review => "Review the SQL before executing.",
    }
}
