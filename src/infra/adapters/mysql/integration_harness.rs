use crate::adapters::mysql::MySqlAdapter;
use crate::adapters::mysql::test_support::run_mysql_cli_query_for_test;
#[cfg(unix)]
use crate::adapters::mysql::test_support::run_mysql_cli_script_for_test;
use sabiql_app::ports::outbound::{AccessMode, DbOperationError};
use sabiql_domain::connection::{
    ConnectionEndpoint, ConnectionProfile, MySqlConnectionConfig, MySqlSslMode,
};
use sabiql_domain::{QueryResult, Table};

pub const MYSQL_FIXTURE_TABLE: &str = "mysql_cli_fixture";

pub struct MySqlTestDb {
    adapter: MySqlAdapter,
    config: MySqlConnectionConfig,
    endpoint: ConnectionEndpoint,
}

impl MySqlTestDb {
    pub fn setup() -> Result<Self, DbOperationError> {
        let config = mysql_integration_config();
        let profile = ConnectionProfile::new_mysql(
            "mysql-integration",
            config.host.clone(),
            config.port,
            config.database.clone(),
            config.username.clone(),
            config.password.clone(),
            config.ssl_mode,
        )
        .map_err(|error| DbOperationError::ConnectionFailed(error.to_string()))?;
        let adapter = MySqlAdapter::new();
        let config = profile.config.as_mysql().unwrap().clone();
        let endpoint = ConnectionEndpoint::from(&profile.config);
        Ok(Self {
            adapter,
            config,
            endpoint,
        })
    }

    pub fn adapter(&self) -> &MySqlAdapter {
        &self.adapter
    }

    pub fn config(&self) -> &MySqlConnectionConfig {
        &self.config
    }

    pub fn endpoint(&self) -> &ConnectionEndpoint {
        &self.endpoint
    }

    pub async fn read_only(&self, sql: &str) -> Result<QueryResult, DbOperationError> {
        self.adapter
            .execute_adhoc(&self.config, sql, AccessMode::ReadOnly)
            .await
    }

    pub async fn read_write(&self, sql: &str) -> Result<QueryResult, DbOperationError> {
        self.adapter
            .execute_adhoc(&self.config, sql, AccessMode::ReadWrite)
            .await
    }

    pub async fn detail(&self, schema: &str, table: &str) -> Result<Table, DbOperationError> {
        self.adapter
            .fetch_table_detail(&self.config, schema, table)
            .await
    }

    pub async fn global_sql_mode(&self) -> Result<String, String> {
        self.run_cli("SELECT @@GLOBAL.sql_mode")
            .await
            .map(|output| output.trim().to_string())
    }

    pub async fn set_global_sql_mode(&self, sql_mode: &str) -> Result<(), String> {
        let escaped = sql_mode.replace('\'', "''");
        self.run_cli(&format!("SET GLOBAL sql_mode = '{escaped}'"))
            .await
            .map(|_| ())
    }

    async fn run_cli(&self, query: &str) -> Result<String, String> {
        run_mysql_cli_query_for_test(&self.config, query)
            .await
            .map_err(|error| error.to_string())
    }

    #[cfg(unix)]
    pub async fn run_pty_script(&self, script: &str) -> Result<Vec<u8>, String> {
        run_mysql_cli_script_for_test(self.config(), script)
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn run_cli_script(&self, script: &str) -> Result<String, String> {
        self.run_cli(script).await
    }
}

pub async fn with_mysql_test_db(test: impl AsyncFnOnce(&MySqlTestDb) -> Result<(), String>) {
    let db = MySqlTestDb::setup().unwrap();
    let result = test(&db).await;
    if let Err(error) = result {
        panic!("{error}");
    }
}

fn mysql_config(
    ssl_mode: MySqlSslMode,
    env: impl Fn(&str) -> Option<String>,
) -> MySqlConnectionConfig {
    MySqlConnectionConfig::new(
        env("SABIQL_MYSQL_TEST_HOST").unwrap_or_else(|| "host.docker.internal".to_string()),
        env("SABIQL_MYSQL_TEST_PORT")
            .and_then(|port| port.parse().ok())
            .unwrap_or(3306),
        Some(env("SABIQL_MYSQL_TEST_DATABASE").unwrap_or_else(|| "sabiql_test".to_string())),
        env("SABIQL_MYSQL_TEST_USER").unwrap_or_else(|| "sabiql_test_runner".to_string()),
        env("SABIQL_MYSQL_TEST_PASSWORD").unwrap_or_else(|| "p a#ss;=\"word".to_string()),
        ssl_mode,
    )
}

fn mysql_integration_config_with_env(
    env: impl Fn(&str) -> Option<String>,
) -> MySqlConnectionConfig {
    mysql_config(MySqlSslMode::Disabled, &env)
        .with_server_public_key_path(env("SABIQL_MYSQL_TEST_SERVER_PUBLIC_KEY"))
}

pub fn mysql_integration_config() -> MySqlConnectionConfig {
    mysql_integration_config_with_env(|name| std::env::var(name).ok())
}

pub fn mysql_cache_miss_config() -> MySqlConnectionConfig {
    let mut config = mysql_integration_config();
    config.username = std::env::var("SABIQL_MYSQL_TEST_CACHE_MISS_USER")
        .unwrap_or_else(|_| "sabiql_cache_miss_runner".to_string());
    config.password = std::env::var("SABIQL_MYSQL_TEST_CACHE_MISS_PASSWORD")
        .unwrap_or_else(|_| "sabiql-cache-miss".to_string());
    config
}

fn mysql_tls_config_with_env(env: impl Fn(&str) -> Option<String>) -> MySqlConnectionConfig {
    mysql_config(MySqlSslMode::VerifyCa, &env).with_tls_paths(
        Some(env("SABIQL_MYSQL_TEST_SSL_CA").expect("TLS CA path")),
        Some(env("SABIQL_MYSQL_TEST_SSL_CERT").expect("TLS client certificate path")),
        Some(env("SABIQL_MYSQL_TEST_SSL_KEY").expect("TLS client key path")),
    )
}

pub fn mysql_tls_config() -> MySqlConnectionConfig {
    mysql_tls_config_with_env(|name| std::env::var(name).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_lookup<'a>(
        values: &'a HashMap<&'a str, &'a str>,
    ) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| values.get(name).map(|value| (*value).to_string())
    }

