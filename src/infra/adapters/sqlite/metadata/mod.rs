use crate::domain::connection::SqliteConnectionConfig;
mod catalog;
mod kind_info;
mod preview;
mod table_detail;

use crate::app::ports::outbound::DbOperationError;
use crate::domain::{DatabaseMetadata, Table};

use super::sqlite3::metadata::RawNamedTableMetadata;
use super::{SqliteAdapter, schema::MAIN_SCHEMA};

use catalog::metadata_from_catalog;
use table_detail::{TableDetailMode, table_from_metadata};

fn sqlite_table_not_found(table: &str) -> DbOperationError {
    DbOperationError::ObjectMissing(format!("SQLite table not found: {table}"))
}

impl SqliteAdapter {
    pub async fn fetch_metadata(
        &self,
        config: &SqliteConnectionConfig,
    ) -> Result<DatabaseMetadata, DbOperationError> {
        let path = config.path();
        let tables = self.fetch_catalog_rows(path).await?;
        Ok(metadata_from_catalog(path, &tables))
    }

    pub async fn fetch_table_detail(
        &self,
        config: &SqliteConnectionConfig,
        schema: &str,
        table: &str,
    ) -> Result<Table, DbOperationError> {
        Self::validate_main_schema(schema)?;
        table_detail::fetch_table_detail(self, config.path(), table, TableDetailMode::Full).await
    }

    pub async fn fetch_table_columns_and_fks(
        &self,
        config: &SqliteConnectionConfig,
        schema: &str,
        table: &str,
    ) -> Result<Table, DbOperationError> {
        Self::validate_main_schema(schema)?;
        table_detail::fetch_table_detail(self, config.path(), table, TableDetailMode::ColumnsAndFks)
            .await
    }

    pub async fn fetch_table_columns_and_fks_batch(
        &self,
        config: &SqliteConnectionConfig,
        tables: &[(String, String)],
    ) -> Result<Vec<Table>, DbOperationError> {
        let mut requested: Vec<_> = tables
            .iter()
            .filter_map(|(schema, table)| (schema == MAIN_SCHEMA).then_some(table.as_str()))
            .collect();
        requested.sort_unstable();
        requested.dedup();
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .fetch_table_signature_rows_for_tables(config.path(), &requested)
            .await?;
        rows.into_iter()
            .map(|RawNamedTableMetadata { name, metadata }| {
                table_from_metadata(&name, TableDetailMode::Signature, metadata)
            })
            .collect()
    }
}

impl SqliteAdapter {
    pub(in crate::adapters::sqlite) fn validate_main_schema(
        schema: &str,
    ) -> Result<(), DbOperationError> {
        if schema == MAIN_SCHEMA {
            Ok(())
        } else {
            Err(DbOperationError::ObjectMissing(format!(
                "SQLite schema not found: {schema}"
            )))
        }
    }
}
