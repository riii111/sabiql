use crate::domain::CommandTag;
use crate::domain::postgres_sql::{has_select_into, split_statements as split_sql_statements};

use super::super::super::PostgresAdapter;

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub(in crate::adapters::postgres) enum ParseCommandTagError {
    #[error("empty command tag")]
    Empty,
    #[error("invalid command tag: {input}")]
    Invalid { input: String },
}

impl PostgresAdapter {
    fn parse_command_tag_str(tag: &str) -> Result<CommandTag, ParseCommandTagError> {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return Err(ParseCommandTagError::Empty);
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        let invalid = || ParseCommandTagError::Invalid {
            input: tag.to_string(),
        };

        match parts[0] {
            "SELECT" => {
                let n = parts
                    .get(1)
                    .ok_or_else(&invalid)?
                    .parse::<u64>()
                    .map_err(|_| invalid())?;
                Ok(CommandTag::Select(n))
            }
            "INSERT" => {
                // INSERT oid count — count is at index 2
                let n = parts
                    .get(2)
                    .ok_or_else(&invalid)?
                    .parse::<u64>()
                    .map_err(|_| invalid())?;
                Ok(CommandTag::Insert(n))
            }
            "UPDATE" => {
                let n = parts
                    .get(1)
                    .ok_or_else(&invalid)?
                    .parse::<u64>()
                    .map_err(|_| invalid())?;
                Ok(CommandTag::Update(n))
            }
            "DELETE" => {
                let n = parts
                    .get(1)
                    .ok_or_else(&invalid)?
                    .parse::<u64>()
                    .map_err(|_| invalid())?;
                Ok(CommandTag::Delete(n))
            }
            "CREATE" => {
                let obj = parts.get(1).ok_or_else(&invalid)?;
                Ok(CommandTag::Create(obj.to_string()))
            }
            "DROP" => {
                let obj = parts.get(1).ok_or_else(&invalid)?;
                Ok(CommandTag::Drop(obj.to_string()))
            }
            "ALTER" => {
                let obj = parts.get(1).ok_or_else(&invalid)?;
                Ok(CommandTag::Alter(obj.to_string()))
            }
            "TRUNCATE" => Ok(CommandTag::Truncate),
            "BEGIN" => Ok(CommandTag::Begin),
            "COMMIT" => Ok(CommandTag::Commit),
            "ROLLBACK" => Ok(CommandTag::Rollback),
            _ => Ok(CommandTag::Other(trimmed.to_string())),
        }
    }

    pub(in crate::adapters::postgres) fn parse_command_tag(
        stdout: &str,
    ) -> Result<CommandTag, ParseCommandTagError> {
        stdout
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .ok_or(ParseCommandTagError::Empty)
            .and_then(Self::parse_command_tag_str)
    }

    fn is_known_tcl_tag(s: &str) -> bool {
        matches!(
            s.split_whitespace().next().unwrap_or(""),
            "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE"
        ) || s == "START TRANSACTION"
    }

    pub(in crate::adapters::postgres) fn is_command_tags_only(block: &str) -> bool {
        Self::parse_all_tags(block).is_some()
    }

