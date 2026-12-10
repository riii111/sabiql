use crate::domain::connection::{PostgresEndpoint, postgres_conninfo, quote_conninfo_value};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::timeout;

use crate::app::policy::sql::statement_classifier::{self, StatementKind};
use crate::app::ports::outbound::DbOperationError;
use crate::domain::postgres_sql::next_command_word;
use crate::domain::{CommandTag, QueryResult, QuerySource, RefreshScope, WriteExecutionResult};

use super::super::PostgresAdapter;
use super::super::dsn::{add_uri_password_file, take_uri_password};
use super::error::{classify_cli_spawn_error, classify_query_error, is_transport_interruption};
use super::parser::{ParseCommandTagError, split_sql_statements};
use super::passfile::Passfile;

#[derive(Debug)]
enum PsqlExecutionFailure {
    BeforeSpawn(DbOperationError),
    Transport {
        error: DbOperationError,
        stdout: String,
    },
    Definitive {
        error: DbOperationError,
        stdout: String,
    },
}

impl PsqlExecutionFailure {
    fn into_db_operation_error(self) -> DbOperationError {
        match self {
            Self::BeforeSpawn(error)
            | Self::Definitive { error, .. }
            | Self::Transport { error, .. } => error,
        }
    }

    fn into_write_error(self, read_only: bool) -> DbOperationError {
        match self {
            Self::BeforeSpawn(error) | Self::Definitive { error, .. } => error,
            Self::Transport { error, .. } if read_only => error,
            Self::Transport { error, .. } => DbOperationError::QueryFailedAfterChange {
                source: Arc::new(error),
                refresh_scope: RefreshScope::Data,
            },
        }
    }

    fn into_query_error(
        self,
        query: &str,
        read_only: bool,
        marker: Option<&str>,
    ) -> DbOperationError {
        match self {
            Self::Definitive { error, stdout }
                if !read_only
                    && let Some(refresh_scope) =
                        PostgresAdapter::committed_refresh_scope(&stdout, query, marker) =>
            {
                DbOperationError::QueryFailedAfterChange {
                    source: Arc::new(error),
                    refresh_scope,
                }
            }
            Self::BeforeSpawn(error) | Self::Definitive { error, .. } => error,
            Self::Transport { error, .. } if read_only => error,
            Self::Transport { error, stdout } => DbOperationError::QueryFailedAfterChange {
                source: Arc::new(error),
                refresh_scope: PostgresAdapter::uncertain_query_refresh_scope(
                    &stdout, query, marker,
                ),
            },
        }
    }
}

// Keep user SQL server-side: stdin scripts would let psql interpret
// line-leading backslash metacommands before the server sees them.

fn boundary_marker() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "__sabiql_boundary_{}_{}_{}__",
        std::process::id(),
        nanos,
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

// Match the implicit all-or-nothing behavior of a single multi-statement -c.
fn segmented_query_args(statements: &[&str], marker: &str) -> Vec<String> {
    let echo = format!("\\echo {marker}");
    let mut args = Vec::with_capacity(statements.len() * 4 + 1);
    args.push("--single-transaction".to_string());
    for stmt in statements {
        args.push("-c".to_string());
        args.push(echo.clone());
        args.push("-c".to_string());
        args.push((*stmt).to_string());
    }
    args
}

fn split_marker_segments<'a>(stdout: &'a str, marker: &str) -> Vec<&'a str> {
    let mut segments = Vec::new();
    let mut seg_start: Option<usize> = None;
    let mut offset = 0;
    for line in stdout.split_inclusive('\n') {
        if line.trim_end_matches(['\n', '\r']) == marker {
            if let Some(start) = seg_start {
                segments.push(stdout[start..offset].trim_matches(['\n', '\r']));
            }
            seg_start = Some(offset + line.len());
        }
        offset += line.len();
    }
    if let Some(start) = seg_start {
        segments.push(stdout[start..].trim_matches(['\n', '\r']));
    }
    segments
}

fn select_result_segment<'a>(segments: &[&'a str]) -> Option<&'a str> {
    segments
        .iter()
        .rev()
        .find(|seg| !seg.trim().is_empty() && !PostgresAdapter::is_command_tags_only(seg))
        .copied()
}

impl PostgresAdapter {
    const PGOPTIONS_READ_ONLY: &str = "-c default_transaction_read_only=on";

    fn build_psql_command(
        endpoint: &PostgresEndpoint,
        extra_args: &[&str],
        query_args: &[&str],
        read_only: bool,
    ) -> Result<(Command, Option<Passfile>), DbOperationError> {
        let mut cmd = Command::new("psql");
        if read_only {
            Self::apply_read_only_pgoptions(&mut cmd);
        }
        let passfile = Self::apply_psql_base_args(&mut cmd, endpoint)?;
        cmd.args(extra_args).args(query_args);
        Ok((cmd, passfile))
    }

    fn apply_read_only_pgoptions(cmd: &mut Command) {
        let merged = match std::env::var("PGOPTIONS") {
            Ok(existing) => format!("{} {}", Self::PGOPTIONS_READ_ONLY, existing),
            Err(_) => Self::PGOPTIONS_READ_ONLY.to_string(),
        };
        cmd.env("PGOPTIONS", merged);
    }

