use std::ffi::OsStr;

use uuid::Uuid;

use crate::app::ports::outbound::{AccessMode, DbOperationError};

use super::super::super::capability::MySqlServerCapabilities;
use super::super::super::option_file::MySqlOptionFile;
use super::super::args::{mysql_metadata_session_args, mysql_query_args};
use super::super::policy::is_mysql_single_marker;
use super::super::probe::{
    mysql_server_capabilities, validate_lower_case_table_names, validate_server_product,
};
use super::super::xml::{MySqlResultSet, parse_mysql_preview_xml, parse_mysql_xml};
use super::{
    MySqlProcess, cleanup_mysql_process, configure_mysql_session, finish_mysql_session,
    finish_mysql_session_after_preview_frame, read_one_mysql_resultset,
    validate_mysql_session_exit, write_mysql_statement,
};

pub(in crate::adapters::mysql) struct MySqlMetadataSession {
    process: MySqlProcess,
    _option_file: MySqlOptionFile,
}

const MYSQL_PREVIEW_COMPLETION_MARKER_COLUMN: &str = "__sabiql_preview_completion";
const MYSQL_INSPECTOR_COMPLETION_MARKER_COLUMN: &str = "__sabiql_inspector_completion";

impl MySqlMetadataSession {
    pub(in crate::adapters::mysql) fn spawn_with_program(
        program: &OsStr,
        option_file: MySqlOptionFile,
    ) -> Result<Self, DbOperationError> {
        let args = mysql_query_args(&option_file.path);
        Self::from_process(
            MySqlProcess::spawn_with_preview_program(program, args),
            option_file,
        )
    }

    pub(in crate::adapters::mysql) fn spawn_with_metadata_program(
        program: &OsStr,
        option_file: MySqlOptionFile,
    ) -> Result<Self, DbOperationError> {
        let args = mysql_metadata_session_args(&option_file.path);
        Self::from_process(MySqlProcess::spawn_with_args(program, args), option_file)
    }

    fn from_process(
        process: Result<MySqlProcess, DbOperationError>,
        option_file: MySqlOptionFile,
    ) -> Result<Self, DbOperationError> {
        process.map(|process| Self {
            process,
            _option_file: option_file,
        })
    }

    pub(in crate::adapters::mysql) async fn prepare_read_only_and_probe(
        &mut self,
    ) -> Result<MySqlServerCapabilities, DbOperationError> {
        self.prepare_read_only_with_identity(false)
            .await
            .map(|(capabilities, _)| capabilities)
    }

    pub(in crate::adapters::mysql) async fn prepare_read_only_with_identity(
        &mut self,
        include_effective_user: bool,
    ) -> Result<(MySqlServerCapabilities, Option<String>), DbOperationError> {
        configure_mysql_session(&mut self.process, AccessMode::ReadOnly).await?;
        let marker = Uuid::new_v4().simple().to_string();
        let identity_column = if include_effective_user {
            ", CURRENT_USER() AS __sabiql_effective_user"
        } else {
            ""
        };
        let query = format!(
            "SELECT '{marker}' AS __sabiql_probe, VERSION() AS __sabiql_server_version, @@lower_case_table_names AS __sabiql_lower_case_table_names{identity_column}"
        );
        let result = self.execute(&query).await?;
        validate_metadata_probe(&result, &marker)
    }

    pub(in crate::adapters::mysql) async fn execute(
        &mut self,
        query: &str,
    ) -> Result<MySqlResultSet, DbOperationError> {
        self.execute_with_expected_columns(query, &[]).await
    }

    pub(in crate::adapters::mysql) async fn execute_with_expected_columns(
        &mut self,
        query: &str,
        expected_columns: &[&str],
    ) -> Result<MySqlResultSet, DbOperationError> {
        write_mysql_statement(&mut self.process, query).await?;
        let xml = read_one_mysql_resultset(&mut self.process).await?;
        let mut result = if self.process.preview_byte_budget {
            parse_mysql_preview_xml(&xml)?
        } else {
            parse_mysql_xml(&xml)?
        };
        normalize_empty_result_columns(&mut result, expected_columns);
        Ok(result)
    }

