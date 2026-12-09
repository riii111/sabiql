use crate::app::ports::outbound::DbOperationError;
use crate::domain::connection::PostgresEndpoint;
use crate::domain::{
    Column, DatabaseMetadata, Schema, Table, TableKindInfo, TableSignatureSnapshot,
    TableStorageAttributes, TableSummary,
};

use super::PostgresAdapter;
use super::dsn::database_name;
use crate::domain::connection::postgres_conninfo;

fn extract_primary_key(columns: &[Column]) -> Option<Vec<String>> {
    let pk_cols: Vec<String> = columns
        .iter()
        .filter(|c| c.is_primary_key())
        .map(|c| c.name.clone())
        .collect();
    if pk_cols.is_empty() {
        None
    } else {
        Some(pk_cols)
    }
}

fn postgres_table_not_found(schema: &str, table: &str) -> DbOperationError {
    DbOperationError::ObjectMissing(format!("PostgreSQL table not found: {schema}.{table}"))
}

impl PostgresAdapter {
    pub async fn fetch_metadata(
        &self,
        endpoint: &PostgresEndpoint,
    ) -> Result<DatabaseMetadata, DbOperationError> {
        let dsn = postgres_conninfo(endpoint);
        let json = self
            .execute_raw_output(&dsn, &Self::metadata_query())
            .await?;
        let ParsedMetadata {
            schemas,
            tables,
            effective_user,
        } = parse_metadata(&json)?;
        let mut metadata = DatabaseMetadata::new(database_name(endpoint));
        metadata.effective_user = effective_user;
        metadata.schemas = schemas;
        metadata.table_summaries = tables;

        Ok(metadata)
    }

    pub async fn fetch_effective_user(
        &self,
        endpoint: &PostgresEndpoint,
    ) -> Result<Option<String>, DbOperationError> {
        let raw_user = self
            .execute_raw_output(&postgres_conninfo(endpoint), "SELECT current_user")
            .await?;
        let user = raw_user.trim();
        Ok((!user.is_empty()).then(|| user.to_string()))
    }

    pub async fn fetch_table_signatures(
        &self,
        endpoint: &PostgresEndpoint,
    ) -> Result<TableSignatureSnapshot, DbOperationError> {
        let json = self
            .execute_raw_output(&postgres_conninfo(endpoint), Self::table_signatures_query())
            .await?;
        Ok(TableSignatureSnapshot {
            signatures: Self::parse_table_signatures(&json)?,
        })
    }

    pub async fn fetch_table_detail(
        &self,
        endpoint: &PostgresEndpoint,
        schema: &str,
        table: &str,
    ) -> Result<Table, DbOperationError> {
        let query = Self::table_detail_query(schema, table);
        let json = self
            .execute_raw_output(&postgres_conninfo(endpoint), &query)
            .await?;
        let (exists, columns, indexes, foreign_keys, rls, triggers, table_info) =
            Self::parse_table_detail_combined(&json)?;
        if !exists {
            return Err(postgres_table_not_found(schema, table));
        }
        let primary_key = extract_primary_key(&columns);

        Ok(Table {
            schema: schema.to_string(),
            name: table.to_string(),
            owner: table_info.owner,
            columns,
            primary_key,
            foreign_keys,
            indexes,
            rls,
            triggers,
            row_count_estimate: table_info.row_count_estimate,
            comment: table_info.comment,
            source_ddl: None,
            storage_attributes: TableStorageAttributes::default(),
            kind_info: TableKindInfo::default(),
        })
    }

    pub async fn fetch_table_columns_and_fks_batch(
        &self,
        endpoint: &PostgresEndpoint,
        tables: &[(String, String)],
    ) -> Result<Vec<Table>, DbOperationError> {
        if tables.is_empty() {
            return Ok(Vec::new());
        }
        let query = Self::batch_table_columns_and_fks_query(tables);
        let json = self
            .execute_batch_metadata_sql(&postgres_conninfo(endpoint), &query)
            .await?;
        #[derive(serde::Deserialize)]
        struct Row {
            schema: String,
            name: String,
            detail: serde_json::Value,
        }
        let rows: Vec<Row> = serde_json::from_str(&json)?;
        let mut details = Vec::with_capacity(rows.len());
        for row in rows {
            let (exists, columns, foreign_keys) =
                Self::parse_table_columns_and_fks(&row.detail.to_string())?;
            if !exists {
                continue;
            }
            let primary_key = extract_primary_key(&columns);
            details.push(Table {
                schema: row.schema,
                name: row.name,
                owner: None,
                columns,
                primary_key,
                foreign_keys,
                indexes: Vec::new(),
                rls: None,
                triggers: Vec::new(),
                row_count_estimate: None,
                comment: None,
                source_ddl: None,
                storage_attributes: TableStorageAttributes::default(),
                kind_info: TableKindInfo::default(),
            });
        }
        Ok(details)
    }