    fn apply_psql_base_args(
        cmd: &mut Command,
        endpoint: &PostgresEndpoint,
    ) -> Result<Option<Passfile>, DbOperationError> {
        let (mut connection, password) = match endpoint {
            PostgresEndpoint::Uri(uri) => take_uri_password(uri)
                .map_err(|message| DbOperationError::ConnectionFailed(message.into()))?,
            PostgresEndpoint::Settings(config) => (
                config.conninfo_without_password(),
                (!config.password.is_empty()).then(|| config.password.clone()),
            ),
            PostgresEndpoint::Service(_) => (postgres_conninfo(endpoint), None),
        };
        let passfile = if let Some(password) = password {
            let passfile = Passfile::create(&password)?;
            let path = passfile.path.to_str().ok_or_else(|| {
                DbOperationError::ConnectionFailed(
                    "PostgreSQL password file path is not UTF-8".into(),
                )
            })?;
            if matches!(endpoint, PostgresEndpoint::Uri(_)) {
                connection = add_uri_password_file(&connection, path);
                cmd.env("PGPASSFILE", path);
            } else {
                connection.push_str(" password='' passfile=");
                connection.push_str(&quote_conninfo_value(path));
            }
            cmd.env_remove("PGPASSWORD");
            Some(passfile)
        } else {
            None
        };
        cmd.arg(connection);
        cmd.arg("-X")
            .arg("-w")
            .arg("-v")
            .arg("ON_ERROR_STOP=1")
            .arg("-v")
            .arg("VERBOSITY=verbose")
            .arg("-v")
            .arg("SHOW_CONTEXT=never");
        Ok(passfile)
    }

    async fn collect_output(
        cmd: &mut Command,
        passfile: Option<Passfile>,
        timeout_secs: u64,
    ) -> Result<String, DbOperationError> {
        Self::collect_output_with_phase(cmd, passfile, timeout_secs)
            .await
            .map_err(PsqlExecutionFailure::into_db_operation_error)
    }

    async fn collect_output_with_phase(
        cmd: &mut Command,
        passfile: Option<Passfile>,
        timeout_secs: u64,
    ) -> Result<String, PsqlExecutionFailure> {
        Self::collect_output_with_input(cmd, passfile, timeout_secs, None).await
    }

    async fn collect_output_with_input(
        cmd: &mut Command,
        passfile: Option<Passfile>,
        timeout_secs: u64,
        input: Option<&[u8]>,
    ) -> Result<String, PsqlExecutionFailure> {
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut process =
            PsqlProcess::spawn(cmd, passfile).map_err(PsqlExecutionFailure::BeforeSpawn)?;
        let child = process.child.as_mut().expect("owned psql child");
        let mut stdin_handle = child.stdin.take();
        let mut stdout_handle = child.stdout.take().expect("piped psql stdout");
        let mut stderr_handle = child.stderr.take().expect("piped psql stderr");

        let result = timeout(Duration::from_secs(timeout_secs), async {
            let (input_result, stdout_result, stderr_result) = tokio::join!(
                async {
                    if let (Some(input), Some(mut stdin)) = (input, stdin_handle.take()) {
                        stdin.write_all(input).await?;
                        stdin.shutdown().await?;
                    }
                    Ok::<_, std::io::Error>(())
                },
                async {
                    let mut buf = Vec::new();
                    stdout_handle.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(String::from_utf8_lossy(&buf).into_owned())
                },
                async {
                    let mut buf = Vec::new();
                    stderr_handle.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(String::from_utf8_lossy(&buf).into_owned())
                }
            );

            let stdout = stdout_result?;
            let stderr = stderr_result?;
            let status = child.wait().await?;
            if status.success() {
                input_result?;
            }

            Ok::<_, std::io::Error>((status, stdout, stderr))
        })
        .await;
        if !matches!(&result, Ok(Ok(_))) {
            process.stop().await;
        }
        let (status, stdout, stderr) = result
            .map_err(|e| PsqlExecutionFailure::Transport {
                error: DbOperationError::Timeout(e.to_string()),
                stdout: String::new(),
            })?
            .map_err(|e| PsqlExecutionFailure::Transport {
                error: DbOperationError::QueryFailed(e.to_string()),
                stdout: String::new(),
            })?;
        if !status.success() {
            let error = classify_query_error(&stderr, status);
            return Err(
                if is_transport_interruption(&error, status, !stdout.trim().is_empty()) {
                    PsqlExecutionFailure::Transport { error, stdout }
                } else {
                    PsqlExecutionFailure::Definitive { error, stdout }
                },
            );
        }
        Ok(stdout)
    }

    // This accepts only internally generated SQL whose identifiers have been hex-encoded.
    // Arbitrary user SQL must continue to use -c so psql cannot interpret metacommands.
    pub(in crate::adapters::postgres) async fn execute_batch_metadata_sql(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
    ) -> Result<String, DbOperationError> {
        if query.contains('\\') {
            return Err(DbOperationError::QueryFailed(
                "Unsafe character in generated metadata query".to_string(),
            ));
        }
        let (mut cmd, passfile) =
            Self::build_psql_command(endpoint, &["-t", "-A"], &["-f", "-"], false)?;
        let script = format!("{query};\n");
        Self::collect_output_with_input(
            &mut cmd,
            passfile,
            self.timeout_secs,
            Some(script.as_bytes()),
        )
        .await
        .map_err(PsqlExecutionFailure::into_db_operation_error)
    }

    pub(in crate::adapters::postgres) async fn execute_raw_output(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
    ) -> Result<String, DbOperationError> {
        let (mut cmd, passfile) =
            Self::build_psql_command(endpoint, &["-t", "-A"], &["-c", query], false)?;

        Self::collect_output(&mut cmd, passfile, self.timeout_secs).await
    }

    pub(in crate::adapters::postgres) async fn execute_query_result(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        source: QuerySource,
        read_only: bool,
    ) -> Result<QueryResult, DbOperationError> {
        let statements = split_sql_statements(query);
        if statements.len() <= 1 {
            return self
                .execute_single_statement(endpoint, query, source, read_only)
                .await;
        }
        self.execute_segmented_statements(endpoint, query, &statements, source, read_only)
            .await
    }

