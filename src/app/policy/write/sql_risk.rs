use super::write_guardrails::{self, RiskLevel};
use crate::domain::{
    DatabaseType,
    mysql_sql::{
        MySqlStatement, MySqlStatementKind,
        classify_mysql_multi_statement_with_lower_case_table_names, classify_mysql_statement,
        has_mysql_read_only_side_effect, split_mysql_statements,
        statement_contains_unsupported_mysql_control,
    },
    sql_lex::{
        advance_single_quote, is_comment_only, skip_block_comment, skip_double_quoted_identifier,
        skip_line_comment, skip_sqlite_quoted_identifier,
    },
    sqlite_sql::{
        SqliteStatementClassification, SqliteTransactionPolicy, parse_sqlite_pragma,
        sqlite_statement_classification, sqlite_transaction_policy_for_classifications,
    },
};
use crate::policy::sql::statement_classifier::{
    StatementKind, classify, collect_top_level_tokens, drop_subtype,
    executed_data_modifying_cte_kind, extract_target_name, first_keyword,
    skip_dollar_quoted_string, statement_after_leading_ctes, unquote_simple,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfirmationReason {
    UpdateAllRows,
    DeleteAllRows,
    MissingWhere,
    DropTable,
    DropObject,
    Truncate,
    Replace,
    AlterTable,
    NonAtomic,
    Analyze,
    CteUpdate,
    CteDelete,
    CteWrite,
    UnknownEffect,
    #[default]
    Review,
}

fn confirmation_reason(sql: &str, kind: &StatementKind) -> ConfirmationReason {
    if first_keyword(sql).as_deref() == Some("WITH")
        && let Some(kind) = executed_data_modifying_cte_kind(sql)
    {
        return match kind {
            StatementKind::Update { .. } => ConfirmationReason::CteUpdate,
            StatementKind::Delete { .. } => ConfirmationReason::CteDelete,
            _ => ConfirmationReason::CteWrite,
        };
    }
    let statement = statement_after_leading_ctes(sql);
    let tokens = top_level_token_lowers(statement);
    let range_may_be_limited = |extra: &[&str]| {
        tokens.iter().any(|token| {
            matches!(token.as_str(), "limit" | "join" | "partition")
                || extra.contains(&token.as_str())
        })
    };
    match (tokens.first().map(String::as_str), kind) {
        (Some("update"), StatementKind::Update { has_where: false }) => {
            if range_may_be_limited(&["from"]) {
                ConfirmationReason::MissingWhere
            } else {
                ConfirmationReason::UpdateAllRows
            }
        }
        (Some("delete"), StatementKind::Delete { has_where: false }) => {
            if tokens.get(1).is_none_or(|token| token != "from") || range_may_be_limited(&["using"])
            {
                ConfirmationReason::MissingWhere
            } else {
                ConfirmationReason::DeleteAllRows
            }
        }
        (Some("drop"), _) => match drop_subtype(statement).as_deref() {
            Some("table") => ConfirmationReason::DropTable,
            Some("temporary") if tokens.get(2).is_some_and(|token| token == "table") => {
                ConfirmationReason::DropTable
            }
            Some(_) => ConfirmationReason::DropObject,
            None => ConfirmationReason::UnknownEffect,
        },
        (Some("truncate"), _) => ConfirmationReason::Truncate,
        (Some("replace"), _) => ConfirmationReason::Replace,
        (Some("insert"), _)
            if tokens.get(1).is_some_and(|t| t == "or")
                && tokens.get(2).is_some_and(|t| t == "replace") =>
        {
            ConfirmationReason::Replace
        }
        (Some("alter"), _) if tokens.get(1).is_some_and(|t| t == "table") => {
            ConfirmationReason::AlterTable
        }
        _ => ConfirmationReason::UnknownEffect,
    }
}

fn explain_analyze_target(sql: &str) -> Option<(&str, bool)> {
    let clean_sql = without_postgres_comments(sql);
    let chars: Vec<(usize, char)> = clean_sql.char_indices().collect();
    let positioned = collect_top_level_tokens(&clean_sql, &chars);
    if !positioned
        .first()
        .is_some_and(|(_, token)| token.eq_ignore_ascii_case("explain"))
    {
        return None;
    }
    let (start, _) = positioned.iter().skip(1).find(|(_, token)| {
        matches!(
            token.to_ascii_lowercase().as_str(),
            "select" | "insert" | "update" | "delete" | "merge" | "with" | "execute"
        )
    })?;
    let options_sql = clean_sql[..*start].replace(['(', ')'], " ");
    let option_chars: Vec<_> = options_sql.char_indices().collect();
    let positioned_options = collect_top_level_tokens(&options_sql, &option_chars);
    let options: Vec<_> = positioned_options
        .iter()
        .map(|(_, token)| token.to_ascii_lowercase())
        .collect();
    let analyzes = options
        .iter()
        .position(|token| token == "analyze")
        .is_some_and(|i| {
            let value_start = positioned_options[i].0 + positioned_options[i].1.len();
            let value = options_sql[value_start..]
                .split(',')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_start_matches('=')
                .trim_start();
            let value = value
                .strip_prefix("E'")
                .or_else(|| value.strip_prefix("e'"))
                .map_or(value, |_| &value[1..]);
            if let Some(quoted) = value.strip_prefix('\'') {
                return quoted.split('\'').next().is_some_and(postgres_boolean_true);
            }
            if value.starts_with('$')
                && let Some(tag_end) = value[1..].find('$')
            {
                let tag = &value[..tag_end + 2];
                return value[tag.len()..]
                    .split(tag)
                    .next()
                    .is_some_and(postgres_boolean_true);
            }
            !value.contains(['\'', '"', '$'])
                && !options.get(i + 1).is_some_and(|token| {
                    matches!(
                        token.as_str(),
                        "f" | "fa" | "fal" | "fals" | "false" | "of" | "off" | "0" | "n" | "no"
                    )
                })
        });
    Some((&sql[*start..], analyzes))
}

fn postgres_boolean_true(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "t" | "tr" | "tru" | "true" | "on" | "1" | "y" | "ye" | "yes"
    )
}

fn without_postgres_comments(sql: &str) -> String {
    let chars: Vec<_> = sql.char_indices().collect();
    let mut bytes = sql.as_bytes().to_vec();
    let mut i = 0;
    let mut in_string = false;
    while i < chars.len() {
        let (byte, ch) = chars[i];
        if !in_string {
            if let Some(next) = skip_dollar_quoted_string(sql, &chars, i, byte, ch)
                .or_else(|| skip_double_quoted_identifier(&chars, i, ch))
            {
                i = next;
                continue;
            }
            if let Some(next) = skip_line_comment(&chars, i, ch) {
                let end = chars.get(next).map_or(sql.len(), |(pos, _)| *pos);
                bytes[byte..end].fill(b' ');
                i = next;
                continue;
            }
            if ch == '/' && chars.get(i + 1).is_some_and(|(_, next)| *next == '*') {
                let mut depth = 1usize;
                let mut next = i + 2;
                while next + 1 < chars.len() && depth > 0 {
                    let pair = (chars[next].1, chars[next + 1].1);
                    if pair == ('/', '*') {
                        depth += 1;
                        next += 2;
                    } else if pair == ('*', '/') {
                        depth -= 1;
                        next += 2;
                    } else {
                        next += 1;
                    }
                }
                let end = chars.get(next).map_or(sql.len(), |(pos, _)| *pos);
                bytes[byte..end].fill(b' ');
                i = next;
                continue;
            }
        }
        if let Some(next) = advance_single_quote(&chars, i, ch, &mut in_string) {
            i = next;
        } else {
            i += 1;
        }
    }
    String::from_utf8(bytes).expect("replacing comments with ASCII preserves UTF-8")
}