    fn parse_all_tags(stdout: &str) -> Option<Vec<CommandTag>> {
        let mut tags = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let tag = Self::parse_command_tag_str(trimmed).ok()?;
            if let CommandTag::Other(ref raw) = tag
                && !Self::is_known_tcl_tag(raw)
            {
                return None;
            }
            tags.push(tag);
        }
        if tags.is_empty() {
            return None;
        }
        Some(tags)
    }

    fn discard_rolled_back(tags: &[CommandTag]) -> Vec<CommandTag> {
        let mut effective: Vec<CommandTag> = Vec::new();
        let mut frames: Vec<Vec<CommandTag>> = Vec::new();

        for tag in tags {
            match tag {
                CommandTag::Begin => {
                    frames.push(Vec::new());
                }
                CommandTag::Other(raw) if raw == "START TRANSACTION" => {
                    frames.push(Vec::new());
                }
                CommandTag::Other(raw) if raw == "SAVEPOINT" || raw.starts_with("SAVEPOINT ") => {
                    frames.push(Vec::new());
                }
                CommandTag::Other(raw) if raw == "RELEASE" || raw.starts_with("RELEASE ") => {
                    // Only merge a savepoint frame (depth > 1).
                    // At depth <= 1 the savepoint was already popped by ROLLBACK.
                    if frames.len() > 1
                        && let Some(inner) = frames.pop()
                    {
                        if let Some(parent) = frames.last_mut() {
                            parent.extend(inner);
                        } else {
                            effective.extend(inner);
                        }
                    }
                }
                CommandTag::Rollback => {
                    if frames.len() > 1 {
                        frames.pop();
                    } else {
                        frames.clear();
                    }
                }
                CommandTag::Commit => {
                    for frame in frames.drain(..) {
                        effective.extend(frame);
                    }
                }
                _ => {
                    if let Some(frame) = frames.last_mut() {
                        frame.push(tag.clone());
                    } else {
                        effective.push(tag.clone());
                    }
                }
            }
        }

        // Unclosed transaction: treat remaining frames as effective
        for frame in frames.drain(..) {
            effective.extend(frame);
        }

        effective
    }

    // -- CTAS / SELECT INTO correction (newspaper style: high→low) --

    pub(in crate::adapters::postgres) fn parse_aggregate_command_tag(
        stdout: &str,
        sql: &str,
    ) -> Option<CommandTag> {
        ResolvedTags::resolve(stdout, sql)?.aggregate()
    }

    fn correct_ctas_tags(sql: &str, tags: Vec<CommandTag>) -> Vec<CommandTag> {
        let stmts = split_sql_statements(sql);
        if stmts.len() != tags.len() {
            return tags;
        }
        tags.into_iter()
            .zip(stmts.iter())
            .map(|(tag, stmt)| {
                if !matches!(tag, CommandTag::Select(_)) {
                    return tag;
                }
                Self::detect_create_as_kind(stmt)
                    .or_else(|| Self::detect_select_into_kind(stmt))
                    .unwrap_or(tag)
            })
            .collect()
    }

    fn detect_create_as_kind(stmt: &str) -> Option<CommandTag> {
        let lower = stmt.trim().to_ascii_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        if words.first() != Some(&"create") {
            return None;
        }
        let mut idx = 1;
        while idx < words.len() && matches!(words[idx], "temp" | "temporary" | "unlogged") {
            idx += 1;
        }
        if idx < words.len() && words[idx] == "table" {
            return Some(CommandTag::Create("TABLE".to_string()));
        }
        if idx < words.len() && words[idx] == "materialized" && words.get(idx + 1) == Some(&"view")
        {
            return Some(CommandTag::Create("MATERIALIZED VIEW".to_string()));
        }
        None
    }

    fn detect_select_into_kind(stmt: &str) -> Option<CommandTag> {
        let lower = stmt.trim().to_ascii_lowercase();
        let first = lower.split_whitespace().next()?;
        if !matches!(first, "select" | "with") {
            return None;
        }
        has_select_into(&lower).then(|| CommandTag::Create("TABLE".to_string()))
    }
}

#[cfg_attr(test, derive(Debug))]
struct ResolvedTags {
    all: Vec<CommandTag>,
    effective: Vec<CommandTag>,
}

impl ResolvedTags {
    fn resolve(stdout: &str, sql: &str) -> Option<Self> {
        let parsed = PostgresAdapter::parse_all_tags(stdout)?;
        let corrected = PostgresAdapter::correct_ctas_tags(sql, parsed);
        let effective = PostgresAdapter::discard_rolled_back(&corrected);
        Some(Self {
            all: corrected,
            effective,
        })
    }