    // Keep non-transaction-capable statements outside the segmented
    // --single-transaction path.
    async fn execute_single_statement(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        source: QuerySource,
        read_only: bool,
    ) -> Result<QueryResult, DbOperationError> {
        #[expect(
            clippy::disallowed_methods,
            reason = "infra measures psql execution time at the I/O boundary"
        )]
        let start = Instant::now();

        let (mut cmd, passfile) =
            Self::build_psql_command(endpoint, &["--csv"], &["-c", query], read_only).map_err(
                |error| {
                    PsqlExecutionFailure::BeforeSpawn(error)
                        .into_query_error(query, read_only, None)
                },
            )?;
        let output = Self::collect_output_with_phase(&mut cmd, passfile, self.timeout_secs)
            .await
            .map_err(|error| error.into_query_error(query, read_only, None))?;

        let elapsed = start.elapsed().as_millis() as u64;

        Self::single_statement_result(query, &output, elapsed, source)
    }

    fn single_statement_result(
        query: &str,
        output: &str,
        elapsed: u64,
        source: QuerySource,
    ) -> Result<QueryResult, DbOperationError> {
        let stdout_trimmed = output.trim();
        if stdout_trimmed.is_empty() {
            return Ok(QueryResult::success(
                query.to_string(),
                Vec::new(),
                Vec::new(),
                elapsed,
                source,
            ));
        }

        if let Some(tag) = Self::parse_aggregate_command_tag(stdout_trimmed, query) {
            return Ok(Self::command_tag_result(query, tag, elapsed, source));
        }

        // Trimming the whole CSV would drop trailing whitespace of the last unquoted field.
        Self::csv_result(query, output, elapsed, source)
    }

    async fn execute_segmented_statements(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        statements: &[&str],
        source: QuerySource,
        read_only: bool,
    ) -> Result<QueryResult, DbOperationError> {
        #[expect(
            clippy::disallowed_methods,
            reason = "infra measures psql execution time at the I/O boundary"
        )]
        let start = Instant::now();

        let marker = boundary_marker();
        let args = segmented_query_args(statements, &marker);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let (mut cmd, passfile) =
            Self::build_psql_command(endpoint, &["--csv"], &arg_refs, read_only).map_err(
                |error| {
                    PsqlExecutionFailure::BeforeSpawn(error).into_query_error(
                        query,
                        read_only,
                        Some(&marker),
                    )
                },
            )?;
        let output = Self::collect_output_with_phase(&mut cmd, passfile, self.timeout_secs)
            .await
            .map_err(|error| error.into_query_error(query, read_only, Some(&marker)))?;

        let elapsed = start.elapsed().as_millis() as u64;

        let segments = split_marker_segments(&output, &marker);
        // A mismatch implies a marker collision in data; guessing would
        // reintroduce silent result-set misattribution.
        if segments.len() != statements.len() {
            return Err(DbOperationError::QueryFailed(format!(
                "result-set boundary mismatch: expected {} segments, found {}",
                statements.len(),
                segments.len()
            )));
        }

        if let Some(csv_block) = select_result_segment(&segments) {
            return Self::csv_result(query, csv_block, elapsed, source);
        }

        let tags = segments.join("\n");
        if let Some(tag) = Self::parse_aggregate_command_tag(tags.trim(), query) {
            return Ok(Self::command_tag_result(query, tag, elapsed, source));
        }

        Ok(QueryResult::success(
            query.to_string(),
            Vec::new(),
            Vec::new(),
            elapsed,
            source,
        ))
    }

    fn command_tag_result(
        query: &str,
        tag: CommandTag,
        elapsed: u64,
        source: QuerySource,
    ) -> QueryResult {
        let row_count = tag.affected_rows().unwrap_or(0) as usize;
        QueryResult::success(query.to_string(), Vec::new(), Vec::new(), elapsed, source)
            .with_row_count(row_count)
            .with_command_tag(tag)
    }

    fn uncertain_query_refresh_scope(
        stdout: &str,
        query: &str,
        marker: Option<&str>,
    ) -> RefreshScope {
        let output = if let Some(marker) = marker {
            let segments = split_marker_segments(stdout, marker);
            let expected = split_sql_statements(query).len();
            if segments.len() != expected
                || segments.iter().any(|segment| segment.trim().is_empty())
            {
                return RefreshScope::Metadata;
            }
            segments.join("\n")
        } else {
            stdout.to_string()
        };

        Self::parse_aggregate_command_tag(&output, query)
            .map_or(RefreshScope::Metadata, |tag| tag.refresh_scope())
    }

    fn committed_refresh_scope(
        stdout: &str,
        query: &str,
        marker: Option<&str>,
    ) -> Option<RefreshScope> {
        let marker = marker?;
        let segments = split_marker_segments(stdout, marker);
        let statements = split_sql_statements(query);
        if segments.len() > statements.len() {
            return Some(RefreshScope::Metadata);
        }

        // --single-transaction opens an implicit transaction. An explicit
        // COMMIT or ROLLBACK ends it; later commands can run in autocommit.
        let mut in_transaction = true;
        let mut committed = RefreshScope::None;
        let mut pending = RefreshScope::None;
        let mut savepoints: Vec<(String, RefreshScope)> = Vec::new();

        let mut completed = statements.into_iter().zip(segments).peekable();
        while let Some((mut sql, output)) = completed.next() {
            // A following marker proves even a zero-column result completed.
            if output.is_empty() && completed.peek().is_none() {
                break;
            }
            let statement = sql;
            let mut words = std::iter::from_fn(|| next_command_word(&mut sql));
            let first = words.next().unwrap_or_default();
            match (first.as_str(), output) {
                ("begin" | "start", "BEGIN" | "START TRANSACTION") => in_transaction = true,
                ("savepoint", "SAVEPOINT") => {
                    if let Some(name) = words.next() {
                        savepoints.push((name, pending));
                    }
                }
                ("release", "RELEASE") => {
                    let name = words.last();
                    if let Some(index) = savepoints
                        .iter()
                        .rposition(|(n, _)| Some(n) == name.as_ref())
                    {
                        savepoints.truncate(index);
                    }
                }
                ("commit" | "end" | "rollback" | "abort", "COMMIT" | "ROLLBACK") => {
                    let words: Vec<_> = words.collect();
                    if words.iter().take(2).any(|word| word == "to") {
                        if let Some(index) = savepoints
                            .iter()
                            .rposition(|(n, _)| Some(n) == words.last())
                        {
                            pending = savepoints[index].1;
                            savepoints.truncate(index + 1);
                        }
                        continue;
                    }
                    if output == "COMMIT" {
                        committed = committed.merge(pending);
                    }
                    savepoints.clear();
                    pending = RefreshScope::None;
                    in_transaction = matches!(words.as_slice(), [.., and, chain] if and == "and" && chain == "chain");
                }
                _ => {
                    let scope = match first.as_str() {
                        // RETURNING produces CSV instead of a completion tag.
                        "insert" | "update" | "delete" | "merge" => RefreshScope::Data,
                        "with" => match statement_classifier::classify(statement) {
                            StatementKind::Select => RefreshScope::None,
                            StatementKind::Other => {
                                Self::parse_aggregate_command_tag(output, statement)
                                    .map_or(RefreshScope::Data, |tag| tag.refresh_scope())
                            }
                            _ => RefreshScope::Data,
                        },
                        "select" | "values" | "table" if !output.starts_with("SELECT ") => {
                            RefreshScope::None
                        }
                        _ => Self::parse_aggregate_command_tag(output, statement)
                            .map_or(RefreshScope::None, |tag| tag.refresh_scope()),
                    };
                    if in_transaction {
                        pending = pending.merge(scope);
                    } else {
                        committed = committed.merge(scope);
                    }
                }
            }
        }

        (committed != RefreshScope::None).then_some(committed)
    }

    fn csv_result(
        query: &str,
        csv_block: &str,
        elapsed: u64,
        source: QuerySource,
    ) -> Result<QueryResult, DbOperationError> {
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(csv_block.as_bytes());

        let columns: Vec<String> = reader.headers()?.iter().map(ToString::to_string).collect();

        let mut rows = Vec::new();
        for result in reader.records() {
            let record = result?;
            let row: Vec<String> = record.iter().map(ToString::to_string).collect();
            rows.push(row);
        }

        Ok(QueryResult::success(
            query.to_string(),
            columns,
            rows,
            elapsed,
            source,
        ))
    }

    pub(in crate::adapters::postgres) async fn execute_write_raw(
        &self,
        endpoint: &PostgresEndpoint,
        query: &str,
        read_only: bool,
    ) -> Result<WriteExecutionResult, DbOperationError> {
        let (mut cmd, passfile) =
            Self::build_psql_command(endpoint, &[], &["-c", query], read_only).map_err(
                |error| PsqlExecutionFailure::BeforeSpawn(error).into_write_error(read_only),
            )?;
        let output = Self::collect_output_with_phase(&mut cmd, passfile, self.timeout_secs)
            .await
            .map_err(|error| error.into_write_error(read_only))?;

        Self::write_result_from_output(&output)
    }

    fn write_result_from_output(output: &str) -> Result<WriteExecutionResult, DbOperationError> {
        let affected_rows = Self::parse_affected_rows_with_source(output).map_err(
            |error: ParseCommandTagError| DbOperationError::QueryFailedAfterChange {
                source: Arc::new(DbOperationError::QueryFailed(error.to_string())),
                refresh_scope: RefreshScope::Data,
            },
        )?;

        Ok(WriteExecutionResult {
            affected_rows,
            diagnostics: Vec::new(),
        })
    }

    pub(in crate::adapters::postgres) async fn fetch_preview_order_columns(
        &self,
        endpoint: &PostgresEndpoint,
        schema: &str,
        table: &str,
    ) -> Result<Vec<String>, DbOperationError> {
        let query = Self::preview_pk_columns_query(schema, table);
        let raw = self.execute_raw_output(endpoint, &query).await?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Ok(vec![]);
        }

        serde_json::from_str(trimmed).map_err(Into::into)
    }

    fn parse_affected_rows_with_source(stdout: &str) -> Result<usize, ParseCommandTagError> {
        let tag = Self::parse_command_tag(stdout)?;
        tag.affected_rows()
            .map(|n| n as usize)
            .ok_or_else(|| ParseCommandTagError::Invalid {
                input: format!("{tag:?}"),
            })
    }
}

