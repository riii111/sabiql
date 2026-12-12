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
        ConfirmationReason::AnalyzeConditional => {
            "If ANALYZE is enabled, the statement executes and may change data."
        }
        ConfirmationReason::CteUpdate => "A CTE may update rows; review the SQL.",
        ConfirmationReason::CteDelete => "A CTE may delete rows; review the SQL.",
        ConfirmationReason::CteWrite => "A CTE may change data; review the SQL.",
        ConfirmationReason::CteWriteAndDelete => {
            "The statement may change data and delete rows; review the SQL."
        }
        ConfirmationReason::UnknownEffect => {
            "The effects are unknown; review the SQL before executing."
        }
        ConfirmationReason::Review => "Review the SQL before executing.",
    }
}

pub(super) fn messages(reason: ConfirmationReason, executes_analyze: bool) -> Vec<&'static str> {
    let mut messages = Vec::new();
    if executes_analyze {
        messages.push(explanation(ConfirmationReason::Analyze));
    }
    if !executes_analyze || reason != ConfirmationReason::Analyze {
        messages.push(explanation(reason));
    }
    messages
}