    fn aggregate(&self) -> Option<CommandTag> {
        if let Some(tag) = self.effective.iter().find(|t| t.is_schema_modifying()) {
            return Some(tag.clone());
        }

        if let Some(tag) = self.effective.iter().rev().find(|t| t.needs_refresh()) {
            return Some(tag.clone());
        }

        if self.all.iter().any(CommandTag::needs_refresh) {
            return Some(CommandTag::Rollback);
        }

        self.all.last().cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::ParseCommandTagError;
    use crate::adapters::postgres::PostgresAdapter;
    use crate::domain::CommandTag;

    mod detect_create_as_kind {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case::basic("CREATE TABLE t AS SELECT 1", "TABLE")]
        #[case::temp("CREATE TEMP TABLE t AS SELECT 1", "TABLE")]
        #[case::temporary("CREATE TEMPORARY TABLE t AS SELECT 1", "TABLE")]
        #[case::unlogged("CREATE UNLOGGED TABLE t AS SELECT 1", "TABLE")]
        #[case::lowercase("create table t as select 1", "TABLE")]
        #[case::materialized_view("CREATE MATERIALIZED VIEW v AS SELECT 1", "MATERIALIZED VIEW")]
        fn create_as_returns_correct_tag(#[case] stmt: &str, #[case] object: &str) {
            assert_eq!(
                PostgresAdapter::detect_create_as_kind(stmt),
                Some(CommandTag::Create(object.to_string()))
            );
        }

        #[rstest]
        #[case::create_view("CREATE VIEW v AS SELECT 1")]
        #[case::plain_select("SELECT * FROM users")]
        fn non_ctas_returns_none(#[case] stmt: &str) {
            assert_eq!(PostgresAdapter::detect_create_as_kind(stmt), None);
        }
    }

    mod detect_select_into_kind {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case::basic("SELECT * INTO t FROM users")]
        #[case::with_columns("SELECT id, name INTO t FROM users")]
        #[case::with_cte("WITH cte AS (SELECT 1) SELECT * INTO t FROM cte")]
        fn select_into_returns_create_table(#[case] stmt: &str) {
            assert_eq!(
                PostgresAdapter::detect_select_into_kind(stmt),
                Some(CommandTag::Create("TABLE".to_string()))
            );
        }

        #[rstest]
        #[case::plain_select("SELECT * FROM users")]
        #[case::insert_into("INSERT INTO users VALUES (1)")]
        #[case::create_table("CREATE TABLE t AS SELECT 1")]
        fn non_select_into_returns_none(#[case] stmt: &str) {
            assert_eq!(PostgresAdapter::detect_select_into_kind(stmt), None);
        }