struct PsqlProcess {
    child: Option<tokio::process::Child>,
    passfile: Option<Passfile>,
}

impl PsqlProcess {
    async fn stop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill().await;
        }
    }

    fn spawn(cmd: &mut Command, passfile: Option<Passfile>) -> Result<Self, DbOperationError> {
        let child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(classify_cli_spawn_error)?;
        Ok(Self {
            child: Some(child),
            passfile,
        })
    }
}

impl Drop for PsqlProcess {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = child.start_kill();
        let passfile = self.passfile.take();
        // Cancellation must keep the secret file owned until the child has been reaped.
        tokio::spawn(async move {
            let _ = child.wait().await;
            drop(passfile);
        });
    }
}

#[cfg(test)]
#[path = "password_tests.rs"]
mod password_tests;

#[cfg(test)]
mod tests {
    mod boundary_marker {
        use super::super::boundary_marker;

        #[test]
        fn consecutive_markers_are_unique() {
            assert_ne!(boundary_marker(), boundary_marker());
        }
    }

    mod segmented_query_args {
        use super::super::segmented_query_args;

        #[test]
        fn interleaves_echo_markers_inside_single_transaction() {
            let args = segmented_query_args(&["SELECT 1", "SELECT 2"], "M");

            assert_eq!(
                args,
                vec![
                    "--single-transaction",
                    "-c",
                    "\\echo M",
                    "-c",
                    "SELECT 1",
                    "-c",
                    "\\echo M",
                    "-c",
                    "SELECT 2",
                ]
            );
        }
    }

