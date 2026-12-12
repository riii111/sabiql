use crate::domain::{QueryResult, QueryValue, Table, TableKind};
use crate::policy::write::write_update::build_pk_pairs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StableRowIdentity {
    PrimaryKey(Vec<String>),
    Explicit(Vec<String>),
}

impl StableRowIdentity {
    pub fn identity_pairs_for_row(
        &self,
        result: &QueryResult,
        row_idx: usize,
    ) -> Option<Vec<(String, QueryValue)>> {
        match self {
            Self::PrimaryKey(columns) => {
                let row = result.values().get(row_idx)?;
                build_pk_pairs(&result.columns, row, columns)
            }
            Self::Explicit(columns) => {
                let values = result.explicit_row_identity()?.values_for_row(row_idx)?;
                (columns.len() == values.len()).then(|| {
                    columns
                        .iter()
                        .cloned()
                        .zip(values.iter().cloned())
                        .collect()
                })
            }
        }
    }

    pub fn is_primary_key_column(&self, column_name: &str) -> bool {
        match self {
            Self::PrimaryKey(columns) | Self::Explicit(columns) => {
                columns.iter().any(|pk| pk == column_name)
            }
        }
    }
}

/// Resolves the stable identity used to target a row in a write preview.
///
/// Callers must validate `preview_writeability` first. This function only
/// resolves primary-key identity; it does not enforce whether
/// the table itself is writable.
fn stable_row_identity_for_table(table: &Table) -> Option<StableRowIdentity> {
    if !table.has_primary_key() {
        return None;
    }
    table.primary_key.clone().map(StableRowIdentity::PrimaryKey)
}