// Why the statement cannot be confirmed via typed target name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcknowledgeReason {
    // The classifier cannot assess the statement (Unsupported / unparseable
    // input), so the worst case cannot be ruled out.
    UnknownRisk,
    // Risk is known to be high, but no target name could be extracted for
    // typed-name confirmation.
    TargetNameUnavailable,
    // SQLite cannot run this multi-statement script inside the automatic
    // transaction because one statement changes connection-level settings.
    NonAtomicTransaction,
    // MySQL EXPLAIN ANALYZE executes an otherwise read-only target statement.
    AnalyzeExecution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationType {
    Immediate,
    // Fallback for statements that cannot offer typed-name confirmation.
    Acknowledge {
        reason: AcknowledgeReason,
        label: String,
    },
    TableNameInput {
        target: String,
        label: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlRiskDecision {
    pub risk_level: RiskLevel,
    pub confirmation_reason: ConfirmationReason,
    pub executes_analyze: bool,
    pub confirmation: ConfirmationType,
    pub read_only_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultiStatementDecision<Statement = String> {
    Allow {
        statements: Vec<Statement>,
        risk: SqlRiskDecision,
    },
    Block {
        reason: String,
    },
}

fn mysql_table_name_input(statement: &MySqlStatement) -> SqlRiskDecision {
    match statement.target() {
        Some(target) => SqlRiskDecision {
            executes_analyze: false,
            confirmation_reason: ConfirmationReason::Review,
            risk_level: RiskLevel::High,
            confirmation: ConfirmationType::TableNameInput {
                target: target.to_string(),
                label: mysql_statement_label(statement.kind()),
            },
            read_only_allowed: false,
        },
        None => high_acknowledge_label(mysql_statement_label(statement.kind())),
    }
}

fn mysql_statement_risk(statement: &MySqlStatement) -> SqlRiskDecision {
    let mut decision = mysql_statement_risk_inner(statement);
    if matches!(decision.confirmation, ConfirmationType::Immediate) {
        return decision;
    }
    decision.confirmation_reason = match statement.kind() {
        MySqlStatementKind::Update { has_where: false } => {
            if statement.may_limit_rows() {
                ConfirmationReason::MissingWhere
            } else {
                ConfirmationReason::UpdateAllRows
            }
        }
        MySqlStatementKind::Delete { has_where: false } => {
            if statement.may_limit_rows() {
                ConfirmationReason::MissingWhere
            } else {
                ConfirmationReason::DeleteAllRows
            }
        }
        MySqlStatementKind::DropTable { .. } => ConfirmationReason::DropTable,
        MySqlStatementKind::DropView | MySqlStatementKind::DropIndex => {
            ConfirmationReason::DropObject
        }
        MySqlStatementKind::TruncateTable => ConfirmationReason::Truncate,
        MySqlStatementKind::Replace => ConfirmationReason::Replace,
        MySqlStatementKind::AlterTable => ConfirmationReason::AlterTable,
        _ => ConfirmationReason::UnknownEffect,
    };
    decision
}

fn mysql_statement_risk_inner(statement: &MySqlStatement) -> SqlRiskDecision {
    match statement.kind() {
        MySqlStatementKind::Select
        | MySqlStatementKind::Table
        | MySqlStatementKind::Show
        | MySqlStatementKind::Describe => {
            low_immediate(!has_mysql_read_only_side_effect(statement.sql()).unwrap_or(true))
        }
        MySqlStatementKind::Begin
        | MySqlStatementKind::StartTransaction
        | MySqlStatementKind::Commit
        | MySqlStatementKind::Rollback
        | MySqlStatementKind::Savepoint
        | MySqlStatementKind::RollbackToSavepoint
        | MySqlStatementKind::ReleaseSavepoint
        | MySqlStatementKind::Insert
        | MySqlStatementKind::CreateTable { .. }
        | MySqlStatementKind::CreateView
        | MySqlStatementKind::CreateIndex => low_immediate(false),
        MySqlStatementKind::Update { has_where: true }
        | MySqlStatementKind::Delete { has_where: true }
        | MySqlStatementKind::RenameTable
        | MySqlStatementKind::AlterView => SqlRiskDecision {
            executes_analyze: false,
            confirmation_reason: ConfirmationReason::Review,
            risk_level: RiskLevel::Medium,
            confirmation: ConfirmationType::Immediate,
            read_only_allowed: false,
        },
        MySqlStatementKind::AlterTable
        | MySqlStatementKind::Replace
        | MySqlStatementKind::Update { has_where: false }
        | MySqlStatementKind::Delete { has_where: false }
        | MySqlStatementKind::DropTable { .. }
        | MySqlStatementKind::DropView
        | MySqlStatementKind::DropIndex
        | MySqlStatementKind::TruncateTable => mysql_table_name_input(statement),
    }
}

fn mysql_statement_label(kind: &MySqlStatementKind) -> &'static str {
    match kind {
        MySqlStatementKind::Select => "SELECT",
        MySqlStatementKind::Table => "TABLE",
        MySqlStatementKind::Show => "SHOW",
        MySqlStatementKind::Describe => "DESCRIBE",
        MySqlStatementKind::Insert => "INSERT",
        MySqlStatementKind::Replace => "REPLACE",
        MySqlStatementKind::Update { has_where: true } => "UPDATE",
        MySqlStatementKind::Update { has_where: false } => "UPDATE (no WHERE)",
        MySqlStatementKind::Delete { has_where: true } => "DELETE",
        MySqlStatementKind::Delete { has_where: false } => "DELETE (no WHERE)",
        MySqlStatementKind::CreateTable { temporary: true } => "CREATE TEMPORARY TABLE",
        MySqlStatementKind::CreateTable { temporary: false } => "CREATE TABLE",
        MySqlStatementKind::AlterTable => "ALTER TABLE",
        MySqlStatementKind::RenameTable => "RENAME TABLE",
        MySqlStatementKind::DropTable { temporary: true } => "DROP TEMPORARY TABLE",
        MySqlStatementKind::DropTable { temporary: false } => "DROP TABLE",
        MySqlStatementKind::TruncateTable => "TRUNCATE TABLE",
        MySqlStatementKind::CreateView => "CREATE VIEW",
        MySqlStatementKind::AlterView => "ALTER VIEW",
        MySqlStatementKind::DropView => "DROP VIEW",
        MySqlStatementKind::CreateIndex => "CREATE INDEX",
        MySqlStatementKind::DropIndex => "DROP INDEX",
        MySqlStatementKind::Begin => "BEGIN",
        MySqlStatementKind::StartTransaction => "START TRANSACTION",
        MySqlStatementKind::Commit => "COMMIT",
        MySqlStatementKind::Rollback => "ROLLBACK",
        MySqlStatementKind::Savepoint => "SAVEPOINT",
        MySqlStatementKind::RollbackToSavepoint => "ROLLBACK TO SAVEPOINT",
        MySqlStatementKind::ReleaseSavepoint => "RELEASE SAVEPOINT",
    }
}

pub fn evaluate_mysql_multi_statement_with_lower_case_table_names(
    sql: &str,
    selected_database: Option<&str>,
    lower_case_table_names: u8,
) -> MultiStatementDecision<MySqlStatement> {
    let statements = match classify_mysql_multi_statement_with_lower_case_table_names(
        sql,
        selected_database,
        lower_case_table_names,
    ) {
        Ok(statements) => statements,
        Err(reason) => return MultiStatementDecision::Block { reason },
    };
    let decisions = statements
        .iter()
        .map(mysql_statement_risk)
        .collect::<Vec<_>>();

    let max_risk = decisions
        .iter()
        .map(|decision| decision.risk_level)
        .max()
        .unwrap_or(RiskLevel::Low);
    let table_confirmations: Vec<ConfirmationType> = decisions
        .iter()
        .filter_map(|decision| match &decision.confirmation {
            ConfirmationType::TableNameInput { .. } => Some(decision.confirmation.clone()),
            _ => None,
        })
        .collect();
    if table_confirmations.len() > 1 {
        return MultiStatementDecision::Block {
            reason: "MySQL statements require separate destructive confirmations".to_string(),
        };
    }
    let confirmation = if let Some(confirmation) = table_confirmations.into_iter().next() {
        confirmation
    } else {
        ConfirmationType::Immediate
    };
    let read_only_allowed = decisions.iter().all(|decision| decision.read_only_allowed);
    MultiStatementDecision::Allow {
        statements,
        risk: SqlRiskDecision {
            executes_analyze: decisions.iter().any(|decision| decision.executes_analyze),
            confirmation_reason: if decisions.len() == 1 {
                decisions[0].confirmation_reason
            } else {
                ConfirmationReason::Review
            },
            risk_level: max_risk,
            confirmation,
            read_only_allowed,
        },
    }
}

fn contains_cli_meta_command(database_type: DatabaseType, sql: &str) -> bool {
    let chars: Vec<(usize, char)> = sql.char_indices().collect();
    let skips_sqlite_quoted_identifiers = match database_type {
        DatabaseType::SQLite => true,
        DatabaseType::PostgreSQL | DatabaseType::MySQL => false,
    };
    let mut i = 0;
    let mut in_string = false;
    let mut line_leading = true;

    while i < chars.len() {
        let (byte_pos, ch) = chars[i];

        if in_string {
            if let Some(next_i) = advance_single_quote(&chars, i, ch, &mut in_string) {
                i = next_i;
                continue;
            }
            if ch == '\n' {
                line_leading = true;
            }
            i += 1;
            continue;
        }

        if ch == '\n' {
            line_leading = true;
            i += 1;
            continue;
        }
        if line_leading && ch.is_whitespace() {
            i += 1;
            continue;
        }
        if let Some(next_i) = skip_line_comment(&chars, i, ch) {
            i = next_i;
            continue;
        }
        if let Some(next_i) = skip_block_comment(&chars, i, ch) {
            i = next_i;
            continue;
        }
        if let Some(next_i) = advance_single_quote(&chars, i, ch, &mut in_string) {
            line_leading = false;
            i = next_i;
            continue;
        }
        if let Some(next_i) = skip_double_quoted_identifier(&chars, i, ch) {
            line_leading = false;
            i = next_i;
            continue;
        }
        if skips_sqlite_quoted_identifiers
            && let Some(next_i) = skip_sqlite_quoted_identifier(&chars, i, ch)
        {
            line_leading = false;
            i = next_i;
            continue;
        }
        if let Some(next_i) = skip_dollar_quoted_string(sql, &chars, i, byte_pos, ch) {
            line_leading = false;
            i = next_i;
            continue;
        }

        if line_leading && matches!(ch, '.' | '\\') {
            return true;
        }

        line_leading = false;
        i += 1;
    }

    false
}

fn low_immediate(read_only_allowed: bool) -> SqlRiskDecision {
    SqlRiskDecision {
        executes_analyze: false,
        confirmation_reason: ConfirmationReason::Review,
        risk_level: RiskLevel::Low,
        confirmation: ConfirmationType::Immediate,
        read_only_allowed,
    }
}

// Fallback gate for statements whose risk is high but whose target name could
// not be extracted (e.g. `DROP TABLE a, b`); Immediate here would skip
// confirmation entirely.
fn high_acknowledge(kind: &StatementKind) -> SqlRiskDecision {
    SqlRiskDecision {
        executes_analyze: false,
        confirmation_reason: ConfirmationReason::Review,
        risk_level: RiskLevel::High,
        confirmation: ConfirmationType::Acknowledge {
            reason: AcknowledgeReason::TargetNameUnavailable,
            label: write_guardrails::evaluate_sql_risk(kind).label.to_string(),
        },
        read_only_allowed: false,
    }
}

pub fn evaluate_sql_risk_for_database(
    database_type: DatabaseType,
    kind: &StatementKind,
    sql: &str,
) -> SqlRiskDecision {
    let mut decision = evaluate_sql_risk_for_database_inner(database_type, kind, sql);
    if matches!(decision.confirmation, ConfirmationType::Immediate) {
        return decision;
    }
    let explain = if first_keyword(sql).as_deref() == Some("EXPLAIN") {
        explain_analyze_target(sql)
    } else {
        None
    };
    match explain {
        Some((target, true)) => {
            decision.confirmation_reason = confirmation_reason(target, kind);
            decision.executes_analyze = true;
        }
        Some((_, false)) => {}
        None => decision.confirmation_reason = confirmation_reason(sql, kind),
    }
    decision
}

fn evaluate_sql_risk_for_database_inner(
    database_type: DatabaseType,
    kind: &StatementKind,
    sql: &str,
) -> SqlRiskDecision {
    if database_type == DatabaseType::SQLite
        && let Some(decision) = evaluate_sqlite_specific_risk(sql)
    {
        return decision;
    }

    match kind {
        StatementKind::Select | StatementKind::Transaction => low_immediate(true),
        StatementKind::Insert | StatementKind::Create => low_immediate(false),
        StatementKind::Unsupported | StatementKind::Other => {
            // Empty / comment-only input has nothing to execute; gating it
            // would show a confirm dialog for a no-op.
            if sql.trim().is_empty() || is_comment_only(sql) {
                return low_immediate(true);
            }
            SqlRiskDecision {
                executes_analyze: false,
                confirmation_reason: ConfirmationReason::Review,
                risk_level: RiskLevel::Low,
                confirmation: ConfirmationType::Acknowledge {
                    reason: AcknowledgeReason::UnknownRisk,
                    label: first_keyword(statement_after_leading_ctes(sql))
                        .unwrap_or_else(|| "SQL".to_string()),
                },
                read_only_allowed: false,
            }
        }
        StatementKind::Update { has_where: true }
        | StatementKind::Delete { has_where: true }
        | StatementKind::Alter => SqlRiskDecision {
            executes_analyze: false,
            confirmation_reason: ConfirmationReason::Review,
            risk_level: RiskLevel::Medium,
            confirmation: ConfirmationType::Immediate,
            read_only_allowed: false,
        },
        StatementKind::Drop => {
            if matches!(drop_subtype(sql).as_deref(), Some("table" | "database")) {
                match extract_target_name(sql, kind) {
                    Some(name) => SqlRiskDecision {
                        executes_analyze: false,
                        confirmation_reason: ConfirmationReason::Review,
                        risk_level: RiskLevel::High,
                        confirmation: ConfirmationType::TableNameInput {
                            target: name,
                            label: write_guardrails::evaluate_sql_risk(kind).label,
                        },
                        read_only_allowed: false,
                    },
                    None => high_acknowledge(kind),
                }
            } else {
                low_immediate(false)
            }
        }
        StatementKind::Update { has_where: false }
        | StatementKind::Delete { has_where: false }
        | StatementKind::Truncate => match extract_target_name(sql, kind) {
            Some(name) => SqlRiskDecision {
                executes_analyze: false,
                confirmation_reason: ConfirmationReason::Review,
                risk_level: RiskLevel::High,
                confirmation: ConfirmationType::TableNameInput {
                    target: name,
                    label: write_guardrails::evaluate_sql_risk(kind).label,
                },
                read_only_allowed: false,
            },
            None => high_acknowledge(kind),
        },
    }
}

pub fn evaluate_mysql_explain_analyze_target(sql: &str) -> Option<SqlRiskDecision> {
    if statement_contains_unsupported_mysql_control(sql) {
        return None;
    }
    let statements = split_mysql_statements(sql).ok()?;
    if statements.len() != 1 {
        return None;
    }
    let statement = classify_mysql_statement(&statements[0]).ok()?;
    if !matches!(
        statement.kind(),
        MySqlStatementKind::Select | MySqlStatementKind::Table
    ) {
        return None;
    }

    let mut risk = mysql_statement_risk(&statement);
    if !risk.read_only_allowed {
        return None;
    }
    risk.confirmation = ConfirmationType::Acknowledge {
        reason: AcknowledgeReason::AnalyzeExecution,
        label: mysql_statement_label(statement.kind()).to_string(),
    };
    risk.confirmation_reason = ConfirmationReason::Analyze;
    risk.executes_analyze = true;
    Some(risk)
}

pub fn evaluate_multi_statement_for_database(
    database_type: DatabaseType,
    sql: &str,
) -> MultiStatementDecision {
    evaluate_multi_statement_for_database_with_context(database_type, None, sql)
}

pub fn evaluate_multi_statement_for_database_with_context(
    database_type: DatabaseType,
    selected_database: Option<&str>,
    sql: &str,
) -> MultiStatementDecision {
    if database_type == DatabaseType::MySQL {
        return match evaluate_mysql_multi_statement_with_lower_case_table_names(
            sql,
            selected_database,
            0,
        ) {
            MultiStatementDecision::Allow { statements, risk } => MultiStatementDecision::Allow {
                statements: statements
                    .into_iter()
                    .map(|statement| statement.sql().to_string())
                    .collect(),
                risk,
            },
            MultiStatementDecision::Block { reason } => MultiStatementDecision::Block { reason },
        };
    }
    if contains_cli_meta_command(database_type, sql) {
        return MultiStatementDecision::Block {
            reason: "CLI meta-commands are not supported in SQL input".to_string(),
        };
    }

    let statements = match database_type.dialect().split_statements(sql) {
        Ok(statements) => statements,
        Err(error) => {
            return MultiStatementDecision::Block {
                reason: error.to_string(),
            };
        }
    };

    if statements.is_empty() {
        return MultiStatementDecision::Block {
            reason: "Empty input".to_string(),
        };
    }

    let mut decisions: Vec<SqlRiskDecision> = Vec::new();

    for stmt in &statements {
        let kind = classify(stmt);
        let decision = evaluate_sql_risk_for_database(database_type, &kind, stmt);
        decisions.push(decision);
    }

    let table_name_input_count = decisions
        .iter()
        .filter(|d| matches!(d.confirmation, ConfirmationType::TableNameInput { .. }))
        .count();
    let has_table_name_input = table_name_input_count > 0;
    let ack_reasons: Vec<&AcknowledgeReason> = decisions
        .iter()
        .filter_map(|d| match &d.confirmation {
            ConfirmationType::Acknowledge { reason, .. } => Some(reason),
            _ => None,
        })
        .collect();
    let has_acknowledge = !ack_reasons.is_empty();
    let mixed_ack_reasons = ack_reasons.windows(2).any(|w| w[0] != w[1]);
    let sqlite_classifications: Vec<_> = statements
        .iter()
        .map(|statement| sqlite_statement_classification(statement))
        .collect();
    let transaction_policy = if database_type == DatabaseType::SQLite {
        sqlite_transaction_policy_for_classifications(statements.len(), &sqlite_classifications)
    } else {
        SqliteTransactionPolicy::NotNeeded
    };

    if transaction_policy.is_invalid() {
        return MultiStatementDecision::Block {
            reason: "SQLite transaction policy could not classify all statements".to_string(),
        };
    }

    // One dialog can only carry one consent: a typed-name confirmation must not
    // silently approve statements that need their own acknowledgment, and one
    // acknowledgment must not cover statements flagged for a different reason
    // (the dialog would hide the other reason from the user).
    let has_non_transaction_acknowledge = transaction_policy.requires_acknowledgement()
        && decisions.iter().enumerate().any(|(index, decision)| {
            matches!(decision.confirmation, ConfirmationType::Acknowledge { .. })
                && !matches!(
                    sqlite_classifications[index],
                    SqliteStatementClassification::SessionSideEffect
                        | SqliteStatementClassification::TransactionIncompatible
                )
        });
    if (has_table_name_input && has_acknowledge)
        || mixed_ack_reasons
        || has_non_transaction_acknowledge
        || table_name_input_count > 1
        || (transaction_policy.requires_acknowledgement() && has_table_name_input)
    {
        return MultiStatementDecision::Block {
            reason: "Statements require different confirmations; run them separately".to_string(),
        };
    }

    let max_risk = decisions.iter().map(|d| d.risk_level).max().unwrap();
    let confirmation = if transaction_policy.requires_acknowledgement() && !has_acknowledge {
        ConfirmationType::Acknowledge {
            reason: AcknowledgeReason::NonAtomicTransaction,
            label: "SQLite transaction".to_string(),
        }
    } else if has_table_name_input {
        decisions
            .iter()
            .find(|d| matches!(d.confirmation, ConfirmationType::TableNameInput { .. }))
            .map(|d| d.confirmation.clone())
            .unwrap()
    } else if has_acknowledge {
        // Mixed reasons are blocked above; the first Acknowledge represents all.
        decisions
            .iter()
            .find(|d| matches!(d.confirmation, ConfirmationType::Acknowledge { .. }))
            .map(|d| d.confirmation.clone())
            .unwrap()
    } else {
        ConfirmationType::Immediate
    };

    MultiStatementDecision::Allow {
        statements,
        risk: SqlRiskDecision {
            executes_analyze: decisions.iter().any(|decision| decision.executes_analyze),
            confirmation_reason: if transaction_policy.requires_acknowledgement() {
                ConfirmationReason::NonAtomic
            } else if decisions.len() == 1 {
                decisions[0].confirmation_reason
            } else {
                ConfirmationReason::Review
            },
            risk_level: max_risk,
            confirmation,
            read_only_allowed: decisions.iter().all(|d| d.read_only_allowed),
        },
    }
}

fn high_acknowledge_label(label: &str) -> SqlRiskDecision {
    SqlRiskDecision {
        executes_analyze: false,
        confirmation_reason: ConfirmationReason::Review,
        risk_level: RiskLevel::High,
        confirmation: ConfirmationType::Acknowledge {
            reason: AcknowledgeReason::TargetNameUnavailable,
            label: label.to_string(),
        },
        read_only_allowed: false,
    }
}

fn high_acknowledge_keyword(keyword: &str) -> SqlRiskDecision {
    high_acknowledge_label(&keyword.to_uppercase())
}

fn sqlite_replace_target_in_statement(sql: &str) -> Option<String> {
    let trimmed = sql.trim();
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    let tokens = collect_top_level_tokens(trimmed, &chars);
    let lowers: Vec<String> = tokens
        .iter()
        .map(|(_, token)| token.to_lowercase())
        .collect();
    let target_start = if lowers.first().is_some_and(|token| token == "replace")
        && lowers.get(1).is_some_and(|token| token == "into")
    {
        2
    } else if lowers.first().is_some_and(|token| token == "insert")
        && lowers.get(1).is_some_and(|token| token == "or")
        && lowers.get(2).is_some_and(|token| token == "replace")
        && lowers.get(3).is_some_and(|token| token == "into")
    {
        4
    } else {
        return None;
    };

    let into = tokens.get(target_start - 1)?;
    let first_target = tokens.get(target_start)?;
    let into_end = into.0 + into.1.len();
    if !is_comment_only(&trimmed[into_end..first_target.0]) {
        return None;
    }

    let mut target = String::new();
    let mut target_index = target_start;
    loop {
        let token = tokens.get(target_index)?.1.as_str();
        if token == "," {
            return None;
        }
        target.push_str(token);
        if !token.ends_with('.') {
            break;
        }
        target_index += 1;
    }

    let target_token = tokens.get(target_index)?;
    let target_is_quoted = target_token
        .1
        .as_bytes()
        .first()
        .is_some_and(|byte| matches!(*byte, b'"' | b'`' | b'['));
    if !target_is_quoted {
        let target_end = target_token.0 + target_token.1.len();
        let tail = &trimmed[target_end..];
        if let Some(ch) = tail.chars().next()
            && !ch.is_whitespace()
            && !matches!(ch, '(' | ',' | ';')
            && !tail.starts_with("/*")
            && !tail.starts_with("--")
        {
            return None;
        }
    }

    let unquoted = unquote_simple(&target);
    (unquoted != target || !target.contains(['"', '`', '[', ']'])).then_some(unquoted)
}

fn top_level_tokens(sql: &str) -> Vec<String> {
    let trimmed = sql.trim();
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    collect_top_level_tokens(trimmed, &chars)
        .into_iter()
        .map(|(_, token)| token)
        .collect()
}

fn top_level_token_lowers(sql: &str) -> Vec<String> {
    top_level_tokens(sql)
        .into_iter()
        .map(|token| token.to_lowercase())
        .collect()
}

fn sqlite_drop_label(sql: &str) -> Option<&'static str> {
    match drop_subtype(sql).as_deref()? {
        "index" => Some("DROP INDEX"),
        "view" => Some("DROP VIEW"),
        "trigger" => Some("DROP TRIGGER"),
        _ => None,
    }
}

fn sqlite_drop_risk(sql: &str) -> Option<SqlRiskDecision> {
    let label = sqlite_drop_label(sql)?;
    let kind = StatementKind::Drop;
    Some(match extract_target_name(sql, &kind) {
        Some(target) => SqlRiskDecision {
            executes_analyze: false,
            confirmation_reason: ConfirmationReason::Review,
            risk_level: RiskLevel::High,
            confirmation: ConfirmationType::TableNameInput { target, label },
            read_only_allowed: false,
        },
        None => high_acknowledge_label(label),
    })
}

fn sqlite_pragma_risk(sql: &str) -> Option<SqlRiskDecision> {
    match sqlite_statement_classification(sql) {
        SqliteStatementClassification::ReadOnly => return Some(low_immediate(true)),
        SqliteStatementClassification::TransactionalWrite => {
            return Some(SqlRiskDecision {
                executes_analyze: false,
                confirmation_reason: ConfirmationReason::Review,
                risk_level: RiskLevel::Medium,
                confirmation: ConfirmationType::Immediate,
                read_only_allowed: false,
            });
        }
        SqliteStatementClassification::SessionSideEffect
        | SqliteStatementClassification::TransactionIncompatible
        | SqliteStatementClassification::TransactionControl => {}
    }

    let pragma = parse_sqlite_pragma(sql)?;
    let pragma_name = pragma.name.as_str();
    let value = pragma.value.as_deref();
    let dangerous = matches!(
        pragma_name,
        "writable_schema"
            | "journal_mode"
            | "locking_mode"
            | "optimize"
            | "incremental_vacuum"
            | "wal_checkpoint"
    ) || (pragma_name == "foreign_keys"
        && sqlite_foreign_keys_value_is_dangerous(value));

    Some(SqlRiskDecision {
        executes_analyze: false,
        confirmation_reason: ConfirmationReason::Review,
        risk_level: if dangerous {
            RiskLevel::High
        } else {
            RiskLevel::Medium
        },
        confirmation: if dangerous {
            ConfirmationType::Acknowledge {
                reason: AcknowledgeReason::TargetNameUnavailable,
                label: "PRAGMA".to_string(),
            }
        } else {
            ConfirmationType::Immediate
        },
        read_only_allowed: false,
    })
}

fn sqlite_foreign_keys_value_is_dangerous(value: Option<&str>) -> bool {
    !matches!(value, Some("on" | "yes" | "true" | "1"))
}

fn evaluate_sqlite_specific_risk(sql: &str) -> Option<SqlRiskDecision> {
    let effective = statement_after_leading_ctes(sql);
    if parse_sqlite_pragma(effective).is_some() {
        return sqlite_pragma_risk(effective);
    }
    let tokens = top_level_token_lowers(effective);
    match tokens.first().map(String::as_str)? {
        "attach" | "detach" | "vacuum" | "reindex" | "analyze" => {
            Some(high_acknowledge_keyword(&tokens[0]))
        }
        "replace" => sqlite_replace_target_in_statement(effective).map_or_else(
            || Some(high_acknowledge_label("REPLACE")),
            |target| {
                Some(SqlRiskDecision {
                    executes_analyze: false,
                    confirmation_reason: ConfirmationReason::Review,
                    risk_level: RiskLevel::High,
                    confirmation: ConfirmationType::TableNameInput {
                        target,
                        label: "REPLACE",
                    },
                    read_only_allowed: false,
                })
            },
        ),
        "insert"
            if tokens.get(1).map(String::as_str) == Some("or")
                && tokens.get(2).map(String::as_str) == Some("replace")
                && tokens.get(3).map(String::as_str) == Some("into") =>
        {
            sqlite_replace_target_in_statement(effective).map_or_else(
                || Some(high_acknowledge_label("REPLACE")),
                |target| {
                    Some(SqlRiskDecision {
                        executes_analyze: false,
                        confirmation_reason: ConfirmationReason::Review,
                        risk_level: RiskLevel::High,
                        confirmation: ConfirmationType::TableNameInput {
                            target,
                            label: "REPLACE",
                        },
                        read_only_allowed: false,
                    })
                },
            )
        }
        "drop" => sqlite_drop_risk(effective),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("DELETE FROM users -- WHERE id = 1", ConfirmationReason::DeleteAllRows)]
    #[case(
        "UPDATE users SET name = 'WHERE id = 1'",
        ConfirmationReason::UpdateAllRows
    )]
    #[case(
        "UPDATE users SET name = (SELECT name FROM other WHERE id = 1)",
        ConfirmationReason::UpdateAllRows
    )]
    #[case("DELETE FROM users LIMIT 1", ConfirmationReason::MissingWhere)]
    #[case(
        "UPDATE users SET name = other.name FROM other",
        ConfirmationReason::MissingWhere
    )]
    #[case("DELETE FROM users USING other", ConfirmationReason::MissingWhere)]
    #[case("DROP TABLE", ConfirmationReason::DropTable)]
    #[case("DROP INDEX idx", ConfirmationReason::DropObject)]
    #[case("TRUNCATE TABLE users", ConfirmationReason::Truncate)]
    #[case("INSERT OR REPLACE INTO users VALUES (1)", ConfirmationReason::Replace)]
    fn confirmation_reasons_describe_only_known_effects(
        #[case] sql: &str,
        #[case] expected: ConfirmationReason,
    ) {
        let decision = evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);
        assert_eq!(decision.confirmation_reason, expected);
    }

    #[test]
    fn outer_where_allows_immediate_execution() {
        let sql = "DELETE FROM users WHERE id IN (SELECT id FROM other)";
        let decision = evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);
        assert!(matches!(decision.confirmation, ConfirmationType::Immediate));
    }

    #[test]
    fn mysql_confirmation_carries_statement_effect() {
        let result = evaluate_mysql_multi_statement_with_lower_case_table_names(
            "DELETE FROM users LIMIT 1",
            Some("app"),
            0,
        );
        let MultiStatementDecision::Allow { risk, .. } = result else {
            panic!("statement should be accepted for confirmation");
        };
        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { .. }
        ));
        assert_eq!(risk.confirmation_reason, ConfirmationReason::MissingWhere);
    }

    #[test]
    fn non_atomic_script_reports_partial_changes() {
        let result = evaluate_multi_statement_for_database(
            DatabaseType::SQLite,
            "PRAGMA foreign_keys = OFF; CREATE TABLE users(id INTEGER)",
        );
        let MultiStatementDecision::Allow { risk, .. } = result else {
            panic!("script should be accepted for confirmation");
        };
        assert_eq!(risk.confirmation_reason, ConfirmationReason::NonAtomic);
    }

    #[rstest]
    #[case(
        "UPDATE users SET score = 2--1 LIMIT 1",
        ConfirmationReason::MissingWhere
    )]
    #[case("DELETE FROM users # WHERE id = 1", ConfirmationReason::DeleteAllRows)]
    #[case(
        "ALTER TABLE users ADD COLUMN name TEXT",
        ConfirmationReason::AlterTable
    )]
    fn mysql_reason_uses_mysql_lexer(#[case] sql: &str, #[case] expected: ConfirmationReason) {
        let MultiStatementDecision::Allow { risk, .. } =
            evaluate_mysql_multi_statement_with_lower_case_table_names(sql, Some("app"), 0)
        else {
            panic!("statement should be accepted for confirmation");
        };
        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { .. }
        ));
        assert_eq!(risk.confirmation_reason, expected);
    }

    #[test]
    fn postgres_write_cte_reports_write_effect() {
        let MultiStatementDecision::Allow { risk, .. } = evaluate_multi_statement_for_database(
            DatabaseType::PostgreSQL,
            "WITH removed AS (DELETE FROM users RETURNING *) SELECT * FROM removed",
        ) else {
            panic!("statement should be accepted for confirmation");
        };
        assert!(matches!(
            risk.confirmation,
            ConfirmationType::Acknowledge { .. }
        ));
        assert_eq!(risk.confirmation_reason, ConfirmationReason::CteDelete);
    }

    #[rstest]
    #[case("EXPLAIN ANALYZE DELETE FROM users", ConfirmationReason::DeleteAllRows)]
    #[case(
        "EXPLAIN (ANALYZE E't') DELETE FROM users",
        ConfirmationReason::DeleteAllRows
    )]
    #[case(
        "EXPLAIN (ANALYZE $$true$$) DELETE FROM users",
        ConfirmationReason::DeleteAllRows
    )]
    #[case(
        "EXPLAIN (ANALYZE /* run today's check */ TRUE) DELETE FROM users",
        ConfirmationReason::DeleteAllRows
    )]
    #[case(
        "EXPLAIN (ANALYZE /* outer /* nested, ' */ end */ TRUE) DELETE FROM users",
        ConfirmationReason::DeleteAllRows
    )]
    #[case(
        "EXPLAIN ANALYZE EXECUTE report_query",
        ConfirmationReason::UnknownEffect
    )]
    #[case(
        "EXPLAIN (ANALYZE 'true') DELETE FROM users",
        ConfirmationReason::DeleteAllRows
    )]
    #[case(
        "EXPLAIN (ANALYZE, BUFFERS) UPDATE users SET score = 1",
        ConfirmationReason::UpdateAllRows
    )]
    fn postgres_explain_analyze_reports_execution_and_effect(
        #[case] sql: &str,
        #[case] expected: ConfirmationReason,
    ) {
        let MultiStatementDecision::Allow { risk, .. } =
            evaluate_multi_statement_for_database(DatabaseType::PostgreSQL, sql)
        else {
            panic!("statement should be accepted for confirmation");
        };
        assert!(!matches!(risk.confirmation, ConfirmationType::Immediate));
        assert!(risk.executes_analyze);
        assert_eq!(risk.confirmation_reason, expected);
    }

    #[rstest]
    #[case("EXPLAIN DELETE FROM users")]
    #[case("EXPLAIN (ANALYZE FALSE) DELETE FROM users")]
    #[case("EXPLAIN (ANALYZE OFF, BUFFERS OFF) DELETE FROM users")]
    #[case("EXPLAIN (ANALYZE 'false') DELETE FROM users")]
    #[case("EXPLAIN (ANALYZE f) DELETE FROM users")]
    #[case("EXPLAIN (ANALYZE /* plan, only */ 'false') DELETE FROM users")]
    fn postgres_explain_without_analyze_does_not_claim_execution(#[case] sql: &str) {
        let MultiStatementDecision::Allow { risk, .. } =
            evaluate_multi_statement_for_database(DatabaseType::PostgreSQL, sql)
        else {
            panic!("statement should be accepted");
        };
        assert!(!risk.executes_analyze);
    }

    fn evaluate_sql_risk(kind: &StatementKind, sql: &str) -> SqlRiskDecision {
        evaluate_sql_risk_for_database(DatabaseType::PostgreSQL, kind, sql)
    }

    fn evaluate_multi_statement(sql: &str) -> MultiStatementDecision {
        evaluate_multi_statement_for_database(DatabaseType::PostgreSQL, sql)
    }

    mod evaluate_sql_risk_tests {
        use super::*;

        mod generic_risk {
            use super::*;

            #[rstest]
            #[case::select(StatementKind::Select, "SELECT 1", RiskLevel::Low)]
            #[case::transaction(StatementKind::Transaction, "BEGIN", RiskLevel::Low)]
            #[case::insert(StatementKind::Insert, "INSERT INTO users VALUES (1)", RiskLevel::Low)]
            #[case::create(StatementKind::Create, "CREATE TABLE t (id INT)", RiskLevel::Low)]
            fn low_risk_returns_immediate(
                #[case] kind: StatementKind,
                #[case] sql: &str,
                #[case] expected_risk: RiskLevel,
            ) {
                let result = evaluate_sql_risk(&kind, sql);
                assert_eq!(result.risk_level, expected_risk);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[rstest]
            #[case::grant(StatementKind::Unsupported, "GRANT SELECT ON users TO role1", "GRANT")]
            #[case::do_block(
                StatementKind::Unsupported,
                "DO $$ BEGIN DELETE FROM users; END $$",
                "DO"
            )]
            #[case::copy(StatementKind::Unsupported, "COPY users FROM '/tmp/data.csv'", "COPY")]
            #[case::cte_unsupported(
                StatementKind::Unsupported,
                "WITH c AS (SELECT 1) CALL refresh()",
                "CALL"
            )]
            #[case::select_into(StatementKind::Other, "SELECT * INTO backup FROM users", "SELECT")]
            #[case::unparseable(StatementKind::Other, "??? invalid", "INVALID")]
            fn unassessable_requires_acknowledgment(
                #[case] kind: StatementKind,
                #[case] sql: &str,
                #[case] expected_label: &str,
            ) {
                let result = evaluate_sql_risk(&kind, sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::UnknownRisk,
                        ref label,
                    } if label == expected_label
                ));
            }

            #[rstest]
            #[case::empty("")]
            #[case::whitespace_only("   ")]
            #[case::comment_only("-- just a comment")]
            #[case::block_comment_only("/* nothing */")]
            fn empty_or_comment_only_other_returns_immediate(#[case] sql: &str) {
                let result = evaluate_sql_risk(&StatementKind::Other, sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[rstest]
            #[case::drop_multiple(StatementKind::Drop, "DROP TABLE a, b", "DROP")]
            #[case::truncate_multiple(StatementKind::Truncate, "TRUNCATE a, b", "TRUNCATE")]
            fn high_without_target_requires_acknowledgment(
                #[case] kind: StatementKind,
                #[case] sql: &str,
                #[case] expected_label: &str,
            ) {
                let result = evaluate_sql_risk(&kind, sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::TargetNameUnavailable,
                        ref label,
                    } if label == expected_label
                ));
            }

            #[test]
            fn data_modifying_cte_blocks_read_only() {
                let sql = "WITH x AS (UPDATE users SET name='a' RETURNING *) SELECT * FROM x";
                let result = evaluate_sql_risk(&classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::TargetNameUnavailable,
                        ref label,
                    } if label == "UPDATE (no WHERE)"
                ));
            }

            #[rstest]
            #[case::update_where(StatementKind::Update { has_where: true }, "UPDATE users SET x=1 WHERE id=1")]
            #[case::delete_where(StatementKind::Delete { has_where: true }, "DELETE FROM users WHERE id=1")]
            #[case::alter(StatementKind::Alter, "ALTER TABLE users ADD COLUMN x INT")]
            fn medium_risk_returns_immediate(#[case] kind: StatementKind, #[case] sql: &str) {
                let result = evaluate_sql_risk(&kind, sql);
                assert_eq!(result.risk_level, RiskLevel::Medium);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[rstest]
            #[case::update_no_where(StatementKind::Update { has_where: false }, "UPDATE users SET x=1")]
            #[case::delete_no_where(StatementKind::Delete { has_where: false }, "DELETE FROM users")]
            #[case::drop(StatementKind::Drop, "DROP TABLE users")]
            #[case::truncate(StatementKind::Truncate, "TRUNCATE users")]
            fn high_table_name_input(#[case] kind: StatementKind, #[case] sql: &str) {
                let result = evaluate_sql_risk(&kind, sql);
                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::TableNameInput { .. }
                ));
            }

            #[test]
            fn drop_database_returns_high_table_name_input() {
                let result = evaluate_sql_risk(&StatementKind::Drop, "DROP DATABASE production");
                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::TableNameInput { .. }
                ));
            }

            #[test]
            fn drop_table_with_leading_comment_returns_high() {
                let result =
                    evaluate_sql_risk(&StatementKind::Drop, "-- cleanup\nDROP TABLE production");
                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::TableNameInput { .. }
                ));
            }

            #[rstest]
            #[case::drop_index("DROP INDEX my_index")]
            #[case::drop_policy("DROP POLICY p ON t")]
            #[case::drop_view("DROP VIEW v")]
            #[case::drop_schema("DROP SCHEMA s")]
            #[case::drop_owned_by("DROP OWNED BY role")]
            #[case::drop_tablespace("DROP TABLESPACE fastdisk")]
            fn non_table_drop_returns_low_immediate(#[case] sql: &str) {
                let result = evaluate_sql_risk(&StatementKind::Drop, sql);
                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }
        }

        mod sqlite_pragma_risk {
            use super::*;

            #[test]
            fn sqlite_read_only_pragma_returns_low_immediate() {
                let sql = "PRAGMA table_info(users)";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[test]
            fn sqlite_allowlisted_parameterized_pragma_returns_low_immediate() {
                let sql = "PRAGMA index_info(users_name_idx)";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[test]
            fn sqlite_allowlisted_pragma_ignores_value_comments() {
                let sql = "PRAGMA table_info(/* comment */ users)";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[rstest]
            #[case::writable_schema("PRAGMA writable_schema = ON")]
            #[case::writable_schema_call("PRAGMA writable_schema(ON)")]
            #[case::foreign_keys_off("PRAGMA foreign_keys = OFF")]
            #[case::foreign_keys_call_off("PRAGMA foreign_keys(OFF)")]
            #[case::foreign_keys_off_after_block_comment("PRAGMA foreign_keys = /* comment */ OFF")]
            #[case::foreign_keys_zero_after_line_comment("PRAGMA foreign_keys = -- comment\n0")]
            #[case::foreign_keys_false_after_block_comment(
                "PRAGMA foreign_keys(/* comment */ false)"
            )]
            #[case::foreign_keys_no_after_block_comment("PRAGMA foreign_keys = /* comment */ NO")]
            #[case::foreign_keys_zero_zero_after_line_comment(
                "PRAGMA foreign_keys = -- comment\n00"
            )]
            #[case::foreign_keys_zero_exponent_after_block_comment(
                "PRAGMA foreign_keys(/* comment */ 0e0)"
            )]
            #[case::foreign_keys_unknown_after_block_comment(
                "PRAGMA foreign_keys = /* comment */ BANANA"
            )]
            #[case::foreign_keys_unknown_call_after_line_comment(
                "PRAGMA foreign_keys(\n-- comment\nBANANA)"
            )]
            #[case::foreign_keys_unknown_single_quoted_value(
                "PRAGMA foreign_keys = /* comment */ 'BANANA'"
            )]
            #[case::foreign_keys_unknown_double_quoted_value(
                "PRAGMA foreign_keys(/* comment */ \"BANANA\")"
            )]
            #[case::foreign_keys_quoted_negative_after_block_comment(
                "PRAGMA foreign_keys = /* comment */ '-1'"
            )]
            #[case::foreign_keys_quoted_negative_call_after_line_comment(
                "PRAGMA foreign_keys(\n-- comment\n'-1')"
            )]
            #[case::foreign_keys_quoted_spaced_on_after_block_comment(
                "PRAGMA foreign_keys = /* comment */ ' ON '"
            )]
            #[case::foreign_keys_negative_after_block_comment(
                "PRAGMA foreign_keys = /* comment */ -1"
            )]
            #[case::quoted_schema_foreign_keys_off("PRAGMA \"main\".\"foreign_keys\" = OFF")]
            #[case::bracket_schema_journal_mode("PRAGMA [main].[journal_mode](WAL)")]
            #[case::journal_mode("PRAGMA journal_mode = WAL")]
            #[case::journal_mode_call("PRAGMA journal_mode(WAL)")]
            #[case::locking_mode("PRAGMA locking_mode = EXCLUSIVE")]
            #[case::optimize("PRAGMA optimize")]
            #[case::incremental_vacuum("PRAGMA incremental_vacuum")]
            #[case::wal_checkpoint("PRAGMA wal_checkpoint")]
            fn sqlite_dangerous_pragma_requires_acknowledgment(#[case] sql: &str) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::TargetNameUnavailable,
                        ref label,
                    } if label == "PRAGMA"
                ));
            }

            #[test]
            fn sqlite_non_dangerous_pragma_assignment_is_medium_write() {
                let sql = "PRAGMA user_version = 3";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Medium);
                assert!(!result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[rstest]
            #[case::on("ON")]
            #[case::yes("YES")]
            #[case::true_value("TRUE")]
            #[case::one("1")]
            fn sqlite_foreign_keys_enable_values_are_medium_writes(#[case] value: &str) {
                let sql = format!("PRAGMA foreign_keys = {value}");
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(&sql), &sql);

                assert_eq!(result.risk_level, RiskLevel::Medium);
                assert!(!result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[test]
            fn sqlite_non_allowlisted_parameterized_pragma_is_medium_write() {
                let sql = "PRAGMA user_version(3)";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Medium);
                assert!(!result.read_only_allowed);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[test]
            fn sqlite_unterminated_value_comment_requires_acknowledgment() {
                let sql = "PRAGMA foreign_keys = /* OFF";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::TargetNameUnavailable,
                        ref label,
                    } if label == "PRAGMA"
                ));
            }
        }

        mod sqlite_high_risk_statements {
            use super::*;

            #[rstest]
            #[case::attach("ATTACH DATABASE 'other.db' AS other", "ATTACH")]
            #[case::detach("DETACH DATABASE other", "DETACH")]
            #[case::vacuum("VACUUM INTO 'copy.db'", "VACUUM")]
            #[case::reindex("REINDEX users_name_idx", "REINDEX")]
            #[case::analyze("ANALYZE users", "ANALYZE")]
            fn requires_acknowledgment(#[case] sql: &str, #[case] expected_label: &str) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge { ref label, .. } if label == expected_label
                ));
            }
        }

        mod sqlite_replace_risk {
            use super::*;

            #[rstest]
            #[case::insert_or_replace("INSERT OR REPLACE INTO users(id) VALUES (1)", "users")]
            #[case::with_insert_or_replace(
                "WITH payload(id) AS (VALUES (1)) INSERT OR REPLACE INTO users(id) SELECT id FROM payload",
                "users"
            )]
            #[case::with_recursive_insert_or_replace(
                "WITH RECURSIVE payload(id) AS (VALUES (1)) INSERT OR REPLACE INTO users(id) SELECT id FROM payload",
                "users"
            )]
            #[case::with_materialized_insert_or_replace(
                "WITH payload(id) AS MATERIALIZED (VALUES (1)) INSERT OR REPLACE INTO users(id) SELECT id FROM payload",
                "users"
            )]
            #[case::with_not_materialized_insert_or_replace(
                "WITH payload(id) AS NOT MATERIALIZED (VALUES (1)) INSERT OR REPLACE INTO users(id) SELECT id FROM payload",
                "users"
            )]
            #[case::with_multiple_ctes_insert_or_replace(
                "WITH a(id) AS (VALUES (1)), b(id) AS (VALUES (2)) INSERT OR REPLACE INTO users(id) SELECT id FROM a",
                "users"
            )]
            #[case::replace("REPLACE INTO users(id) VALUES (1)", "users")]
            #[case::with_replace(
                "WITH payload(id) AS (VALUES (1)) REPLACE INTO users(id) SELECT id FROM payload",
                "users"
            )]
            #[case::bracket_quoted("REPLACE INTO [my table](id) VALUES (1)", "my table")]
            #[case::backtick_quoted("REPLACE INTO `my table`(id) VALUES (1)", "my table")]
            #[case::double_quoted(r#"REPLACE INTO "my table"(id) VALUES (1)"#, "my table")]
            #[case::double_quoted_escaped(
                r#"REPLACE INTO "my""table"(id) VALUES (1)"#,
                r#"my"table"#
            )]
            #[case::backtick_quoted_escaped("REPLACE INTO `my``table`(id) VALUES (1)", "my`table")]
            #[case::bracket_doubled_close_is_not_escape(
                "REPLACE INTO [my]]table](id) VALUES (1)",
                "my"
            )]
            #[case::schema_qualified(
                "INSERT OR REPLACE INTO main.[my table](id) VALUES (1)",
                "main.my table"
            )]
            #[case::comment_between_into_and_target(
                "REPLACE INTO /* comment */ [my table](id) VALUES (1)",
                "my table"
            )]
            #[case::schema_qualified_with_whitespace(
                "REPLACE INTO main /* comment */ . [my table](id) VALUES (1)",
                "main.my table"
            )]
            fn sqlite_replace_requires_table_name_input(
                #[case] sql: &str,
                #[case] expected_target: &str,
            ) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::TableNameInput {
                        ref target,
                        label: "REPLACE",
                    } if target == expected_target
                ));
            }

            #[rstest]
            #[case::replace_unterminated_double_quote("REPLACE INTO \"unfinished")]
            #[case::replace_unterminated_backtick("REPLACE INTO `unfinished")]
            #[case::replace_unterminated_bracket("REPLACE INTO [unfinished")]
            #[case::replace_dollar_identifier("REPLACE INTO foo$bar VALUES (1)")]
            #[case::insert_or_replace_dollar_identifier(
                "INSERT OR REPLACE INTO foo$bar VALUES (1)"
            )]
            #[case::replace_emoji_identifier("REPLACE INTO 🍣 VALUES (1)")]
            #[case::insert_or_replace_emoji_identifier("INSERT OR REPLACE INTO 🍣 VALUES (1)")]
            #[case::replace_combining_identifier("REPLACE INTO cafe\u{301} VALUES (1)")]
            #[case::insert_or_replace_combining_identifier(
                "INSERT OR REPLACE INTO cafe\u{301} VALUES (1)"
            )]
            fn sqlite_replace_with_unverifiable_target_requires_acknowledgement(#[case] sql: &str) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert!(
                    matches!(
                        result.confirmation,
                        ConfirmationType::Acknowledge {
                            reason: AcknowledgeReason::TargetNameUnavailable,
                            ref label,
                        } if label == "REPLACE"
                    ),
                    "{sql}: {:?}",
                    result.confirmation
                );
            }
        }

        mod sqlite_drop_risk {
            use super::*;

            #[rstest]
            #[case::drop_index("DROP INDEX my_index", "my_index", "DROP INDEX")]
            #[case::drop_index_if_exists("DROP INDEX IF EXISTS my_index", "my_index", "DROP INDEX")]
            #[case::drop_view("DROP VIEW my_view", "my_view", "DROP VIEW")]
            #[case::drop_view_if_exists("DROP VIEW IF EXISTS my_view", "my_view", "DROP VIEW")]
            #[case::drop_trigger("DROP TRIGGER my_trigger", "my_trigger", "DROP TRIGGER")]
            #[case::drop_trigger_if_exists(
                "DROP TRIGGER IF EXISTS main.my_trigger",
                "main.my_trigger",
                "DROP TRIGGER"
            )]
            #[case::drop_index_quoted("DROP INDEX `my index`", "my index", "DROP INDEX")]
            #[case::drop_view_quoted(r#"DROP VIEW "my view""#, "my view", "DROP VIEW")]
            #[case::drop_trigger_quoted("DROP TRIGGER [my trigger]", "my trigger", "DROP TRIGGER")]
            fn sqlite_dangerous_drop_requires_table_name_input(
                #[case] sql: &str,
                #[case] expected_target: &str,
                #[case] expected_label: &str,
            ) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::TableNameInput {
                        ref target,
                        label,
                    } if target == expected_target && label == expected_label
                ));
            }

            #[rstest]
            #[case::drop_policy("DROP POLICY p ON t")]
            #[case::drop_schema("DROP SCHEMA s")]
            fn sqlite_unhandled_drop_subtypes_fall_back_to_generic_low_immediate(
                #[case] sql: &str,
            ) {
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::Low);
                assert!(matches!(result.confirmation, ConfirmationType::Immediate));
            }

            #[test]
            fn sqlite_drop_multiple_index_requires_acknowledgment() {
                let sql = "DROP INDEX a, b";
                let result =
                    evaluate_sql_risk_for_database(DatabaseType::SQLite, &classify(sql), sql);

                assert_eq!(result.risk_level, RiskLevel::High);
                assert!(!result.read_only_allowed);
                assert!(matches!(
                    result.confirmation,
                    ConfirmationType::Acknowledge {
                        reason: AcknowledgeReason::TargetNameUnavailable,
                        ref label,
                    } if label == "DROP INDEX"
                ));
            }
        }
    }

    mod evaluate_multi_statement_tests {
        use super::*;

        mod generic_aggregation {
            use super::*;

            #[test]
            fn single_select_passthrough() {
                let result = evaluate_multi_statement("SELECT 1");
                match result {
                    MultiStatementDecision::Allow { statements, risk } => {
                        assert_eq!(statements, vec!["SELECT 1"]);
                        assert_eq!(risk.confirmation, ConfirmationType::Immediate);
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn single_insert_passthrough() {
                let result = evaluate_multi_statement("INSERT INTO users VALUES (1)");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::Low);
                        assert!(matches!(risk.confirmation, ConfirmationType::Immediate));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn single_drop_passthrough() {
                let result = evaluate_multi_statement("DROP TABLE users");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::High);
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::TableNameInput { .. }
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn tcl_only_multi_returns_immediate() {
                let result = evaluate_multi_statement("BEGIN; COMMIT");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.confirmation, ConfirmationType::Immediate);
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn multiple_high_targets_are_blocked() {
                let result = evaluate_multi_statement("DROP TABLE a; DROP TABLE b");
                assert!(matches!(
                    result,
                    MultiStatementDecision::Block { reason }
                        if reason == "Statements require different confirmations; run them separately"
                ));
            }

            #[rstest]
            #[case::postgres(DatabaseType::PostgreSQL)]
            #[case::sqlite(DatabaseType::SQLite)]
            fn high_and_medium_risk_use_single_target_confirmation(
                #[case] database_type: DatabaseType,
            ) {
                let result = evaluate_multi_statement_for_database(
                    database_type,
                    "DROP TABLE users; UPDATE items SET value = 1 WHERE id = 1",
                );

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::High);
                        assert!(!risk.read_only_allowed);
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::TableNameInput {
                                ref target,
                                label: "DROP",
                            } if target == "users"
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn select_into_requires_acknowledgment() {
                let result = evaluate_multi_statement("SELECT * INTO backup FROM users");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::Low);
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::Acknowledge {
                                reason: AcknowledgeReason::UnknownRisk,
                                ..
                            }
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn risk_aggregation_select_insert() {
                let result = evaluate_multi_statement("SELECT 1; INSERT INTO users VALUES (1)");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::Low);
                        assert!(matches!(risk.confirmation, ConfirmationType::Immediate));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn select_update_where_uses_medium_risk() {
                let result =
                    evaluate_multi_statement("SELECT 1; UPDATE users SET x = 1 WHERE id = 1");
                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::Medium);
                    }
                    _ => panic!("expected Allow"),
                }
            }
        }

        mod sqlite_transaction_policy {
            use super::*;

            #[test]
            fn sqlite_policy_ignores_trailing_comment_only_fragment() {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "INSERT INTO users(id) VALUES (1); -- trailing comment",
                );

                match result {
                    MultiStatementDecision::Allow { statements, .. } => {
                        assert_eq!(statements, vec!["INSERT INTO users(id) VALUES (1)"]);
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn sqlite_incompatible_transaction_requires_non_atomic_acknowledgement() {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = ON; CREATE TABLE users(id INTEGER)",
                );

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::Acknowledge {
                                reason: AcknowledgeReason::NonAtomicTransaction,
                                ref label,
                            } if label == "SQLite transaction"
                        ));
                        assert!(!risk.read_only_allowed);
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn sqlite_incompatible_transaction_preserves_high_risk_acknowledgement() {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = OFF; CREATE TABLE users(id INTEGER)",
                );

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::Acknowledge {
                                reason: AcknowledgeReason::TargetNameUnavailable,
                                ref label,
                            } if label == "PRAGMA"
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn sqlite_incompatible_transaction_preserves_commented_high_risk_acknowledgement() {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = /* comment */ OFF; CREATE TABLE users(id INTEGER)",
                );

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::Acknowledge {
                                reason: AcknowledgeReason::TargetNameUnavailable,
                                ref label,
                            } if label == "PRAGMA"
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn sqlite_foreign_keys_no_in_incompatible_transaction_preserves_high_risk_acknowledgement()
             {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = ON; PRAGMA foreign_keys = NO; PRAGMA foreign_keys;",
                );

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::Acknowledge {
                                reason: AcknowledgeReason::TargetNameUnavailable,
                                ref label,
                            } if label == "PRAGMA"
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[test]
            fn sqlite_side_effect_without_transactional_write_requires_non_atomic_acknowledgement()
            {
                for sql in [
                    "PRAGMA synchronous = NORMAL; SELECT 1",
                    "PRAGMA cache_size = 2000; SELECT 1",
                ] {
                    let result = evaluate_multi_statement_for_database(DatabaseType::SQLite, sql);

                    assert!(
                        matches!(
                            result,
                            MultiStatementDecision::Allow {
                                risk: SqlRiskDecision {
                                    confirmation: ConfirmationType::Acknowledge {
                                        reason: AcknowledgeReason::NonAtomicTransaction,
                                        ..
                                    },
                                    ..
                                },
                                ..
                            }
                        ),
                        "{sql}"
                    );
                }
            }

            #[test]
            fn sqlite_incompatible_transaction_and_typed_drop_are_blocked_together() {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = OFF; DROP TABLE users",
                );

                assert!(matches!(result, MultiStatementDecision::Block { .. }));
            }

            #[test]
            fn sqlite_incompatible_transaction_and_typed_drop_with_non_dangerous_pragma_are_blocked()
             {
                let result = evaluate_multi_statement_for_database(
                    DatabaseType::SQLite,
                    "PRAGMA foreign_keys = ON; DROP TABLE users",
                );

                assert!(matches!(result, MultiStatementDecision::Block { .. }));
            }
        }

        mod input_validation {
            use super::*;

            #[test]
            fn empty_input_blocked() {
                let result = evaluate_multi_statement("");
                assert!(matches!(result, MultiStatementDecision::Block { .. }));
            }

            #[rstest]
            #[case::sqlite_shell(".shell echo injected")]
            #[case::sqlite_open_after_select("SELECT 1;\n.open writable.db")]
            #[case::psql_shell("\\! echo injected")]
            #[case::indented_meta_command("  .output /tmp/out.csv")]
            #[case::psql_backslash_inside_bracket_identifier("SELECT [\n\\! echo injected\n]")]
            #[case::psql_backslash_inside_backtick_identifier("SELECT `\n\\! echo injected\n`")]
            fn cli_meta_commands_are_blocked(#[case] sql: &str) {
                let result = evaluate_multi_statement(sql);

                assert!(matches!(
                    result,
                    MultiStatementDecision::Block { reason }
                        if reason == "CLI meta-commands are not supported in SQL input"
                ));
            }

            #[rstest]
            #[case::dot_inside_string("SELECT '.shell echo ok'")]
            #[case::backslash_inside_string("SELECT '\\\\! echo ok'")]
            #[case::dot_inside_comment("-- .shell ignored\nSELECT 1")]
            #[case::backslash_inside_block_comment("SELECT /* \\! ignored */ 1")]
            #[case::backslash_inside_quoted_identifier(
                r#"SELECT "table\!name" FROM "table\!name""#
            )]
            #[case::dot_inside_dollar_quote("SELECT $tag$\n.shell ignored\n$tag$")]
            fn cli_meta_command_like_text_is_allowed(#[case] sql: &str) {
                let result = evaluate_multi_statement(sql);

                assert!(matches!(result, MultiStatementDecision::Allow { .. }));
            }

            #[rstest]
            #[case::dot_inside_bracket_identifier("SELECT [\n.shell ignored] FROM t")]
            #[case::backslash_inside_backtick_identifier("SELECT `\n\\! ignored` FROM t")]
            fn sqlite_cli_meta_command_like_identifier_text_is_allowed(#[case] sql: &str) {
                let result = evaluate_multi_statement_for_database(DatabaseType::SQLite, sql);

                assert!(matches!(result, MultiStatementDecision::Allow { .. }));
            }
        }

        mod quoted_identifiers {
            use super::*;

            #[rstest]
            #[case::bracket_contains_drop("SELECT [1; DROP TABLE users]", "users")]
            #[case::backtick_contains_drop("SELECT `1; DROP TABLE users`", "users")]
            fn postgres_brackets_and_backticks_do_not_hide_dangerous_statements(
                #[case] sql: &str,
                #[case] expected_target: &str,
            ) {
                let result = evaluate_multi_statement(sql);

                match result {
                    MultiStatementDecision::Allow { statements, risk } => {
                        assert_eq!(statements.len(), 2);
                        assert_eq!(risk.risk_level, RiskLevel::High);
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::TableNameInput { ref target, .. } if target == expected_target
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }

            #[rstest]
            #[case::update_backtick_where_identifier("UPDATE `where` SET x = 1", "where")]
            #[case::delete_bracket_quoted_dot("DELETE FROM [main.users]", "main.users")]
            #[case::drop_table_backtick_qualified("DROP TABLE main.`my.table`", "main.my.table")]
            #[case::drop_table_bracket_reserved_word("DROP TABLE [select]", "select")]
            fn sqlite_quoted_targets_require_table_name_input(
                #[case] sql: &str,
                #[case] expected_target: &str,
            ) {
                let result = evaluate_multi_statement_for_database(DatabaseType::SQLite, sql);

                match result {
                    MultiStatementDecision::Allow { risk, .. } => {
                        assert_eq!(risk.risk_level, RiskLevel::High);
                        assert!(matches!(
                            risk.confirmation,
                            ConfirmationType::TableNameInput { ref target, .. } if target == expected_target
                        ));
                    }
                    _ => panic!("expected Allow"),
                }
            }
        }

        mod confirmation_aggregation {
            use super::*;

            mod acknowledgments {
                use super::*;

                #[test]
                fn do_block_requires_acknowledgment() {
                    let result = evaluate_multi_statement("DO $$ BEGIN RAISE NOTICE 'hi'; END $$");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::Acknowledge {
                                    reason: AcknowledgeReason::UnknownRisk,
                                    ref label,
                                } if label == "DO"
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn copy_requires_acknowledgment() {
                    let result = evaluate_multi_statement("COPY users FROM '/tmp/data.csv'");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::Acknowledge {
                                    reason: AcknowledgeReason::UnknownRisk,
                                    ref label,
                                } if label == "COPY"
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn do_block_after_select_requires_acknowledgment() {
                    let result =
                        evaluate_multi_statement("SELECT 1; DO $$ BEGIN DELETE FROM users; END $$");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::Acknowledge {
                                    reason: AcknowledgeReason::UnknownRisk,
                                    ..
                                }
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[rstest]
                #[case::do_block_with_drop(
                    "DO $$ BEGIN RAISE NOTICE 'hi'; END $$; DROP TABLE users"
                )]
                #[case::drop_with_unextractable_drop("DROP TABLE users; DROP TABLE a, b")]
                #[case::mixed_acknowledge_reasons(
                    "DO $$ BEGIN RAISE NOTICE 'hi'; END $$; DROP TABLE a, b"
                )]
                fn mixed_confirmations_are_blocked(#[case] sql: &str) {
                    let result = evaluate_multi_statement(sql);

                    assert!(matches!(result, MultiStatementDecision::Block { .. }));
                }

                #[rstest]
                #[case::unknown_risk(
                    "COPY users FROM '/tmp/a.csv'; CALL refresh()",
                    RiskLevel::Low,
                    AcknowledgeReason::UnknownRisk,
                    "COPY"
                )]
                #[case::target_name_unavailable(
                    "DROP TABLE a, b; TRUNCATE c, d",
                    RiskLevel::High,
                    AcknowledgeReason::TargetNameUnavailable,
                    "DROP"
                )]
                fn same_reason_acknowledgments_aggregate_with_first_label(
                    #[case] sql: &str,
                    #[case] expected_risk: RiskLevel,
                    #[case] expected_reason: AcknowledgeReason,
                    #[case] expected_label: &str,
                ) {
                    let result = evaluate_multi_statement(sql);

                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, expected_risk);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::Acknowledge {
                                    ref reason,
                                    ref label,
                                } if *reason == expected_reason && label == expected_label
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn drop_multiple_targets_requires_acknowledgment() {
                    let result = evaluate_multi_statement("DROP TABLE a, b");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::High);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::Acknowledge {
                                    reason: AcknowledgeReason::TargetNameUnavailable,
                                    ..
                                }
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }
            }

            mod immediate_execution {
                use super::*;

                #[test]
                fn insert_then_select_returns_immediate() {
                    let result = evaluate_multi_statement("INSERT INTO users VALUES (1); SELECT 1");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(risk.confirmation, ConfirmationType::Immediate));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn drop_index_returns_low_immediate_for_postgres() {
                    let result = evaluate_multi_statement("DROP INDEX my_index");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(risk.confirmation, ConfirmationType::Immediate));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn drop_owned_by_returns_low_immediate() {
                    let result = evaluate_multi_statement("DROP OWNED BY role");
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(matches!(risk.confirmation, ConfirmationType::Immediate));
                        }
                        _ => panic!("expected Allow"),
                    }
                }
            }

            mod sqlite_confirmation {
                use super::*;

                #[test]
                fn sqlite_multiple_high_drops_are_blocked() {
                    let result = evaluate_multi_statement_for_database(
                        DatabaseType::SQLite,
                        "DROP INDEX my_index; DROP VIEW my_view",
                    );
                    assert!(matches!(
                        result,
                        MultiStatementDecision::Block { reason }
                            if reason == "Statements require different confirmations; run them separately"
                    ));
                }

                #[test]
                fn sqlite_drop_index_requires_table_name_input() {
                    let result = evaluate_multi_statement_for_database(
                        DatabaseType::SQLite,
                        "DROP INDEX IF EXISTS my_index",
                    );
                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::High);
                            assert!(!risk.read_only_allowed);
                            assert!(matches!(
                                risk.confirmation,
                                ConfirmationType::TableNameInput { ref target, .. } if target == "my_index"
                            ));
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn sqlite_safe_pragma_is_read_only_allowed() {
                    let result = evaluate_multi_statement_for_database(
                        DatabaseType::SQLite,
                        "PRAGMA table_info(t)",
                    );

                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::Low);
                            assert!(risk.read_only_allowed);
                        }
                        _ => panic!("expected Allow"),
                    }
                }

                #[test]
                fn sqlite_dangerous_pragma_blocks_read_only() {
                    let result = evaluate_multi_statement_for_database(
                        DatabaseType::SQLite,
                        "PRAGMA foreign_keys = OFF",
                    );

                    match result {
                        MultiStatementDecision::Allow { risk, .. } => {
                            assert_eq!(risk.risk_level, RiskLevel::High);
                            assert!(!risk.read_only_allowed);
                        }
                        _ => panic!("expected Allow"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod mysql_tests {
    use crate::domain::mysql_sql::mysql_statement_is_schema_modifying;

    use super::*;
    use rstest::rstest;

    fn mysql(sql: &str) -> MultiStatementDecision {
        evaluate_multi_statement_for_database_with_context(DatabaseType::MySQL, Some("app"), sql)
    }

    #[test]
    fn max_risk_uses_destructive_confirmation() {
        let decision = mysql(
            r#"SELECT 'a; b', "quoted; identifier", `back;tick` /* block ; comment */;
                UPDATE items SET value = 1"#,
        );
        match decision {
            MultiStatementDecision::Allow { risk, statements } => {
                assert_eq!(statements.len(), 2);
                assert_eq!(risk.risk_level, RiskLevel::High);
                assert_eq!(
                    risk.confirmation,
                    ConfirmationType::TableNameInput {
                        target: "items".to_string(),
                        label: "UPDATE (no WHERE)",
                    }
                );
                assert!(!risk.read_only_allowed);
            }
            MultiStatementDecision::Block { reason } => panic!("unexpected block: {reason}"),
        }
    }

    #[test]
    fn multiple_destructive_targets_are_blocked() {
        assert!(matches!(
            mysql("DROP TABLE a; DROP TABLE b"),
            MultiStatementDecision::Block { reason }
                if reason == "MySQL statements require separate destructive confirmations"
        ));
    }

    #[test]
    fn confirmation_target_preserves_input_case() {
        let MultiStatementDecision::Allow { risk, .. } =
            mysql("UPDATE CustomerOrders SET value = 1")
        else {
            panic!("unexpected block");
        };
        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { ref target, .. } if target == "CustomerOrders"
        ));
    }

    #[test]
    fn confirmation_preserves_utf8_target() {
        let MultiStatementDecision::Allow { risk, .. } = mysql("UPDATE café SET value = 1") else {
            panic!("expected Allow");
        };

        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { ref target, .. } if target == "café"
        ));
    }

    #[test]
    fn qualified_confirmation_preserves_utf8_target() {
        let MultiStatementDecision::Allow { risk, .. } =
            evaluate_multi_statement_for_database_with_context(
                DatabaseType::MySQL,
                Some("äpp"),
                "UPDATE äpp.éléments SET value = 1",
            )
        else {
            panic!("expected Allow");
        };

        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { ref target, .. } if target == "éléments"
        ));
    }

    #[test]
    fn aligns_supported_mysql_ddl_risk_and_schema_classification() {
        let cases = [
            (
                "RENAME TABLE items TO archived_items",
                MySqlStatementKind::RenameTable,
                RiskLevel::Medium,
                "RENAME TABLE",
            ),
            (
                "CREATE OR REPLACE VIEW item_view AS SELECT 1",
                MySqlStatementKind::CreateView,
                RiskLevel::Low,
                "CREATE VIEW",
            ),
            (
                "ALTER VIEW item_view AS SELECT 1",
                MySqlStatementKind::AlterView,
                RiskLevel::Medium,
                "ALTER VIEW",
            ),
            (
                "CREATE FULLTEXT INDEX item_text ON items (body)",
                MySqlStatementKind::CreateIndex,
                RiskLevel::Low,
                "CREATE INDEX",
            ),
        ];

        for (sql, expected_kind, expected_risk, expected_label) in cases {
            let statement = classify_mysql_statement(sql).expect(sql);
            assert_eq!(statement.kind(), &expected_kind, "{sql}");
            assert_eq!(
                mysql_statement_label(statement.kind()),
                expected_label,
                "{sql}"
            );
            assert!(
                mysql_statement_is_schema_modifying(statement.kind()),
                "{sql}"
            );
            assert_eq!(
                mysql_statement_risk(&statement).risk_level,
                expected_risk,
                "{sql}"
            );
        }
    }

    #[rstest]
    #[case::add_column("ALTER TABLE items ADD COLUMN value INT", "items")]
    #[case::table_named_comment("ALTER TABLE comment ADD COLUMN value INT", "comment")]
    #[case::table_named_repair("ALTER TABLE repair ADD COLUMN value INT", "repair")]
    #[case::table_named_secondary_load(
        "ALTER TABLE secondary_load ADD COLUMN value INT",
        "secondary_load"
    )]
    #[case::table_named_secondary_unload(
        "ALTER TABLE secondary_unload ADD COLUMN value INT",
        "secondary_unload"
    )]
    #[case::table_option("ALTER TABLE items AVG_ROW_LENGTH=100", "items")]
    #[case::no_op("ALTER TABLE items", "items")]
    #[case::tablespace("ALTER TABLE items TABLESPACE ts", "items")]
    #[case::check_partition("ALTER TABLE items CHECK PARTITION p0", "items")]
    #[case::drop_column("ALTER TABLE items DROP COLUMN value", "items")]
    #[case::drop_partition("ALTER TABLE items DROP PARTITION p0", "items")]
    #[case::truncate_partition("ALTER TABLE items TRUNCATE PARTITION p0", "items")]
    fn alter_table_requires_table_name_confirmation(#[case] sql: &str, #[case] target: &str) {
        let MultiStatementDecision::Allow { risk, .. } = mysql(sql) else {
            panic!("expected Allow: {sql}");
        };

        assert_eq!(risk.risk_level, RiskLevel::High);
        assert!(!risk.read_only_allowed);
        assert_eq!(
            risk.confirmation,
            ConfirmationType::TableNameInput {
                target: target.to_string(),
                label: "ALTER TABLE",
            }
        );
    }

    #[test]
    fn replace_has_destructive_risk_mapping() {
        let statement = classify_mysql_statement("REPLACE INTO items VALUES (1)").unwrap();
        let risk = mysql_statement_risk(&statement);
        assert_eq!(risk.risk_level, RiskLevel::High);
        assert!(!risk.read_only_allowed);
        assert!(matches!(
            risk.confirmation,
            ConfirmationType::TableNameInput { ref target, .. } if target == "items"
        ));
    }

    #[test]
    fn read_only_allows_only_side_effect_free_mysql_reads() {
        for sql in [
            "SELECT 1",
            "TABLE items",
            "SHOW TABLES",
            "DESCRIBE items",
            "WITH rows AS (SELECT 1) SELECT * FROM rows",
            "WITH RECURSIVE rows AS (SELECT 1) SELECT * FROM rows",
            "SELECT LAST_INSERT_ID()",
        ] {
            let MultiStatementDecision::Allow { risk, .. } = mysql(sql) else {
                panic!("{sql}");
            };
            assert!(risk.read_only_allowed, "{sql}");
        }

        for sql in [
            "SELECT * FROM items FOR UPDATE",
            "SELECT * FROM items FOR SHARE",
            "SELECT * FROM items LOCK IN SHARE MODE",
            "SELECT @value := value FROM items",
            "SELECT GET_LOCK('sabiql', 0)",
            "SELECT RELEASE_LOCK('sabiql')",
            "SELECT RELEASE_ALL_LOCKS()",
            "SELECT `GET_LOCK`('sabiql', 0)",
            "SELECT `RELEASE_LOCK`('sabiql')",
            "SELECT `RELEASE_ALL_LOCKS`()",
            "SELECT LAST_INSERT_ID(42)",
            "SELECT `LAST_INSERT_ID`(42)",
            "/*!80000 SELECT 1 */",
        ] {
            let MultiStatementDecision::Allow { risk, .. } = mysql(sql) else {
                panic!("{sql}");
            };
            assert!(!risk.read_only_allowed, "{sql}");
        }
    }

    #[test]
    fn explain_analyze_target_rejects_side_effects() {
        for sql in [
            "UPDATE items SET value = 1",
            "SELECT * FROM items FOR UPDATE",
            "SELECT * FROM items INTO OUTFILE '/tmp/items'",
            "SELECT id INTO DUMPFILE '/tmp/items' FROM items",
            "SELECT id INTO @value FROM items",
            "TABLE items INTO OUTFILE '/tmp/items'",
            "WITH rows AS (SELECT 1) SELECT * INTO OUTFILE '/tmp/items' FROM rows",
            "SHOW TABLES",
            "DESCRIBE items",
            "SELECT 1; SELECT 2",
            "SELECT 1\nsystem echo unsafe",
            "SELECT 1\n\\! echo unsafe",
            "SELECT 'unfinished",
            "SELECT 1 /* unfinished",
            "MERGE INTO items USING source ON items.id = source.id",
            "REPLACE INTO items VALUES (1)",
        ] {
            assert!(
                evaluate_mysql_explain_analyze_target(sql).is_none(),
                "{sql}"
            );
        }
        for (sql, label) in [("SELECT 1", "SELECT"), ("TABLE items", "TABLE")] {
            let risk = evaluate_mysql_explain_analyze_target(sql).expect(sql);
            assert_eq!(risk.risk_level, RiskLevel::Low);
            assert!(risk.read_only_allowed);
            assert_eq!(
                risk.confirmation,
                ConfirmationType::Acknowledge {
                    reason: AcknowledgeReason::AnalyzeExecution,
                    label: label.to_string(),
                }
            );
        }
    }
}