    mod connection_argument {
        use crate::domain::connection::{ConnectionProfile, PostgresEndpoint, SslMode};

        use super::super::PostgresAdapter;

        fn first_psql_argument(endpoint: &PostgresEndpoint) -> String {
            PostgresAdapter::build_psql_command(endpoint, &[], &[], false)
                .unwrap()
                .0
                .as_std()
                .get_args()
                .next()
                .expect("psql receives a connection argument")
                .to_string_lossy()
                .into_owned()
        }

        #[test]
        fn saved_settings_pass_trimmed_conninfo_as_the_first_argument() {
            let profile = ConnectionProfile::new_postgres(
                "Test",
                " db.example ",
                5433,
                " my db ",
                " app user ",
                " p'w\\d ",
                SslMode::Require,
            )
            .unwrap();
            let endpoint =
                PostgresEndpoint::Settings(profile.config.as_postgres().unwrap().clone());

            let arg = first_psql_argument(&endpoint);
            assert!(arg.starts_with("host='db.example' port='5433' dbname='my db' user='app user' sslmode='require' password='' passfile="));
        }

        #[test]
        fn service_connections_pass_the_service_name_as_the_first_argument() {
            let endpoint = PostgresEndpoint::Service(r"ops team's\reporting".to_string());

            assert_eq!(
                first_psql_argument(&endpoint),
                r"service='ops team\'s\\reporting'"
            );
        }
    }

    mod split_marker_segments {
        use super::super::split_marker_segments;

        #[test]
        fn splits_segments_between_markers() {
            let stdout = "M\na\n1\nM\nb,c\n2,3\n";
            assert_eq!(split_marker_segments(stdout, "M"), vec!["a\n1", "b,c\n2,3"]);
        }

        #[test]
        fn drops_text_before_first_marker() {
            let stdout = "noise\nM\na\n1\n";
            assert_eq!(split_marker_segments(stdout, "M"), vec!["a\n1"]);
        }

        #[test]
        fn no_marker_returns_empty() {
            assert!(split_marker_segments("a\n1\n", "M").is_empty());
        }

        #[test]
        fn consecutive_markers_yield_empty_segment() {
            let stdout = "M\nM\nb\n2\n";
            assert_eq!(split_marker_segments(stdout, "M"), vec!["", "b\n2"]);
        }

        #[test]
        fn crlf_marker_line_is_recognized() {
            let stdout = "M\r\na\r\n1\r\nM\r\nb\r\n2\r\n";
            assert_eq!(split_marker_segments(stdout, "M"), vec!["a\r\n1", "b\r\n2"]);
        }

        #[test]
        fn data_line_containing_marker_substring_is_not_a_boundary() {
            let stdout = "M\nx\nprefix M suffix\nM\ny\n1\n";
            assert_eq!(
                split_marker_segments(stdout, "M"),
                vec!["x\nprefix M suffix", "y\n1"]
            );
        }
    }

    mod select_result_segment {
        use super::super::select_result_segment;

        #[test]
        fn tag_then_csv_returns_csv() {
            let segments = vec!["UPDATE 3", "id,name\n1,Alice"];
            assert_eq!(select_result_segment(&segments), Some("id,name\n1,Alice"));
        }

        #[test]
        fn csv_then_tag_returns_csv() {
            let segments = vec!["id,name\n1,Alice", "DELETE 2"];
            assert_eq!(select_result_segment(&segments), Some("id,name\n1,Alice"));
        }

        #[test]
        fn two_result_sets_returns_last() {
            let segments = vec!["a\n1", "b\n2"];
            assert_eq!(select_result_segment(&segments), Some("b\n2"));
        }

        #[test]
        fn tags_only_returns_none() {
            let segments = vec!["BEGIN", "UPDATE 1", "COMMIT"];
            assert_eq!(select_result_segment(&segments), None);
        }

        #[test]
        fn empty_leading_result_set_returns_last() {
            let segments = vec!["id,name", "age,email\n30,alice@example.com"];
            assert_eq!(
                select_result_segment(&segments),
                Some("age,email\n30,alice@example.com")
            );
        }

        #[test]
        fn empty_trailing_result_set_is_selected_over_earlier_data() {
            let segments = vec!["id,name\n1,Alice", "age,email"];
            assert_eq!(select_result_segment(&segments), Some("age,email"));
        }

        #[test]
        fn data_rows_identical_to_header_stay_in_segment() {
            let segments = vec!["id,name\n1,Alice", "id,name\nid,name"];
            assert_eq!(select_result_segment(&segments), Some("id,name\nid,name"));
        }

        #[test]
        fn blank_segments_are_skipped() {
            let segments = vec!["a\n1", ""];
            assert_eq!(select_result_segment(&segments), Some("a\n1"));
        }
    }

    mod csv_parsing {
        use crate::app::ports::outbound::DbOperationError;
        use crate::domain::QuerySource;

