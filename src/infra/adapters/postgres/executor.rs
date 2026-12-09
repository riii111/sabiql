use crate::app::ports::outbound::{AccessMode, DbOperationError, PreviewPage};
use crate::domain::connection::PostgresEndpoint;
use crate::domain::{QueryResult, QuerySource, WriteExecutionResult};

use super::PostgresAdapter;
use crate::domain::connection::postgres_conninfo;

impl PostgresAdapter {
    pub async fn execute_preview(
        &self,
        endpoint: &PostgresEndpoint,
        schema: &str,
        table: &str,
        limit: usize,
        offset: usize,
    ) -> Result<QueryResult, DbOperationError> {
        self.execute_preview_page(
            endpoint,
            schema,
            table,
            PreviewPage {
                limit,
                offset,
                order_columns: Default::default(),
            },
        )
        .await
    }

    pub(in crate::adapters) async fn execute_preview_page(
        &self,
        endpoint: &PostgresEndpoint,
        schema: &str,
        table: &str,
        page: PreviewPage,
    ) -> Result<QueryResult, DbOperationError> {
        // Editing a cell re-fetches the same page; stable ordering prevents the
        // edited row from shifting position after the refresh.
        // On failure, falls back to unordered preview (rows may shift after edits).
        let dsn = postgres_conninfo(endpoint);
        let order_columns = page
            .order_columns
            .get_or_try_init(|| self.fetch_preview_order_columns(&dsn, schema, table))
            .await
            .map(Vec::as_slice)
            .unwrap_or_default();
        let query =
            Self::build_preview_query(schema, table, order_columns, page.limit, page.offset);
        self.execute_query_result(&dsn, &query, QuerySource::Preview, true)
            .await
    }

    pub async fn execute_adhoc(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        access_mode: AccessMode,
    ) -> Result<QueryResult, DbOperationError> {
        self.execute_query_result(
            &postgres_conninfo(endpoint),
            query,
            QuerySource::Adhoc,
            access_mode.is_read_only(),
        )
        .await
    }

    pub async fn execute_write(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        access_mode: AccessMode,
    ) -> Result<WriteExecutionResult, DbOperationError> {
        self.execute_write_raw(
            &postgres_conninfo(endpoint),
            query,
            access_mode.is_read_only(),
        )
        .await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::sync::Arc;

    #[tokio::test]
    async fn three_preview_pages_run_one_key_lookup_and_three_ordered_reads() {
        const LOG: &str = "SABIQL_TEST_PREVIEW_PSQL_LOG";
        if std::env::var_os(LOG).is_some() {
            let adapter = PostgresAdapter::new();
            let endpoint = PostgresEndpoint::Uri("postgres://localhost/test".into());
            let page = PreviewPage {
                limit: 10,
                offset: 0,
                order_columns: Arc::default(),
            };
            for offset in [0, 10, 20] {
                adapter
                    .execute_preview_page(
                        &endpoint,
                        "public",
                        "users",
                        PreviewPage {
                            offset,
                            ..page.clone()
                        },
                    )
                    .await
                    .unwrap();
            }
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("calls");
        let wrapper = temp.path().join("psql");
        std::fs::write(&wrapper, r#"#!/bin/sh
case "$*" in
  *'FROM pg_index i'*) echo key >> "$SABIQL_TEST_PREVIEW_PSQL_LOG"; echo '["tenant","id"]';;
  *'ORDER BY "tenant", "id"'*) echo page >> "$SABIQL_TEST_PREVIEW_PSQL_LOG"; printf 'tenant,id\n1,2\n';;
  *) exit 2;;
esac
"#).unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "adapters::postgres::executor::tests::three_preview_pages_run_one_key_lookup_and_three_ordered_reads", "--nocapture"])
            .env("PATH", temp.path()).env(LOG, &log).output().unwrap();

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(log).unwrap(),
            "key\npage\npage\npage\n"
        );
    }
}