        #[rstest]
        #[case::double_quotes(r#"SELECT "into" FROM t"#)]
        #[case::dollar_quote("SELECT $$into$$ FROM t")]
        #[case::tagged_dollar_quote("SELECT $x$into$x$ FROM t")]
        #[case::line_comment("SELECT 1 -- into\nFROM t")]
        #[case::block_comment("SELECT /* into */ 1 FROM t")]
        #[case::single_quote("SELECT 'into' FROM t")]
        fn quoted_into_returns_none(#[case] stmt: &str) {
            assert_eq!(PostgresAdapter::detect_select_into_kind(stmt), None);
        }
    }

    mod command_tag_parsing {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case("SELECT 5", CommandTag::Select(5))]
        #[case("SELECT 0", CommandTag::Select(0))]
        #[case("INSERT 0 3", CommandTag::Insert(3))]
        #[case("INSERT 0 0", CommandTag::Insert(0))]
        #[case("UPDATE 5", CommandTag::Update(5))]
        #[case("UPDATE 0", CommandTag::Update(0))]
        #[case("DELETE 10", CommandTag::Delete(10))]
        #[case("DELETE 0", CommandTag::Delete(0))]
        #[case("CREATE TABLE", CommandTag::Create("TABLE".to_string()))]
        #[case("CREATE INDEX", CommandTag::Create("INDEX".to_string()))]
        #[case("DROP TABLE", CommandTag::Drop("TABLE".to_string()))]
        #[case("DROP INDEX", CommandTag::Drop("INDEX".to_string()))]
        #[case("ALTER TABLE", CommandTag::Alter("TABLE".to_string()))]
        #[case("TRUNCATE TABLE", CommandTag::Truncate)]
        #[case("BEGIN", CommandTag::Begin)]
        #[case("COMMIT", CommandTag::Commit)]
        #[case("ROLLBACK", CommandTag::Rollback)]
        fn parse_known_tags(#[case] input: &str, #[case] expected: CommandTag) {
            assert_eq!(PostgresAdapter::parse_command_tag(input), Ok(expected));
        }

        #[rstest]
        #[case("")]
        #[case("   ")]
        fn empty_or_whitespace_returns_empty_error(#[case] input: &str) {
            assert!(matches!(
                PostgresAdapter::parse_command_tag(input),
                Err(ParseCommandTagError::Empty)
            ));
        }

        #[rstest]
        #[case("SELECT abc")]
        #[case("INSERT 0")]
        #[case("INSERT 0 abc")]
        #[case("UPDATE")]
        #[case("DELETE")]
        fn malformed_count_returns_invalid_error(#[case] input: &str) {
            assert!(matches!(
                PostgresAdapter::parse_command_tag(input),
                Err(ParseCommandTagError::Invalid { .. })
            ));
        }

        #[test]
        fn unknown_command_returns_other() {
            assert_eq!(
                PostgresAdapter::parse_command_tag("VACUUM"),
                Ok(CommandTag::Other("VACUUM".to_string()))
            );
        }

        #[test]
        fn parse_last_nonempty_line_after_notice() {
            let stdout = "NOTICE:  table \"foo\" does not exist, skipping\nDROP TABLE\n";
            assert_eq!(
                PostgresAdapter::parse_command_tag(stdout),
                Ok(CommandTag::Drop("TABLE".to_string()))
            );
        }

        #[test]
        fn parse_skips_trailing_empty_lines() {
            let stdout = "INSERT 0 7\n\n  \n";
            assert_eq!(
                PostgresAdapter::parse_command_tag(stdout),
                Ok(CommandTag::Insert(7))
            );
        }
    }

    mod is_known_tcl_tag {
        use super::*;

        #[test]
        fn recognizes_begin_commit_rollback() {
            assert!(PostgresAdapter::is_known_tcl_tag("BEGIN"));
            assert!(PostgresAdapter::is_known_tcl_tag("COMMIT"));
            assert!(PostgresAdapter::is_known_tcl_tag("ROLLBACK"));
        }

        #[test]
        fn recognizes_savepoint_and_release() {
            assert!(PostgresAdapter::is_known_tcl_tag("SAVEPOINT"));
            assert!(PostgresAdapter::is_known_tcl_tag("RELEASE"));
        }

        #[test]
        fn recognizes_start_transaction() {
            assert!(PostgresAdapter::is_known_tcl_tag("START TRANSACTION"));
        }

        #[test]
        fn rejects_non_tcl() {
            assert!(!PostgresAdapter::is_known_tcl_tag("UPDATE 1"));
            assert!(!PostgresAdapter::is_known_tcl_tag("id,name"));
            assert!(!PostgresAdapter::is_known_tcl_tag("VACUUM"));
        }
    }

    mod is_command_tags_only {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case::single_dml("UPDATE 3")]
        #[case::ddl("CREATE TABLE")]
        #[case::txn_sequence("BEGIN\nUPDATE 1\nCOMMIT")]
        #[case::trailing_newline("INSERT 0 1\n")]
        fn tag_block_returns_true(#[case] block: &str) {
            assert!(PostgresAdapter::is_command_tags_only(block));
        }

        #[rstest]
        #[case::csv_with_rows("id,name\n1,Alice")]
        #[case::csv_header_only("id,name")]
        #[case::single_column_header("count")]
        #[case::empty("")]
        #[case::tag_then_csv("UPDATE 1\nid,name\n1,Alice")]
        fn result_set_or_empty_returns_false(#[case] block: &str) {
            assert!(!PostgresAdapter::is_command_tags_only(block));
        }
    }

    mod parse_all_tags {
        use super::*;

        #[test]
        fn single_dml_tags() {
            assert_eq!(
                PostgresAdapter::parse_all_tags("DELETE 3"),
                Some(vec![CommandTag::Delete(3)])
            );
        }

        #[test]
        fn single_ddl() {
            assert_eq!(
                PostgresAdapter::parse_all_tags("CREATE TABLE"),
                Some(vec![CommandTag::Create("TABLE".to_string())])
            );
        }

        #[test]
        fn multi_line_tags() {
            assert_eq!(
                PostgresAdapter::parse_all_tags("BEGIN\nUPDATE 1\nCOMMIT"),
                Some(vec![
                    CommandTag::Begin,
                    CommandTag::Update(1),
                    CommandTag::Commit,
                ])
            );
        }

        #[test]
        fn csv_input_returns_none() {
            assert_eq!(PostgresAdapter::parse_all_tags("id,name\n1,Alice"), None);
        }

        #[test]
        fn empty_string_returns_none() {
            assert_eq!(PostgresAdapter::parse_all_tags(""), None);
        }

        #[test]
        fn skips_empty_lines() {
            assert_eq!(
                PostgresAdapter::parse_all_tags("BEGIN\n\nUPDATE 1\n"),
                Some(vec![CommandTag::Begin, CommandTag::Update(1)])
            );
        }

        #[test]
        fn savepoint_line_is_accepted() {
            let result = PostgresAdapter::parse_all_tags("SAVEPOINT");
            assert!(result.is_some());
            assert_eq!(
                result.unwrap(),
                vec![CommandTag::Other("SAVEPOINT".to_string())]
            );
        }
    }

    mod discard_rolled_back {
        use super::*;
        use CommandTag::{Begin, Commit, Create, Delete, Insert, Rollback, Update};

        fn savepoint_tag() -> CommandTag {
            CommandTag::Other("SAVEPOINT".to_string())
        }
        fn release_tag() -> CommandTag {
            CommandTag::Other("RELEASE".to_string())
        }

        #[test]
        fn tcl_only() {
            let tags = vec![CommandTag::Begin, CommandTag::Commit];
            let effective = PostgresAdapter::discard_rolled_back(&tags);
            assert!(effective.is_empty());
        }

        #[test]
        fn release_after_rollback_does_not_leak_outer_frame() {
            // C2 regression: RELEASE after ROLLBACK must not pop the
            // transaction frame and leak its contents into effective.
            let tags = vec![
                CommandTag::Begin,
                CommandTag::Update(1),
                savepoint_tag(),
                CommandTag::Insert(1),
                CommandTag::Rollback,
                release_tag(),
                CommandTag::Rollback,
            ];
            let effective = PostgresAdapter::discard_rolled_back(&tags);
            assert!(effective.is_empty());
        }

        #[rstest::rstest]
        #[case::committed_txn(&[Begin, Update(1), Commit], &[Update(1)])]
        #[case::no_txn(&[Update(1)], &[Update(1)])]
        #[case::savepoint_release(
            &[Begin, Update(1), savepoint_tag(), Insert(1), release_tag(), Commit],
            &[Update(1), Insert(1)]
        )]
        #[case::partial_rollback(
            &[Begin, Update(1), savepoint_tag(), Insert(1), Rollback, Commit],
            &[Update(1)]
        )]
        #[case::unclosed_txn(&[Begin, Update(1)], &[Update(1)])]
        #[case::rollback_then_dml(
            &[Begin, Update(1), savepoint_tag(), Insert(1), Rollback, Delete(3), Commit],
            &[Update(1), Delete(3)]
        )]
        #[case::multiple_txns(
            &[Begin, Update(1), Commit, Begin, Insert(1), Commit],
            &[Update(1), Insert(1)]
        )]
        #[case::full_rollback_then_bare_dml(&[Begin, Update(1), Rollback, Delete(3)], &[Delete(3)])]
        fn keeps_changes_outside_rolled_back_frames(
            #[case] tags: &[CommandTag],
            #[case] expected: &[CommandTag],
        ) {
            assert_eq!(PostgresAdapter::discard_rolled_back(tags), expected);
        }

        #[rstest::rstest]
        #[case::full_rollback(&[Begin, Update(1), Rollback])]
        #[case::full_rollback_with_savepoint(
            &[Begin, savepoint_tag(), Create("TABLE".to_string()), Rollback, Commit]
        )]
        #[case::rollback_then_release_same_sp(
            &[Begin, savepoint_tag(), Insert(1), Rollback, release_tag(), Commit]
        )]
        fn rollbacks_discard_all_changes(#[case] tags: &[CommandTag]) {
            assert!(PostgresAdapter::discard_rolled_back(tags).is_empty());
        }
    }

    mod resolved_tags_aggregate {
        use super::super::ResolvedTags;
        use super::*;

        fn resolved(all: Vec<CommandTag>, effective: Vec<CommandTag>) -> ResolvedTags {
            ResolvedTags { all, effective }
        }

        #[test]
        fn last_needs_refresh() {
            let tags = vec![CommandTag::Insert(1), CommandTag::Update(2)];
            assert_eq!(
                resolved(tags.clone(), tags).aggregate(),
                Some(CommandTag::Update(2))
            );
        }

        #[test]
        fn effective_empty_with_modifying_returns_rollback() {
            let all = vec![
                CommandTag::Begin,
                CommandTag::Update(1),
                CommandTag::Rollback,
            ];
            assert_eq!(
                resolved(all, vec![]).aggregate(),
                Some(CommandTag::Rollback)
            );
        }

        #[test]
        fn tcl_only_returns_last_tag() {
            let all = vec![CommandTag::Begin, CommandTag::Commit];
            assert_eq!(resolved(all, vec![]).aggregate(), Some(CommandTag::Commit));
        }
    }

    mod parse_aggregate_command_tag {
        use super::*;

        #[test]
        fn committed_ddl_between_row_changes_requires_schema_refresh() {
            assert_eq!(
                PostgresAdapter::parse_aggregate_command_tag(
                    "BEGIN\nUPDATE 1\nCREATE TABLE\nDELETE 1\nCOMMIT",
                    "BEGIN; UPDATE t SET x=1; CREATE TABLE u (x int); DELETE FROM t; COMMIT",
                ),
                Some(CommandTag::Create("TABLE".to_string())),
            );
        }

        #[test]
        fn single_dml_stdout() {
            assert_eq!(
                PostgresAdapter::parse_aggregate_command_tag("DELETE 3", "DELETE FROM t"),
                Some(CommandTag::Delete(3))
            );
        }

        #[test]
        fn csv_stdout_returns_none() {
            assert_eq!(
                PostgresAdapter::parse_aggregate_command_tag("id,name", "SELECT * FROM t"),
                None
            );
        }

        #[test]
        fn single_line_select_passes_through() {
            assert_eq!(
                PostgresAdapter::parse_aggregate_command_tag("SELECT 5", "SELECT 1+4"),
                Some(CommandTag::Select(5))
            );
        }

        #[test]
        fn count_mismatch_fallback() {
            // 1 statement but 2 tags → skip correction, use last tag
            assert_eq!(
                PostgresAdapter::parse_aggregate_command_tag("SELECT 1\nSELECT 2", "SELECT 1"),
                Some(CommandTag::Select(2))
            );
        }

        #[rstest::rstest]
        #[case::committed_txn_with_update(
            "BEGIN\nUPDATE 1\nCOMMIT",
            "BEGIN; UPDATE t SET x=1; COMMIT"
        )]
        #[case::partial_rollback_keeps_outer_dml(
            "BEGIN\nUPDATE 1\nSAVEPOINT\nINSERT 0 1\nROLLBACK\nCOMMIT",
            "BEGIN; UPDATE t SET x=1; SAVEPOINT s; INSERT INTO t VALUES(1); ROLLBACK TO SAVEPOINT s; COMMIT"
        )]
        #[case::ctas_savepoint_rollback_with_outer_dml(
            "BEGIN\nSAVEPOINT\nSELECT 1\nROLLBACK\nUPDATE 1\nCOMMIT",
            "BEGIN; SAVEPOINT s; CREATE TABLE t AS SELECT 1; ROLLBACK TO SAVEPOINT s; UPDATE t SET x=1; COMMIT"
        )]
        fn reports_the_surviving_update(#[case] stdout: &str, #[case] sql: &str) {
            let tag = PostgresAdapter::parse_aggregate_command_tag(stdout, sql);

            assert_eq!(tag, Some(CommandTag::Update(1)));
        }

        #[rstest::rstest]
        #[case::rolled_back_txn("BEGIN\nUPDATE 1\nROLLBACK", "BEGIN; UPDATE t SET x=1; ROLLBACK")]
        #[case::ctas_savepoint_rollback_no_other_dml(
            "BEGIN\nSAVEPOINT\nSELECT 1\nROLLBACK\nCOMMIT",
            "BEGIN; SAVEPOINT s; CREATE TABLE t AS SELECT 1; ROLLBACK TO SAVEPOINT s; COMMIT"
        )]
        #[case::select_into_savepoint_rollback(
            "BEGIN\nSAVEPOINT\nSELECT 5\nROLLBACK\nCOMMIT",
            "BEGIN; SAVEPOINT s; SELECT * INTO t FROM u; ROLLBACK TO SAVEPOINT s; COMMIT"
        )]
        #[case::ctas_full_rollback(
            "BEGIN\nSELECT 1\nROLLBACK",
            "BEGIN; CREATE TABLE t AS SELECT 1; ROLLBACK"
        )]
        fn reports_rollback_when_no_change_survives(#[case] stdout: &str, #[case] sql: &str) {
            let tag = PostgresAdapter::parse_aggregate_command_tag(stdout, sql);

            assert_eq!(tag, Some(CommandTag::Rollback));
        }

        #[rstest::rstest]
        #[case::ctas_committed(
            "BEGIN\nSELECT 1\nCOMMIT",
            "BEGIN; CREATE TABLE t AS SELECT 1; COMMIT",
            "TABLE"
        )]
        #[case::single_ctas_no_txn("SELECT 1", "CREATE TABLE t AS SELECT 1", "TABLE")]
        #[case::create_temp_table_as("SELECT 1", "CREATE TEMP TABLE t AS SELECT 1", "TABLE")]
        #[case::create_materialized_view(
            "SELECT 1",
            "CREATE MATERIALIZED VIEW v AS SELECT 1",
            "MATERIALIZED VIEW"
        )]
        #[case::with_select_into(
            "SELECT 1",
            "WITH cte AS (SELECT 1) SELECT * INTO t FROM cte",
            "TABLE"
        )]
        #[case::ctas_then_delete_no_txn(
            "SELECT 1\nDELETE 1",
            "CREATE TABLE t AS SELECT 1; DELETE FROM users WHERE id = 1",
            "TABLE"
        )]
        #[case::select_into_then_delete_no_txn(
            "SELECT 5\nDELETE 1",
            "SELECT * INTO t FROM users; DELETE FROM users WHERE id = 1",
            "TABLE"
        )]
        fn reports_the_created_object_when_select_creates_it(
            #[case] stdout: &str,
            #[case] sql: &str,
            #[case] object: &str,
        ) {
            let tag = PostgresAdapter::parse_aggregate_command_tag(stdout, sql);

            assert_eq!(tag, Some(CommandTag::Create(object.to_string())));
        }
    }
}