    pub async fn fetch_table_columns_and_fks(
        &self,
        endpoint: &PostgresEndpoint,
        schema: &str,
        table: &str,
    ) -> Result<Table, DbOperationError> {
        let query = Self::table_columns_and_fks_query(schema, table);
        let json = self
            .execute_raw_output(&postgres_conninfo(endpoint), &query)
            .await?;
        let (exists, columns, foreign_keys) = Self::parse_table_columns_and_fks(&json)?;
        if !exists {
            return Err(postgres_table_not_found(schema, table));
        }
        let primary_key = extract_primary_key(&columns);

        Ok(Table {
            schema: schema.to_string(),
            name: table.to_string(),
            owner: None,
            columns,
            primary_key,
            foreign_keys,
            indexes: Vec::new(),
            rls: None,
            triggers: Vec::new(),
            row_count_estimate: None,
            comment: None,
            source_ddl: None,
            storage_attributes: TableStorageAttributes::default(),
            kind_info: TableKindInfo::default(),
        })
    }
}

struct ParsedMetadata {
    schemas: Vec<Schema>,
    tables: Vec<TableSummary>,
    effective_user: Option<String>,
}

fn parse_metadata(json: &str) -> Result<ParsedMetadata, DbOperationError> {
    let value: serde_json::Value = serde_json::from_str(json)?;
    let object = value.as_object().ok_or_else(|| {
        DbOperationError::QueryFailed(
            "combined metadata response must be a JSON object".to_string(),
        )
    })?;
    let schemas = object.get("schemas").ok_or_else(|| {
        DbOperationError::QueryFailed("combined metadata response is missing schemas".to_string())
    })?;
    let tables = object.get("tables").ok_or_else(|| {
        DbOperationError::QueryFailed("combined metadata response is missing tables".to_string())
    })?;
    let schemas = PostgresAdapter::parse_schemas(&serde_json::to_string(schemas)?)?;
    let tables = PostgresAdapter::parse_tables(&serde_json::to_string(tables)?)?;
    let effective_user = value
        .get("effective_user")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|user| !user.is_empty())
        .map(str::to_string);
    Ok(ParsedMetadata {
        schemas,
        tables,
        effective_user,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ports::outbound::AccessMode;
    use crate::domain::RefreshScope;
    use crate::domain::connection::{PostgresConnectionConfig, SslMode};
    use url::Url;

    const DEFAULT_TEST_DSN: &str = "postgres://dev:dev@localhost:5433/testdb";

    fn postgres_test_dsn() -> PostgresEndpoint {
        let dsn = std::env::var("SABIQL_TEST_DSN").unwrap_or_else(|_| DEFAULT_TEST_DSN.to_string());
        let url = Url::parse(&dsn).expect("SABIQL_TEST_DSN must be a PostgreSQL URL");
        let decode = |value: &str| urlencoding::decode(value).unwrap().into_owned();
        let host = url.host_str().unwrap_or_default();
        let host = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);
        let ssl_mode = url.query_pairs().find(|(key, _)| key == "sslmode").map_or(
            SslMode::Prefer,
            |(_, value)| {
                SslMode::all_variants()
                    .iter()
                    .copied()
                    .find(|mode| mode.as_str() == value)
                    .expect("SABIQL_TEST_DSN has an unsupported sslmode")
            },
        );
        PostgresEndpoint::Settings(PostgresConnectionConfig::new(
            decode(host),
            url.port().unwrap_or(5432),
            decode(url.path().strip_prefix('/').unwrap_or_default()),
            decode(url.username()),
            decode(url.password().unwrap_or_default()),
            ssl_mode,
        ))
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn batch_returns_multiple_relations_and_omits_missing_ones() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_test_dsn();
        let schema = unique_schema_name();
        let unusual_name = "odd\n\\! not_a_command";
        adapter.execute_adhoc(&dsn, &format!(
            "CREATE SCHEMA \"{schema}\"; CREATE TABLE \"{schema}\".parent (id integer PRIMARY KEY); CREATE TABLE \"{schema}\".child (id integer, parent_id integer REFERENCES \"{schema}\".parent(id)); CREATE TABLE \"{schema}\".\"{unusual_name}\" (id integer); DO $$ BEGIN FOR n IN 1..1800 LOOP EXECUTE format('CREATE TABLE %I.%I (id integer)', '{schema}', 'bulk_' || lpad(n::text, 5, '0') || repeat('x', 40)); END LOOP; END $$;"
        ), AccessMode::ReadWrite).await.unwrap();
        let mut tables = vec![
            (schema.clone(), "parent".into()),
            (schema.clone(), "child".into()),
            (schema.clone(), "missing".into()),
            (schema.clone(), unusual_name.into()),
        ];
        tables
            .extend((1..=1800).map(|n| (schema.clone(), format!("bulk_{n:05}{}", "x".repeat(40)))));
        assert!(PostgresAdapter::batch_table_columns_and_fks_query(&tables).len() > 131_072);
        let result = adapter
            .fetch_table_columns_and_fks_batch(&dsn, &tables)
            .await;
        adapter
            .execute_adhoc(
                &dsn,
                &format!("DROP SCHEMA \"{schema}\" CASCADE"),
                AccessMode::ReadWrite,
            )
            .await
            .unwrap();
        let details = result.unwrap();
        assert_eq!(details.len(), 1803);
        assert!(details.iter().any(|table| table.name == unusual_name));
        let parent = details.iter().find(|table| table.name == "parent").unwrap();
        assert_eq!(
            parent.primary_key.as_deref(),
            Some(["id".to_string()].as_slice())
        );
        let child = details.iter().find(|table| table.name == "child").unwrap();
        assert_eq!(child.columns.len(), 2);
        assert_eq!(child.foreign_keys.len(), 1);
        assert_eq!(child.foreign_keys[0].to_table, "parent");
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL, tracked: #133"]
    async fn timeout_with_pg_sleep_returns_timeout_error() {
        let adapter = PostgresAdapter { timeout_secs: 1 };
        let dsn = postgres_test_dsn();
        let error = adapter
            .execute_adhoc(&dsn, "SELECT pg_sleep(5)", AccessMode::ReadOnly)
            .await
            .unwrap_err();
        assert!(matches!(error, DbOperationError::Timeout(_)), "{error:?}");

        let error = adapter
            .execute_adhoc(&dsn, "SELECT pg_sleep(5)", AccessMode::ReadWrite)
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                DbOperationError::QueryFailedAfterChange {
                    ref source,
                    refresh_scope: RefreshScope::Metadata,
                } if matches!(source.as_ref(), DbOperationError::Timeout(_))
            ),
            "{error:?}"
        );
    }

    fn unique_schema_name() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        format!("sabiql_elt024_{}_{}", std::process::id(), nanos)
    }

    fn assert_object_missing(
        result: Result<Table, DbOperationError>,
        context: &str,
    ) -> Result<(), String> {
        match result {
            Err(DbOperationError::ObjectMissing(_)) => Ok(()),
            other => Err(format!("{context} returned {other:?}")),
        }
    }

    fn assert_permission_denied(
        result: Result<Table, DbOperationError>,
        context: &str,
    ) -> Result<(), String> {
        match result {
            Err(DbOperationError::PermissionDenied(_)) => Ok(()),
            other => Err(format!("{context} returned {other:?}")),
        }
    }

    fn dsn_with_credentials(
        dsn: &PostgresEndpoint,
        username: &str,
        password: &str,
        database: &str,
    ) -> Result<PostgresEndpoint, String> {
        match dsn {
            PostgresEndpoint::Settings(config) => {
                let mut config = config.clone();
                config.username = username.to_string();
                config.password = password.to_string();
                config.database = database.to_string();
                Ok(PostgresEndpoint::Settings(config))
            }
            PostgresEndpoint::Uri(_) | PostgresEndpoint::Service(_) => {
                Err("expected PostgreSQL test settings".to_string())
            }
        }
    }

    #[test]
    fn combined_metadata_parses_tables_schemas_and_effective_user() {
        let ParsedMetadata {
            schemas,
            tables,
            effective_user,
        } = parse_metadata(
            r#"{
                "schemas": [{"name": "public"}],
                "tables": [{
                    "schema": "public",
                    "name": "users",
                    "row_count_estimate": 4,
                    "has_rls": true
                }],
                "effective_user": " app_user "
            }"#,
        )
        .unwrap();

        assert_eq!(schemas[0].name, "public");
        assert_eq!(tables[0].qualified_name(), "public.users");
        assert_eq!(tables[0].row_count_estimate, Some(4));
        assert_eq!(effective_user.as_deref(), Some("app_user"));
    }

    #[test]
    fn combined_metadata_rejects_non_object_response() {
        assert!(matches!(
            parse_metadata("[]"),
            Err(DbOperationError::QueryFailed(_))
        ));
    }

    #[test]
    fn combined_metadata_rejects_missing_required_field() {
        assert!(matches!(
            parse_metadata(r#"{"schemas": []}"#),
            Err(DbOperationError::QueryFailed(_))
        ));
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn provider_classifies_full_and_light_missing_relations_without_losing_empty_tables() {
        let adapter = PostgresAdapter::new();
        let dsn = postgres_test_dsn();
        let schema = unique_schema_name();
        let qualified = |table: &str| format!(r#""{schema}"."{table}""#);

        let setup = format!(
            r#"
            CREATE SCHEMA "{schema}";
            CREATE TABLE {} (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
            CREATE POLICY public_read ON {} FOR SELECT TO PUBLIC USING (true);
            CREATE TABLE {} (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
            CREATE TABLE {} ();
            CREATE TABLE {} (id INTEGER);
            CREATE TABLE {} (id INTEGER);
            "#,
            qualified("existing_full"),
            qualified("existing_full"),
            qualified("existing_light"),
            qualified("zero_columns"),
            qualified("drop_full"),
            qualified("drop_light"),
        );
        let setup_result = adapter
            .execute_adhoc(&dsn, &setup, AccessMode::ReadWrite)
            .await
            .map_err(|error| error.to_string());

        let test_result: Result<(), String> = match setup_result {
            Ok(_) => {
                async {
                    let full = adapter
                        .fetch_table_detail(&dsn, &schema, "existing_full")
                        .await
                        .map_err(|error| format!("full existing fetch failed: {error}"))?;
                    if full.columns.len() != 2 || full.owner.is_none() || full.rls.is_none() {
                        return Err(format!("unexpected full existing table: {full:?}"));
                    }

                    let policies = &full.rls.as_ref().expect("RLS metadata").policies;
                    if policies.len() != 1 || policies[0].name != "public_read" || !policies[0].roles.is_empty() {
                        return Err(format!("unexpected PUBLIC policy: {policies:?}"));
                    }

                    let light = adapter
                        .fetch_table_columns_and_fks(&dsn, &schema, "existing_light")
                        .await
                        .map_err(|error| format!("light existing fetch failed: {error}"))?;
                    if light.columns.len() != 2 {
                        return Err(format!("unexpected light existing table: {light:?}"));
                    }

                    let full_zero = adapter
                        .fetch_table_detail(&dsn, &schema, "zero_columns")
                        .await
                        .map_err(|error| format!("full zero-column fetch failed: {error}"))?;
                    if !full_zero.columns.is_empty()
                        || full_zero.owner.is_none()
                        || full_zero.rls.is_none()
                    {
                        return Err(format!("unexpected full zero-column table: {full_zero:?}"));
                    }

                    let light_zero = adapter
                        .fetch_table_columns_and_fks(&dsn, &schema, "zero_columns")
                        .await
                        .map_err(|error| format!("light zero-column fetch failed: {error}"))?;
                    if !light_zero.columns.is_empty() {
                        return Err(format!(
                            "unexpected light zero-column table: {light_zero:?}"
                        ));
                    }

                    assert_object_missing(
                        adapter
                            .fetch_table_detail(&dsn, &schema, "missing_full")
                            .await,
                        "full missing relation",
                    )?;
                    assert_object_missing(
                        adapter
                            .fetch_table_columns_and_fks(&dsn, &schema, "missing_light")
                            .await,
                        "light missing relation",
                    )?;

                    adapter
                        .execute_adhoc(
                            &dsn,
                            &format!("DROP TABLE {}", qualified("drop_full")),
                            AccessMode::ReadWrite,
                        )
                        .await
                        .map_err(|error| format!("drop full fixture failed: {error}"))?;
                    assert_object_missing(
                        adapter.fetch_table_detail(&dsn, &schema, "drop_full").await,
                        "full relation after drop",
                    )?;

                    adapter
                        .execute_adhoc(
                            &dsn,
                            &format!("DROP TABLE {}", qualified("drop_light")),
                            AccessMode::ReadWrite,
                        )
                        .await
                        .map_err(|error| format!("drop light fixture failed: {error}"))?;
                assert_object_missing(
                    adapter
                        .fetch_table_columns_and_fks(&dsn, &schema, "drop_light")
                        .await,
                        "light relation after drop",
                    )
                    ?;

                    let permission_role = format!("{schema}_role");
                    let permission_database = format!("{schema}_db");
                    let permission_password = "sabiql_elt024_password";
                    adapter
                        .execute_adhoc(
                            &dsn,
                            &format!(
                                "CREATE ROLE \"{permission_role}\" LOGIN PASSWORD '{permission_password}'"
                            ),
                            AccessMode::ReadWrite,
                        )
                        .await
                        .map_err(|error| format!("permission role setup failed: {error}"))?;
                    adapter
                        .execute_adhoc(
                            &dsn,
                            &format!("CREATE DATABASE \"{permission_database}\""),
                            AccessMode::ReadWrite,
                        )
                        .await
                        .map_err(|error| format!("permission database setup failed: {error}"))?;
                    adapter
                        .execute_adhoc(
                            &dsn,
                            &format!(
                                "REVOKE CONNECT ON DATABASE \"{permission_database}\" FROM PUBLIC"
                            ),
                            AccessMode::ReadWrite,
                        )
                        .await
                        .map_err(|error| format!("permission ACL setup failed: {error}"))?;

                    let permission_dsn = dsn_with_credentials(
                        &dsn,
                        &permission_role,
                        permission_password,
                        &permission_database,
                    )?;
                    assert_permission_denied(
                        adapter
                            .fetch_table_detail(&permission_dsn, &schema, "existing_full")
                            .await,
                        "full permission failure",
                    )?;
                    assert_permission_denied(
                        adapter
                            .fetch_table_columns_and_fks(
                                &permission_dsn,
                                &schema,
                                "existing_light",
                            )
                            .await,
                        "light permission failure",
                    )
                }
                .await
            }
            Err(error) => Err(error),
        };

        let cleanup_result = adapter
            .execute_adhoc(
                &dsn,
                &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
                AccessMode::ReadWrite,
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string());
        let permission_database = format!("{schema}_db");
        let permission_role = format!("{schema}_role");
        let permission_database_cleanup = adapter
            .execute_adhoc(
                &dsn,
                &format!("DROP DATABASE IF EXISTS \"{permission_database}\""),
                AccessMode::ReadWrite,
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string());
        let permission_role_cleanup = adapter
            .execute_adhoc(
                &dsn,
                &format!("DROP ROLE IF EXISTS \"{permission_role}\""),
                AccessMode::ReadWrite,
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string());

        match (
            test_result,
            cleanup_result,
            permission_database_cleanup,
            permission_role_cleanup,
        ) {
            (Ok(()), Ok(()), Ok(()), Ok(())) => {}
            (Err(test_error), Ok(()), Ok(()), Ok(())) => panic!("{test_error}"),
            (Ok(()), cleanup_schema, cleanup_database, cleanup_role) => {
                panic!(
                    "cleanup failed: schema={cleanup_schema:?}; database={cleanup_database:?}; role={cleanup_role:?}"
                )
            }
            (Err(test_error), cleanup_schema, cleanup_database, cleanup_role) => {
                panic!(
                    "test failed: {test_error}; cleanup failed: schema={cleanup_schema:?}; database={cleanup_database:?}; role={cleanup_role:?}"
                )
            }
        }
    }
}