        #[test]
        fn empty_csv_returns_empty_query_result() {
            let result = super::super::PostgresAdapter::csv_result(
                "SELECT * FROM users",
                "",
                17,
                QuerySource::Preview,
            )
            .unwrap();

            assert!(result.columns.is_empty());
            assert_eq!(result.data_row_count(), 0);
            assert_eq!(result.row_count(), 0);
            assert_eq!(result.execution_time_ms, 17);
            assert_eq!(result.source, QuerySource::Preview);
        }

        #[test]
        fn single_statement_keeps_trailing_whitespace_of_last_field() {
            let result = super::super::PostgresAdapter::single_statement_result(
                "SELECT id, note FROM notes",
                "id,note\n1,first\n2,last  \n",
                3,
                QuerySource::Adhoc,
            )
            .unwrap();

            assert_eq!(result.display_value_ref_at(1, 1).as_deref(), Some("last  "));
        }

        #[test]
        fn standard_csv_returns_columns_and_text_rows() {
            let result = super::super::PostgresAdapter::csv_result(
                "SELECT id, name FROM users",
                "id,name\n1,alice\n2,bob",
                23,
                QuerySource::Adhoc,
            )
            .unwrap();

            assert_eq!(result.columns, ["id", "name"]);
            assert_eq!(
                result.display_row_at(0),
                Some(vec!["1".into(), "alice".into()])
            );
            assert_eq!(
                result.display_row_at(1),
                Some(vec!["2".into(), "bob".into()])
            );
            assert_eq!(result.data_row_count(), 2);
            assert_eq!(result.row_count(), 2);
            assert_eq!(result.execution_time_ms, 23);
            assert_eq!(result.source, QuerySource::Adhoc);
        }

        #[test]
        fn quoted_multibyte_csv_preserves_fields_and_rows() {
            let result = super::super::PostgresAdapter::csv_result(
                "SELECT name, description FROM users",
                "名前,説明\n太郎,\"hello, 世界\"\n花子,\"line1\nline2\"",
                31,
                QuerySource::Preview,
            )
            .unwrap();

            assert_eq!(result.columns, ["名前", "説明"]);
            assert_eq!(
                result.display_row_at(0),
                Some(vec!["太郎".into(), "hello, 世界".into()])
            );
            assert_eq!(
                result.display_row_at(1),
                Some(vec!["花子".into(), "line1\nline2".into()])
            );
            assert_eq!(result.data_row_count(), 2);
        }

        #[test]
        fn invalid_csv_returns_csv_parse_error() {
            let error = super::super::PostgresAdapter::csv_result(
                "SELECT id, name FROM users",
                "id,name\n1,alice\n2,bob,extra",
                41,
                QuerySource::Adhoc,
            )
            .unwrap_err();

            assert!(matches!(error, DbOperationError::QueryFailed(_)));
        }
    }

    #[cfg(unix)]
    mod process_status {
        use tokio::process::Command;

        use crate::adapters::postgres::PostgresAdapter;
        use crate::app::ports::outbound::DbOperationError;

