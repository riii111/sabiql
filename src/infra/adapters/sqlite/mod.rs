mod adapter;
mod diagnostics;
#[cfg(test)]
mod dsn;
mod executor;
mod metadata;
mod path_validation;
mod schema;
mod sql;
mod sqlite3;

pub use adapter::SqliteAdapter;
pub use path_validation::FsSqlitePathValidator;

#[cfg(test)]
mod test_support {
    use super::SqliteAdapter;
    use crate::adapters::test_support;
    use crate::app::ports::outbound::{AccessMode, DbOperationError};
    use crate::domain::connection::SqliteConnectionConfig;
    use crate::domain::{QueryResult, Table, WriteExecutionResult};

    pub(super) struct TestDatabase {
        _dir: tempfile::TempDir,
        config: SqliteConnectionConfig,
        adapter: SqliteAdapter,
    }

    impl TestDatabase {
        pub(super) fn new(sql: &str) -> Self {
            let (dir, config) = test_support::make_sqlite_db(sql);
            Self {
                _dir: dir,
                config,
                adapter: SqliteAdapter::new(),
            }
        }

        pub(super) fn empty_users() -> Self {
            Self::new("CREATE TABLE users(id INTEGER PRIMARY KEY);")
        }

        pub(super) fn one_user() -> Self {
            Self::new(
                "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO users(id, name) VALUES (1, 'a');",
            )
        }

        pub(super) async fn read_only(&self, sql: &str) -> Result<QueryResult, DbOperationError> {
            self.adapter
                .execute_adhoc(&self.config, sql, AccessMode::ReadOnly)
                .await
        }

        pub(super) async fn read_write(&self, sql: &str) -> Result<QueryResult, DbOperationError> {
            self.adapter
                .execute_adhoc(&self.config, sql, AccessMode::ReadWrite)
                .await
        }

        pub(super) async fn write(
            &self,
            sql: &str,
        ) -> Result<WriteExecutionResult, DbOperationError> {
            self.adapter
                .execute_write(&self.config, sql, AccessMode::ReadWrite)
                .await
        }

        pub(super) async fn preview(
            &self,
            schema: &str,
            table: &str,
            limit: usize,
            offset: usize,
        ) -> Result<QueryResult, DbOperationError> {
            self.adapter
                .execute_preview(&self.config, schema, table, limit, offset)
                .await
        }

        pub(super) async fn detail(
            &self,
            schema: &str,
            table: &str,
        ) -> Result<Table, DbOperationError> {
            self.adapter
                .fetch_table_detail(&self.config, schema, table)
                .await
        }
    }
}