pub fn stable_row_identity_for_preview(
    table: &Table,
    result: &QueryResult,
) -> Option<StableRowIdentity> {
    if let Some(explicit) = result.explicit_row_identity() {
        return valid_explicit_row_identity(table, result)
            .then(|| StableRowIdentity::Explicit(explicit.columns().to_vec()));
    }
    stable_row_identity_for_table(table)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewWriteability {
    Writable,
    ReadOnly(&'static str),
    MissingStableRowIdentity,
}

fn preview_writeability(table: &Table) -> PreviewWriteability {
    if table.kind_info.kind == TableKind::View {
        return PreviewWriteability::ReadOnly("view");
    }
    if table.kind_info.kind == TableKind::Virtual {
        return PreviewWriteability::ReadOnly("virtual table");
    }
    if !table.has_primary_key() {
        return PreviewWriteability::MissingStableRowIdentity;
    }
    PreviewWriteability::Writable
}

pub fn preview_writeability_for_result(table: &Table, result: &QueryResult) -> PreviewWriteability {
    let writeability = preview_writeability(table);
    if writeability == PreviewWriteability::Writable
        && result.explicit_row_identity().is_some()
        && !valid_explicit_row_identity(table, result)
    {
        return PreviewWriteability::ReadOnly("invalid row identity");
    }
    writeability
}

fn valid_explicit_row_identity(table: &Table, result: &QueryResult) -> bool {
    let Some(primary_key) = table.primary_key.as_ref() else {
        return false;
    };
    let Some(identity) = result.explicit_row_identity() else {
        return false;
    };
    identity.columns() == primary_key
        && identity.values().len() == result.data_row_count()
        && identity
            .values()
            .iter()
            .all(|values| values.len() == primary_key.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOperation {
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSummary {
    pub schema: String,
    pub table: String,
    pub key_values: Vec<(String, QueryValue)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardrailDecision {
    pub blocked: bool,
    pub reason: Option<String>,
}

use crate::policy::json::json_diff::JsonDiffLine;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDiff {
    pub column: String,
    pub before: String,
    pub after: String,
    pub json_diff: Option<Vec<JsonDiffLine>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePreview {
    pub operation: WriteOperation,
    pub sql: String,
    pub target_summary: TargetSummary,
    pub diff: Vec<ColumnDiff>,
    pub guardrail: GuardrailDecision,
}

pub fn evaluate_guardrails(has_where: bool, has_stable_row_identity: bool) -> GuardrailDecision {
    if !has_where {
        return GuardrailDecision {
            blocked: true,
            reason: Some("WHERE clause is missing".to_string()),
        };
    }

    if !has_stable_row_identity {
        return GuardrailDecision {
            blocked: true,
            reason: Some("Stable row identity is missing".to_string()),
        };
    }

    GuardrailDecision {
        blocked: false,
        reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{QueryResult, QuerySource, TableKindInfo};
    use crate::test_support;

    mod guardrail_evaluation {
        use super::*;

        #[test]
        fn missing_where_returns_blocked() {
            let decision = evaluate_guardrails(false, true);

            assert!(decision.blocked);
        }

        #[test]
        fn missing_stable_identity_returns_blocked() {
            let decision = evaluate_guardrails(true, false);

            assert!(decision.blocked);
        }

        #[test]
        fn stable_where_and_identity_returns_unblocked() {
            let decision = evaluate_guardrails(true, true);

            assert!(!decision.blocked);
        }
    }

    mod row_identity {
        use super::*;
        use rstest::rstest;

        fn primary_key_table() -> Table {
            let mut table = test_support::table::minimal("public", "users");
            table.primary_key = Some(vec!["id".to_string()]);
            table
        }

        #[test]
        fn primary_key_uses_primary_key_identity() {
            let table = primary_key_table();

            assert_eq!(preview_writeability(&table), PreviewWriteability::Writable);
            assert_eq!(
                stable_row_identity_for_table(&table),
                Some(StableRowIdentity::PrimaryKey(vec!["id".to_string()]))
            );
        }

        #[test]
        fn selected_row_uses_its_hidden_key_when_display_values_match() {
            let table = primary_key_table();
            let result = QueryResult::success_with_values(
                "SELECT name".to_string(),
                vec!["name".to_string()],
                vec![vec![QueryValue::text("alice")]; 2],
                0,
                QuerySource::Preview,
            )
            .with_explicit_row_identity(
                vec!["id".to_string()],
                vec![vec![QueryValue::text("17")], vec![QueryValue::text("42")]],
            );

            let identity = stable_row_identity_for_preview(&table, &result).unwrap();

            assert_eq!(
                identity.identity_pairs_for_row(&result, 1),
                Some(vec![("id".to_string(), QueryValue::text("42"))])
            );
        }

        #[test]
        fn malformed_explicit_identity_makes_preview_read_only() {
            let table = primary_key_table();
            let result = QueryResult::success_with_values(
                "SELECT name".to_string(),
                vec!["name".to_string()],
                vec![vec![QueryValue::text("alice")]],
                0,
                QuerySource::Preview,
            )
            .with_explicit_row_identity(
                vec!["wrong_id".to_string()],
                vec![vec![QueryValue::text("42")]],
            );

            assert_eq!(
                preview_writeability_for_result(&table, &result),
                PreviewWriteability::ReadOnly("invalid row identity")
            );
            assert!(stable_row_identity_for_preview(&table, &result).is_none());
        }

        #[test]
        fn row_count_mismatch_in_explicit_identity_makes_preview_read_only() {
            let table = primary_key_table();
            let result = QueryResult::success_with_values(
                "SELECT name".to_string(),
                vec!["name".to_string()],
                vec![vec![QueryValue::text("alice")]],
                0,
                QuerySource::Preview,
            )
            .with_explicit_row_identity(vec!["id".to_string()], Vec::new());

            assert_eq!(
                preview_writeability_for_result(&table, &result),
                PreviewWriteability::ReadOnly("invalid row identity")
            );
        }

        #[test]
        fn value_count_mismatch_in_explicit_identity_makes_preview_read_only() {
            let mut table = primary_key_table();
            table.primary_key = Some(vec!["first_id".to_string(), "second_id".to_string()]);
            let result = QueryResult::success_with_values(
                "SELECT name".to_string(),
                vec!["name".to_string()],
                vec![vec![QueryValue::text("alice")]],
                0,
                QuerySource::Preview,
            )
            .with_explicit_row_identity(
                vec!["first_id".to_string(), "second_id".to_string()],
                vec![vec![QueryValue::text("42")]],
            );

            assert_eq!(
                preview_writeability_for_result(&table, &result),
                PreviewWriteability::ReadOnly("invalid row identity")
            );
        }

        #[test]
        fn table_without_primary_key_has_no_stable_identity() {
            let table = test_support::table::minimal("public", "users");

            assert_eq!(
                preview_writeability(&table),
                PreviewWriteability::MissingStableRowIdentity
            );
            assert_eq!(stable_row_identity_for_table(&table), None);
        }

        #[rstest]
        #[case(TableKind::View, "view")]
        #[case(TableKind::Virtual, "virtual table")]
        fn readonly_table_kinds_are_not_writable(
            #[case] kind: TableKind,
            #[case] reason: &'static str,
        ) {
            let mut table = primary_key_table();
            table.kind_info = TableKindInfo {
                kind,
                ..TableKindInfo::default()
            };

            assert_eq!(
                preview_writeability(&table),
                PreviewWriteability::ReadOnly(reason)
            );
            assert_eq!(
                stable_row_identity_for_table(&table),
                Some(StableRowIdentity::PrimaryKey(vec!["id".to_string()]))
            );
        }

        #[test]
        fn sqlite_without_rowid_table_with_primary_key_is_writable() {
            let mut table = primary_key_table();
            table.kind_info.without_rowid = true;

            assert_eq!(preview_writeability(&table), PreviewWriteability::Writable);
            assert_eq!(
                stable_row_identity_for_table(&table),
                Some(StableRowIdentity::PrimaryKey(vec!["id".to_string()]))
            );
        }
    }
}
