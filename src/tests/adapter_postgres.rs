//! Integration tests for PostgresAdapter (Tier 2).
//!
//! All tests require a running PostgreSQL instance and are marked `#[ignore]`.
//! Start one with `docker compose up -d --wait`, then run:
//! `cargo nextest run -p sabiql --run-ignored ignored-only -E 'test(tests::adapter_postgres)'`
//!
//! DSN is read from `SABIQL_TEST_DSN` env var.
//! Default: `postgres://dev:dev@localhost:5433/testdb` (matches compose.yml)
//! The database user must be able to create and drop schemas.

use sabiql_app::ports::outbound::AccessMode;
use sabiql_infra::adapters::PostgresAdapter;

use crate::tests::harness::postgres::{
    postgres_bad_dsn, postgres_integration_dsn, with_postgres_test_db,
};

mod metadata_fetch {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn fetch_metadata_returns_schemas() {
        with_postgres_test_db(|db| {
            Box::pin(async move {
                let metadata = db
                    .adapter()
                    .fetch_metadata(db.dsn())
                    .await
                    .map_err(|err| err.to_string())?;

                if !metadata.schemas.iter().any(|s| s.name == db.schema()) {
                    return Err(format!(
                        "expected fixture schema '{}' in metadata",
                        db.schema()
                    ));
                }
                if !metadata
                    .table_summaries
                    .iter()
                    .any(|table| table.schema == db.schema() && table.name == db.table())
                {
                    return Err(format!(
                        "expected fixture table '{}.{}' in metadata",
                        db.schema(),
                        db.table()
                    ));
                }
                Ok(())
            })
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn fetch_table_detail_returns_columns() {
        with_postgres_test_db(|db| {
            Box::pin(async move {
                let detail = db
                    .adapter()
                    .fetch_table_detail(db.dsn(), db.schema(), db.table())
                    .await
                    .map_err(|err| err.to_string())?;

                if detail.columns.is_empty() {
                    return Err("expected at least one column for fixture table".to_string());
                }
                Ok(())
            })
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn fetch_table_detail_returns_full_trigger_definition() {
        with_postgres_test_db(|db| {
            Box::pin(async move {
                let schema = db.schema();
                let table = db.table();
                let sql = format!(
                    "CREATE FUNCTION {schema}.audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END; $$;
                     CREATE TRIGGER audit_changes BEFORE UPDATE OF name ON {schema}.{table}
                     FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name)
                     EXECUTE FUNCTION {schema}.audit();"
                );
                db.adapter()
                    .execute_adhoc(db.dsn(), &sql, AccessMode::ReadWrite)
                    .await
                    .map_err(|err| err.to_string())?;
                let detail = db.adapter()
                    .fetch_table_detail(db.dsn(), schema, table)
                    .await
                    .map_err(|err| err.to_string())?;
                let [trigger] = detail.triggers.as_slice() else {
                    return Err(format!("expected one trigger, got {:?}", detail.triggers));
                };
                let expected = format!(
                    "CREATE TRIGGER audit_changes BEFORE UPDATE OF name ON {schema}.{table} FOR EACH ROW WHEN ((old.name IS DISTINCT FROM new.name)) EXECUTE FUNCTION {schema}.audit()"
                );
                if trigger.name != "audit_changes" || trigger.definition != expected {
                    return Err(format!("unexpected PostgreSQL trigger: {trigger:?}"));
                }
                Ok(())
            })
        })
        .await;
    }
}

mod query_execution {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn execute_preview_returns_columns() {
        with_postgres_test_db(|db| {
            Box::pin(async move {
                let result = db
                    .adapter()
                    .execute_preview(db.dsn(), db.schema(), db.table(), 10, 0)
                    .await
                    .map_err(|err| err.to_string())?;

                if result.columns.is_empty() {
                    return Err("expected columns for fixture table preview".to_string());
                }
                Ok(())
            })
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn execute_adhoc_select_returns_query_result() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let result = adapter
            .execute_adhoc(&dsn, "SELECT 1 AS value", AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["value"]);
        assert_eq!(result.data_row_count(), 1);
        assert_eq!(result.display_row_at(0), Some(vec!["1".to_string()]));
    }
}

mod multi_statement_boundaries {
    use super::*;
    use sabiql_domain::CommandTag;

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn returns_last_result_set() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let result = adapter
            .execute_adhoc(
                &dsn,
                "SELECT 1 AS a; SELECT 2 AS b, 3 AS c",
                AccessMode::ReadWrite,
            )
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["b", "c"]);
        assert_eq!(
            result.display_row_at(0),
            Some(vec!["2".to_string(), "3".to_string()])
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn data_rows_identical_to_header_are_preserved() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let sql = "SELECT 1 AS id, 'Alice' AS name; \
                   SELECT 'id' AS id, 'name' AS name";
        let result = adapter
            .execute_adhoc(&dsn, sql, AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["id", "name"]);
        assert_eq!(
            result.display_row_at(0),
            Some(vec!["id".to_string(), "name".to_string()])
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn empty_leading_result_set_returns_last() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let sql = "SELECT 1 AS a WHERE false; SELECT 2 AS b";
        let result = adapter
            .execute_adhoc(&dsn, sql, AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["b"]);
        assert_eq!(result.display_row_at(0), Some(vec!["2".to_string()]));
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn empty_trailing_result_set_returns_zero_rows() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let sql = "SELECT 1 AS a; SELECT 2 AS b WHERE false";
        let result = adapter
            .execute_adhoc(&dsn, sql, AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["b"]);
        assert_eq!(result.data_row_count(), 0);
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn statements_share_one_session_and_transaction() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        // Temp tables are session-local: this only works if all
        // statements run in a single psql invocation.
        let sql = "CREATE TEMP TABLE boundary_probe(v int); \
                   INSERT INTO boundary_probe VALUES (7); \
                   SELECT v FROM boundary_probe";
        let result = adapter
            .execute_adhoc(&dsn, sql, AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["v"]);
        assert_eq!(result.display_row_at(0), Some(vec!["7".to_string()]));
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn write_only_statements_report_aggregate_tag() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_integration_dsn();

        let sql = "CREATE TEMP TABLE tag_probe(v int); \
                   INSERT INTO tag_probe VALUES (1), (2)";
        let result = adapter
            .execute_adhoc(&dsn, sql, AccessMode::ReadWrite)
            .await
            .unwrap();

        assert_eq!(result.data_row_count(), 0);
        assert_eq!(
            result.command_tag,
            Some(CommandTag::Create("TABLE".to_string()))
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn committed_prefix_drives_refresh_after_a_later_server_error() {
        use sabiql_app::ports::outbound::DbOperationError;
        use sabiql_domain::RefreshScope;

        with_postgres_test_db(|db| {
            Box::pin(async move {
                let relation = format!("{}.committed_probe", db.schema());
                for (statements, expected) in [
                    (format!("CREATE TABLE {relation}(v int); SELECT 1; COMMIT"), RefreshScope::Metadata),
                    (format!("INSERT INTO {relation} VALUES (7); SELECT 1; COMMIT"), RefreshScope::Data),
                    (format!("WITH changed AS (INSERT INTO {relation} VALUES (10) RETURNING v) SELECT FROM changed; COMMIT"), RefreshScope::Data),
                    (r#"WITH x AS (SELECT 1 AS n) SELECT 'UPDATE 1' AS "CREATE TABLE" FROM x; COMMIT"#.into(), RefreshScope::None),
                    (format!("COMMIT; BEGIN; INSERT INTO {relation} VALUES (8)"), RefreshScope::None),
                    (format!("SAVEPOINT before_insert; INSERT INTO {relation} VALUES (9); ROLLBACK TO before_insert; COMMIT"), RefreshScope::None),
                ] {
                    let error = db.adapter().execute_adhoc(db.dsn(), &format!("{statements}; SELECT 1/0"), AccessMode::ReadWrite)
                        .await.unwrap_err();
                    let scope = match error {
                        DbOperationError::QueryFailedAfterChange { refresh_scope, .. } => refresh_scope,
                        DbOperationError::QueryFailed(_) => RefreshScope::None,
                        other => return Err(other.to_string()),
                    };
                    if scope != expected {
                        return Err(format!("expected {expected:?} for {statements}, got {scope:?}"));
                    }
                }
                let rows = db.adapter().execute_adhoc(db.dsn(), &format!("SELECT v FROM {relation} ORDER BY v"), AccessMode::ReadOnly)
                    .await.map_err(|err| err.to_string())?;
                if rows.data_row_count() != 2 || rows.display_row_at(0) != Some(vec!["7".into()]) || rows.display_row_at(1) != Some(vec!["10".into()]) {
                    return Err("expected only the two committed inserts to survive".into());
                }
                Ok(())
            })
        }).await;
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn error_in_later_statement_rolls_back_earlier_writes() {
        with_postgres_test_db(|db| {
            Box::pin(async move {
                let failing = format!(
                    "CREATE TABLE \"{}\".boundary_rollback_probe(v int); SELECT no_such_column",
                    db.schema()
                );
                let result = db
                    .adapter()
                    .execute_adhoc(db.dsn(), &failing, AccessMode::ReadWrite)
                    .await;
                if result.is_ok() {
                    return Err("expected mid-script error".to_string());
                }

                let check = db
                    .adapter()
                    .execute_adhoc(
                        db.dsn(),
                        &format!(
                            "SELECT to_regclass('{}.boundary_rollback_probe') IS NULL AS rolled_back",
                            db.schema()
                        ),
                        AccessMode::ReadWrite,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                if check.display_row_at(0) != Some(vec!["t".to_string()]) {
                    return Err(format!(
                        "expected rollback marker, got {:?}",
                        check.display_row_at(0)
                    ));
                }
                Ok(())
            })
        })
        .await;
    }
}

mod error_paths {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn bad_dsn_returns_connection_or_query_error() {
        let adapter = PostgresAdapter::new();

        let result = adapter.fetch_metadata(&postgres_bad_dsn()).await;

        assert!(result.is_err(), "Expected error for bad DSN");
    }
}