        #[tokio::test]
        async fn nonzero_exit_without_stderr_reports_status() {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 7"]);

            let result = PostgresAdapter::collect_output(&mut command, None, 2).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailed(details))
                    if details == "psql exited with status code 7"
            ));
        }

        #[tokio::test]
        async fn nonzero_exit_with_stderr_keeps_existing_classification() {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                "printf 'ERROR:  42501: permission denied\\n' >&2; exit 7",
            ]);

            let result = PostgresAdapter::collect_output(&mut command, None, 2).await;

            assert!(matches!(
                result,
                Err(DbOperationError::PermissionDenied(details))
                    if details == "ERROR:  42501: permission denied"
            ));
        }

        #[tokio::test]
        async fn zero_exit_keeps_empty_stdout_successful() {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 0"]);

            assert_eq!(
                PostgresAdapter::collect_output(&mut command, None, 2)
                    .await
                    .unwrap(),
                ""
            );
        }

        #[tokio::test]
        async fn signal_exit_reports_signal_status() {
            let mut command = Command::new("sh");
            command.args(["-c", "kill -TERM $$"]);

            let result = PostgresAdapter::collect_output(&mut command, None, 2).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailed(details))
                    if details == "psql terminated by signal 15"
            ));
        }
    }

    #[cfg(unix)]
    mod adhoc_execution {
        use std::process::Stdio;

        use tokio::process::Command;

        use crate::app::ports::outbound::{ConnectionFailureKind, DbOperationError};
        use crate::domain::RefreshScope;

        use super::super::PostgresAdapter;

        async fn run_fake_adhoc(
            script: &str,
            query: &str,
            timeout_secs: u64,
            read_only: bool,
            marker: Option<&str>,
        ) -> Result<(), DbOperationError> {
            let mut command = Command::new("sh");
            command
                .args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            PostgresAdapter::collect_output_with_phase(&mut command, None, timeout_secs)
                .await
                .map(|_| ())
                .map_err(|error| error.into_query_error(query, read_only, marker))
        }

        #[tokio::test]
        async fn spawn_failure_stays_a_normal_error() {
            let mut command = Command::new("/nonexistent/sabiql-cf03-psql");
            let error = PostgresAdapter::collect_output_with_phase(&mut command, None, 1)
                .await
                .expect_err("spawn should fail")
                .into_query_error("UPDATE users SET name = 'new'", false, None);

            assert!(matches!(error, DbOperationError::CommandNotFound { .. }));
        }

        #[tokio::test]
        async fn authentication_and_tls_rejection_stay_normal_errors() {
            let auth = run_fake_adhoc(
                "printf 'FATAL:  28P01: password authentication failed\\n' >&2; exit 2",
                "UPDATE users SET name = 'new'",
                1,
                false,
                None,
            )
            .await;
            assert!(matches!(
                auth,
                Err(DbOperationError::ConnectionFailedWithKind {
                    kind: ConnectionFailureKind::Auth,
                    ..
                })
            ));

            let tls = run_fake_adhoc(
                "printf 'psql: error: SSL error: certificate verify failed\\n' >&2; exit 2",
                "UPDATE users SET name = 'new'",
                1,
                false,
                None,
            )
            .await;
            assert!(matches!(tls, Err(DbOperationError::QueryFailed(_))));
        }

        #[tokio::test]
        async fn sqlstate_syntax_error_after_marker_output_is_definitive() {
            let result = run_fake_adhoc(
                "printf 'M\\nSELECT 1\\nM\\n'; printf 'ERROR:  42601: syntax error at or near FROM\\n' >&2; exit 3",
                "SELECT 1; SELECT FROM users",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(result, Err(DbOperationError::QueryFailed(_))));
        }

        #[tokio::test]
        async fn read_only_transport_failure_stays_a_normal_error() {
            let result = run_fake_adhoc(
                "printf 'connection to server was lost\\n' >&2; exit 1",
                "SELECT pg_sleep(30)",
                1,
                true,
                None,
            )
            .await;

            assert!(matches!(result, Err(DbOperationError::ConnectionLost(_))));
        }

        #[tokio::test]
        async fn bare_status_two_is_result_unknown_with_conservative_scope() {
            let result =
                run_fake_adhoc("exit 2", "UPDATE users SET name = 'new'", 1, false, None).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Metadata,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn signal_after_start_is_result_unknown() {
            let result = run_fake_adhoc(
                "kill -TERM $$",
                "UPDATE users SET name = 'new'",
                1,
                false,
                None,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Metadata,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn timeout_after_start_is_result_unknown() {
            let result = run_fake_adhoc(
                "exec sleep 30",
                "UPDATE users SET name = 'new'",
                0,
                false,
                None,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Metadata,
                    source,
                }) if matches!(source.as_ref(), DbOperationError::Timeout(_))
            ));
        }

        #[tokio::test]
        async fn known_dml_tag_narrows_result_unknown_to_data() {
            let result = run_fake_adhoc(
                "printf 'UPDATE 1\\n'; exit 7",
                "UPDATE users SET name = 'new'",
                1,
                false,
                None,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Data,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn known_select_tag_is_used_instead_of_query_prefix() {
            let result = run_fake_adhoc(
                "printf 'SELECT 1\\n'; exit 7",
                "SELECT pg_sleep(30)",
                1,
                false,
                None,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::None,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn unknown_tag_uses_metadata_scope() {
            let result = run_fake_adhoc(
                "printf 'MERGE 1\\n'; exit 7",
                "MERGE INTO users USING incoming ON users.id = incoming.id WHEN MATCHED THEN UPDATE SET name = incoming.name",
                1,
                false,
                None,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Metadata,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn complete_explicit_commit_uses_observed_dml_tag() {
            let result = run_fake_adhoc(
                "printf 'M\\nBEGIN\\nM\\nUPDATE 1\\nM\\nCOMMIT\\n'; exit 7",
                "BEGIN; UPDATE users SET name = 'new'; COMMIT",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Data,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn incomplete_multi_statement_response_uses_metadata_scope() {
            let result = run_fake_adhoc(
                "printf 'M\\nBEGIN\\nM\\nUPDATE 1\\n'; printf 'connection to server was lost\\n' >&2; exit 1",
                "BEGIN; UPDATE users SET name = 'new'; COMMIT",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Metadata,
                    source,
                }) if matches!(source.as_ref(), DbOperationError::ConnectionLost(_))
            ));
        }

        #[tokio::test]
        async fn committed_change_is_refreshed_before_a_later_definitive_error() {
            let result = run_fake_adhoc(
                "printf 'M\\nBEGIN\\nM\\nUPDATE 1\\nM\\nCOMMIT\\nM\\n'; printf 'ERROR:  23505: duplicate key value violates unique constraint\\n' >&2; exit 1",
                "BEGIN; UPDATE users SET name = 'new'; COMMIT; INSERT INTO users(id) VALUES (1)",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Data,
                    source,
                }) if matches!(source.as_ref(), DbOperationError::QueryFailed(_))
            ));
        }

        #[tokio::test]
        async fn explicit_commit_before_returning_syntax_error_still_refreshes() {
            let result = run_fake_adhoc(
                "printf 'M\\nBEGIN\\nM\\nUPDATE 1\\nM\\nCOMMIT\\nM\\n'; printf 'ERROR:  42601: syntax error at or near RETURNING\\n' >&2; exit 3",
                "BEGIN; UPDATE users SET name = 'new'; COMMIT; INSERT INTO users(id) VALUES (1) RETURNING",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Data,
                    source,
                }) if matches!(source.as_ref(), DbOperationError::QueryFailed(_))
            ));
        }

        #[tokio::test]
        async fn rolled_back_change_stays_a_definitive_error() {
            let result = run_fake_adhoc(
                "printf 'M\\nBEGIN\\nM\\nUPDATE 1\\nM\\nROLLBACK\\nM\\n'; printf 'ERROR:  23505: duplicate key value violates unique constraint\\n' >&2; exit 1",
                "BEGIN; UPDATE users SET name = 'new'; ROLLBACK; INSERT INTO users(id) VALUES (1)",
                1,
                false,
                Some("M"),
            )
            .await;

            assert!(matches!(result, Err(DbOperationError::QueryFailed(_))));
        }
    }

    #[cfg(unix)]
    mod write_execution {
        use std::process::Stdio;

        use tokio::process::Command;

        use crate::app::ports::outbound::{ConnectionFailureKind, DbOperationError};
        use crate::domain::{RefreshScope, WriteExecutionResult};

        use crate::adapters::postgres::PostgresAdapter;

        async fn run_fake_write(
            script: &str,
            timeout_secs: u64,
            read_only: bool,
        ) -> Result<WriteExecutionResult, DbOperationError> {
            let mut command = Command::new("sh");
            command
                .args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let output =
                PostgresAdapter::collect_output_with_phase(&mut command, None, timeout_secs)
                    .await
                    .map_err(|error| error.into_write_error(read_only))?;
            PostgresAdapter::write_result_from_output(&output)
        }

        #[tokio::test]
        async fn spawn_failure_stays_a_normal_error() {
            let mut command = Command::new("/nonexistent/sabiql-cf03-psql");
            let error = PostgresAdapter::collect_output_with_phase(&mut command, None, 1)
                .await
                .expect_err("spawn should fail");

            assert!(matches!(
                &error,
                super::super::PsqlExecutionFailure::BeforeSpawn(
                    DbOperationError::CommandNotFound { .. }
                )
            ));
            assert!(matches!(
                error.into_write_error(false),
                DbOperationError::CommandNotFound { .. }
            ));
        }

        #[tokio::test]
        async fn authentication_and_certificate_rejection_stay_normal_errors() {
            let auth = run_fake_write(
                "printf 'FATAL: password authentication failed\\n' >&2; exit 2",
                1,
                false,
            )
            .await;
            assert!(matches!(
                auth,
                Err(DbOperationError::ConnectionFailedWithKind {
                    kind: ConnectionFailureKind::Auth,
                    ..
                })
            ));

            let tls = run_fake_write(
                "printf 'psql: error: SSL error: certificate verify failed\\n' >&2; exit 2",
                1,
                false,
            )
            .await;
            assert!(matches!(tls, Err(DbOperationError::QueryFailed(_))));
        }

        #[tokio::test]
        async fn tls_transport_drop_is_result_unknown() {
            let result = run_fake_write(
                "printf 'psql: error: SSL SYSCALL error: EOF detected\\n' >&2; exit 2",
                1,
                false,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }

        #[tokio::test]
        async fn bare_psql_connection_failure_status_is_result_unknown() {
            let result = run_fake_write("exit 2", 1, false).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange {
                    refresh_scope: RefreshScope::Data,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn constraint_violation_stays_a_normal_error() {
            let result = run_fake_write(
                "printf 'ERROR:  23503: violates foreign key constraint\\n' >&2; exit 1",
                1,
                false,
            )
            .await;

            assert!(matches!(result, Err(DbOperationError::QueryFailed(_))));
        }

        #[tokio::test]
        async fn statement_timeout_stays_a_normal_error() {
            let result = run_fake_write(
                "printf 'ERROR:  57014: canceling statement due to statement timeout\\n' >&2; exit 1",
                1,
                false,
            )
            .await;

            assert!(matches!(result, Err(DbOperationError::Timeout(_))));
        }

        #[tokio::test]
        async fn connection_lost_sqlstate_is_result_unknown() {
            let result = run_fake_write(
                "printf 'ERROR:  08006: connection to server was lost\\n' >&2; exit 1",
                1,
                false,
            )
            .await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }

        #[tokio::test]
        async fn output_followed_by_nonzero_exit_is_result_unknown() {
            let result = run_fake_write("printf 'UPDATE 1\\n'; exit 7", 1, false).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }

        #[tokio::test]
        async fn signal_after_start_is_result_unknown() {
            let result = run_fake_write("kill -TERM $$", 1, false).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }

        #[tokio::test]
        async fn outer_timeout_is_result_unknown() {
            let result = run_fake_write("exec sleep 30", 0, false).await;

            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }

        #[tokio::test]
        async fn read_only_outer_timeout_does_not_refresh_a_write() {
            let result = run_fake_write("exec sleep 30", 0, true).await;

            assert!(matches!(result, Err(DbOperationError::Timeout(_))));
        }

        #[tokio::test]
        async fn normal_tag_succeeds_and_parse_failure_is_result_unknown() {
            let success = run_fake_write("printf 'UPDATE 1\\n'", 1, false)
                .await
                .expect("command tag should parse");
            assert_eq!(success.affected_rows, 1);

            let parse_failure = run_fake_write("printf 'not a command tag\\n'", 1, false).await;
            assert!(matches!(
                parse_failure,
                Err(DbOperationError::QueryFailedAfterChange { .. })
            ));
        }
    }

    mod write_command_tag {
        use rstest::rstest;

        #[rstest]
        #[case::update("UPDATE 1\n", 1)]
        #[case::delete("DELETE 3\n", 3)]
        #[case::insert("INSERT 0 10\n", 10)]
        #[case::select("SELECT 1\n", 1)]
        #[case::zero_rows("UPDATE 0", 0)]
        #[case::large_number("DELETE 1000000", 1_000_000)]
        fn parse_affected_rows_returns_count(#[case] stdout: &str, #[case] expected: usize) {
            assert_eq!(
                super::super::PostgresAdapter::parse_affected_rows_with_source(stdout),
                Ok(expected)
            );
        }

        #[rstest]
        #[case("FOOBAR")]
        #[case("UPDATE abc")]
        #[case("")]
        fn parse_affected_rows_rejects_invalid_output(#[case] stdout: &str) {
            assert!(
                super::super::PostgresAdapter::parse_affected_rows_with_source(stdout).is_err()
            );
        }
    }
}