    fn assert_common_fields_equal(left: &MySqlConnectionConfig, right: &MySqlConnectionConfig) {
        assert_eq!(left.host, right.host);
        assert_eq!(left.port, right.port);
        assert_eq!(left.database, right.database);
        assert_eq!(left.username, right.username);
        assert_eq!(left.password, right.password);
    }

    #[test]
    fn mysql_config_uses_the_same_defaults_for_both_ssl_modes() {
        let values = HashMap::from([
            ("SABIQL_MYSQL_TEST_SSL_CA", "/tmp/ca.pem"),
            ("SABIQL_MYSQL_TEST_SSL_CERT", "/tmp/client-cert.pem"),
            ("SABIQL_MYSQL_TEST_SSL_KEY", "/tmp/client-key.pem"),
        ]);
        let integration = mysql_integration_config_with_env(env_lookup(&values));
        let tls = mysql_tls_config_with_env(env_lookup(&values));

        assert_common_fields_equal(&integration, &tls);
        assert_eq!(integration.host, "host.docker.internal");
        assert_eq!(integration.port, 3306);
        assert_eq!(integration.database.as_deref(), Some("sabiql_test"));
        assert_eq!(integration.username, "sabiql_test_runner");
        assert_eq!(integration.password, "p a#ss;=\"word");
        assert_eq!(integration.ssl_mode, MySqlSslMode::Disabled);
        assert_eq!(tls.ssl_mode, MySqlSslMode::VerifyCa);
    }

    #[test]
    fn wrappers_share_env_values_and_keep_tls_specific_settings() {
        let values = HashMap::from([
            ("SABIQL_MYSQL_TEST_HOST", "mysql.example.test"),
            ("SABIQL_MYSQL_TEST_PORT", "13306"),
            ("SABIQL_MYSQL_TEST_DATABASE", "fixture_database"),
            ("SABIQL_MYSQL_TEST_USER", "fixture_user"),
            ("SABIQL_MYSQL_TEST_PASSWORD", "fixture_password"),
            (
                "SABIQL_MYSQL_TEST_SERVER_PUBLIC_KEY",
                "/tmp/server-public-key.pem",
            ),
            ("SABIQL_MYSQL_TEST_SSL_CA", "/tmp/ca.pem"),
            ("SABIQL_MYSQL_TEST_SSL_CERT", "/tmp/client-cert.pem"),
            ("SABIQL_MYSQL_TEST_SSL_KEY", "/tmp/client-key.pem"),
        ]);
        let env = env_lookup(&values);
        let integration = mysql_integration_config_with_env(&env);
        let tls = mysql_tls_config_with_env(&env);

        assert_common_fields_equal(&integration, &tls);
        assert_eq!(integration.ssl_mode, MySqlSslMode::Disabled);
        assert_eq!(
            integration.server_public_key_path.as_deref(),
            Some("/tmp/server-public-key.pem")
        );
        assert_eq!(tls.ssl_mode, MySqlSslMode::VerifyCa);
        assert_eq!(tls.ssl_ca.as_deref(), Some("/tmp/ca.pem"));
        assert_eq!(tls.ssl_cert.as_deref(), Some("/tmp/client-cert.pem"));
        assert_eq!(tls.ssl_key.as_deref(), Some("/tmp/client-key.pem"));
    }
}
