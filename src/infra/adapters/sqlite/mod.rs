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
        config: SqliteConnectionConfig,
        adapter: SqliteAdapter,
        dir: tempfile::TempDir,
    }

    impl TestDatabase {
        pub(super) fn new(sql: &str) -> Self {
            let (dir, config) = test_support::make_sqlite_db(sql);
            Self {
                config,
                adapter: SqliteAdapter::new(),
                dir,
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

        pub(super) fn two_users() -> Self {
            Self::new(
                "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
                 INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b');",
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

    #[tokio::test]
    async fn dropping_database_removes_temp_dir_after_success_and_error() {
        let db = TestDatabase::one_user();
        let path = db.dir.path().to_owned();

        db.write("DELETE FROM users").await.unwrap();
        assert!(db.read_only("SELECT * FROM missing").await.is_err());
        assert!(path.is_dir());
        drop(db);

        assert!(!path.try_exists().unwrap(), "{}", path.display());
    }
}