    pub(in crate::adapters::mysql) async fn execute_show_create_with_completion_marker(
        &mut self,
        query: &str,
        expected_columns: &[&str],
    ) -> Result<MySqlResultSet, DbOperationError> {
        let marker = Uuid::new_v4().simple().to_string();
        let marker_query =
            format!("SELECT '{marker}' AS {MYSQL_INSPECTOR_COMPLETION_MARKER_COLUMN}");

        write_mysql_statement(&mut self.process, query).await?;
        write_mysql_statement(&mut self.process, &marker_query).await?;

        let source_xml = read_one_mysql_resultset(&mut self.process).await?;
        let mut source_result = parse_mysql_xml(&source_xml)?;
        normalize_empty_result_columns(&mut source_result, expected_columns);
        let marker_xml = read_one_mysql_resultset(&mut self.process).await?;
        let marker_result = parse_mysql_xml(&marker_xml)?;
        if !is_mysql_single_marker(
            &marker_result,
            MYSQL_INSPECTOR_COMPLETION_MARKER_COLUMN,
            &marker,
        ) {
            return Err(DbOperationError::QueryFailed(
                "mysql inspector completion marker did not match".to_string(),
            ));
        }
        let result = finish_mysql_session_after_preview_frame(&mut self.process).await?;
        validate_mysql_session_exit(&result, self.process.client_packet_limit_bytes)?;
        Ok(source_result)
    }

    pub(in crate::adapters::mysql) async fn finish(&mut self) -> Result<(), DbOperationError> {
        let result = finish_mysql_session(&mut self.process).await?;
        validate_mysql_session_exit(&result, self.process.client_packet_limit_bytes)?;
        Ok(())
    }

    pub(in crate::adapters::mysql) async fn cleanup(&mut self) {
        cleanup_mysql_process(&mut self.process).await;
    }

    pub(in crate::adapters::mysql) async fn finish_preview(
        &mut self,
    ) -> Result<(), DbOperationError> {
        let marker = Uuid::new_v4().simple().to_string();
        let marker_result = self
            .execute(&format!(
                "SELECT '{marker}' AS {MYSQL_PREVIEW_COMPLETION_MARKER_COLUMN}"
            ))
            .await?;
        if !is_mysql_single_marker(
            &marker_result,
            MYSQL_PREVIEW_COMPLETION_MARKER_COLUMN,
            &marker,
        ) {
            return Err(DbOperationError::QueryFailed(
                "mysql preview completion marker did not match".to_string(),
            ));
        }
        let result = finish_mysql_session_after_preview_frame(&mut self.process).await?;
        validate_mysql_session_exit(&result, self.process.client_packet_limit_bytes)?;
        Ok(())
    }

    pub(in crate::adapters::mysql) async fn resolve_timed_result<T>(
        &mut self,
        result: Result<Result<T, DbOperationError>, tokio::time::error::Elapsed>,
    ) -> Result<T, DbOperationError> {
        let result = match result {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(DbOperationError::Timeout(
                "mysql query exceeded the execution timeout".to_string(),
            )),
        };
        self.cleanup().await;
        result
    }
}

fn normalize_empty_result_columns(result: &mut MySqlResultSet, expected_columns: &[&str]) {
    if result.columns.is_empty() && result.values.is_empty() {
        result.columns = expected_columns
            .iter()
            .map(|column| (*column).to_string())
            .collect();
    }
}

fn validate_metadata_probe(
    result: &MySqlResultSet,
    marker: &str,
) -> Result<(MySqlServerCapabilities, Option<String>), DbOperationError> {
    let unexpected = || {
        DbOperationError::QueryFailed("mysql metadata probe returned an unexpected result".into())
    };
    let [values] = result.values.as_slice() else {
        return Err(unexpected());
    };
    let columns = &result.columns;
    if !matches!(columns.len(), 3 | 4)
        || values.len() != columns.len()
        || columns[..3]
            != [
                "__sabiql_probe",
                "__sabiql_server_version",
                "__sabiql_lower_case_table_names",
            ]
        || columns
            .get(3)
            .is_some_and(|name| name != "__sabiql_effective_user")
        || values[0].as_str() != Some(marker)
    {
        return Err(unexpected());
    }
    let effective_user = values
        .get(3)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let server_version = values[1].as_str().ok_or_else(|| {
        DbOperationError::QueryFailed("mysql metadata probe returned no server version".to_string())
    })?;
    validate_server_product(server_version)?;
    let lower_case_table_names = values[2]
        .as_str()
        .ok_or_else(|| {
            DbOperationError::QueryFailed(
                "mysql metadata probe returned no lower_case_table_names".to_string(),
            )
        })?
        .parse::<u8>()
        .map_err(|_| {
            DbOperationError::QueryFailed("invalid MySQL lower_case_table_names value".to_string())
        })?;
    validate_lower_case_table_names(lower_case_table_names)?;
    Ok((
        mysql_server_capabilities(server_version, lower_case_table_names),
        effective_user,
    ))
}
