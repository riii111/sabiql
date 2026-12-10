use crate::domain::connection::{
    ConnectionEndpoint, MySqlConnectionConfig, MySqlSslMode, MySqlTransport, PostgresEndpoint,
    normalize_mysql_host, postgres_secret_key,
};
use url::Url;

use crate::domain::{ConnectionId, DatabaseType};
use crate::model::app_state::AppState;
use crate::model::shared::input_mode::InputMode;
use crate::ports::outbound::SqlitePathValidator;

use super::cli_sqlite::{
    CliSqliteActivateError, CliSqliteResolveError, CliSqliteTarget, activate_cli_sqlite_connection,
    resolve_cli_sqlite_target,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliUriTarget {
    id: ConnectionId,
    name: String,
    endpoint: ConnectionEndpoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliConnectionTarget {
    SQLite(CliSqliteTarget),
    Uri(Box<CliUriTarget>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliConnectionResolveError {
    #[error("{0}")]
    SQLite(#[from] CliSqliteResolveError),
    #[error(
        "Unsupported connection target; use a SQLite path, sqlite:// DSN, PostgreSQL/MySQL URI, or --connection-env NAME"
    )]
    UnsupportedFormat,
    #[error("Invalid {0} connection URI")]
    InvalidUri(&'static str),
    #[error("MySQL connection URI requires a database name")]
    MissingMySqlDatabase,
    #[error("Invalid {0} connection URI: encode unescaped '?' or '#' as %3F or %23")]
    AmbiguousUri(&'static str),
    #[error("Connection environment variable {0} is not set or empty")]
    EnvironmentVariableUnavailable(String),
}

#[derive(Debug, thiserror::Error)]
pub enum CliConnectionActivateError {
    #[error("{0}")]
    SQLite(#[from] CliSqliteActivateError),
}

impl CliUriTarget {
    fn parse(input: &str) -> Result<Self, CliConnectionResolveError> {
        let dsn = input.trim();
        let Some((scheme, remainder)) = dsn.split_once("://") else {
            return Err(CliConnectionResolveError::UnsupportedFormat);
        };
        let (database_type, label) = match scheme {
            "postgres" | "postgresql" => (DatabaseType::PostgreSQL, "PostgreSQL"),
            "mysql" => (DatabaseType::MySQL, "MySQL"),
            _ => return Err(CliConnectionResolveError::UnsupportedFormat),
        };
        if remainder.is_empty() || dsn.chars().any(|character| character == '\0') {
            return Err(CliConnectionResolveError::InvalidUri(label));
        }
        reject_ambiguous_uri_delimiters(dsn, label)?;

        let parsed = Url::parse(dsn).ok();
        let endpoint = if database_type == DatabaseType::MySQL {
            let url = parsed
                .as_ref()
                .ok_or(CliConnectionResolveError::InvalidUri("MySQL"))?;
            ConnectionEndpoint::MySQL(parse_mysql_dsn(url, remainder)?)
        } else {
            ConnectionEndpoint::PostgreSQL(PostgresEndpoint::Uri(dsn.to_owned()))
        };
        let host = parsed
            .as_ref()
            .and_then(Url::host_str)
            .filter(|host| !host.is_empty());
        let name = match (host, endpoint.selected_database()) {
            (Some(host), Some(database)) => format!("{host}/{database}"),
            (Some(host), None) => host.to_string(),
            (None, Some(database)) => database.to_string(),
            (None, None) => label.to_string(),
        };

        Ok(Self {
            id: stable_cli_connection_id(dsn),
            name,
            endpoint,
        })
    }
}

fn parse_mysql_dsn(
    url: &Url,
    remainder: &str,
) -> Result<MySqlConnectionConfig, CliConnectionResolveError> {
    let invalid = || CliConnectionResolveError::InvalidUri("MySQL");
    let host = url.host_str().filter(|host| !host.is_empty());
    // URL parsing normalizes dot segments. Validate the supplied database path before that can select a different database.
    let authority_and_path = remainder.split(['?', '#']).next().unwrap_or_default();
    let path = authority_and_path
        .split_once('/')
        .map_or("", |(_, path)| path);
    let database_name = path.strip_suffix('/').unwrap_or(path);
    if path == "/" || database_name.contains('/') {
        return Err(invalid());
    }
    if database_name.is_empty() {
        return Err(CliConnectionResolveError::MissingMySqlDatabase);
    }
    let mut config = MySqlConnectionConfig::new(
        normalize_mysql_host(host.unwrap_or("localhost")),
        url.port().unwrap_or(3306),
        Some(decode_url_component(database_name)?),
        decode_url_component(url.username())?,
        decode_url_component(url.password().unwrap_or_default())?,
        MySqlSslMode::default(),
    );
    let mut seen = std::collections::HashSet::new();
    for (key, value) in url.query_pairs() {
        if !seen.insert(key.clone()) {
            continue;
        }
        match key.as_ref() {
            "ssl-mode" => config.ssl_mode = value.parse().map_err(|_| invalid())?,
            "ssl-ca" => config.ssl_ca = Some(value.into_owned()),
            "ssl-cert" => config.ssl_cert = Some(value.into_owned()),
            "ssl-key" => config.ssl_key = Some(value.into_owned()),
            "server-public-key-path" => config.server_public_key_path = Some(value.into_owned()),
            "get-server-public-key" => {
                config.get_server_public_key = value.parse().map_err(|_| invalid())?;
            }
            "enable-cleartext-plugin" => {
                config.enable_cleartext_plugin = value.parse().map_err(|_| invalid())?;
            }
            "transport" => config.transport = value.parse().map_err(|_| invalid())?,
            "transport-path" => config.transport_path = Some(value.into_owned()),
            _ => return Err(invalid()),
        }
    }
    if host.is_none()
        && (config.transport != MySqlTransport::UnixSocket
            || config
                .transport_path
                .as_deref()
                .is_none_or(|path| path.trim().is_empty()))
    {
        return Err(invalid());
    }
    if !config.ssl_mode.uses_ca() {
        config.ssl_ca = None;
    }
    Ok(config)
}

fn decode_url_component(value: &str) -> Result<String, CliConnectionResolveError> {
    urlencoding::decode(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| CliConnectionResolveError::InvalidUri("MySQL"))
}

fn reject_ambiguous_uri_delimiters(
    dsn: &str,
    label: &'static str,
) -> Result<(), CliConnectionResolveError> {
    let Some(scheme_end) = dsn.find("://") else {
        return Err(CliConnectionResolveError::InvalidUri(label));
    };
    let authority_start = scheme_end + 3;
    let authority_end = dsn[authority_start..]
        .find('/')
        .map_or(dsn.len(), |offset| authority_start + offset);
    let authority = &dsn[authority_start..authority_end];
    if let Some(at) = authority.find('@')
        && authority[..at].contains(['?', '#'])
    {
        return Err(CliConnectionResolveError::AmbiguousUri(label));
    }

    let query_start = dsn[authority_start..]
        .find('?')
        .map(|offset| authority_start + offset + 1);
    if let Some(query_start) = query_start {
        let query = &dsn[query_start..];
        if query.contains('#') {
            return Err(CliConnectionResolveError::AmbiguousUri(label));
        }
    }
    Ok(())
}

fn stable_cli_connection_id(dsn: &str) -> ConnectionId {
    let identity = redact_uri_passwords(dsn);
    let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, identity.as_bytes());
    ConnectionId::from_string(format!("cli-uri-{id}"))
}

fn redact_uri_passwords(uri: &str) -> String {
    let Some(scheme_end) = uri.find("://") else {
        return uri.to_string();
    };
    let authority_start = scheme_end + 3;
    let authority_end = uri[authority_start..]
        .find(['/', '?', '#'])
        .map_or(uri.len(), |offset| authority_start + offset);
    let mut ranges = Vec::new();
    let authority = &uri[authority_start..authority_end];
    if let Some(at_offset) = authority.rfind('@') {
        let userinfo_end = authority_start + at_offset;
        if let Some(colon_offset) = authority[..at_offset].find(':') {
            ranges.push((authority_start + colon_offset + 1, userinfo_end));
        }
    }

    if let Some(query_offset) = uri[authority_end..].find('?') {
        let query_start = authority_end + query_offset + 1;
        let query_end = uri[query_start..]
            .find('#')
            .map_or(uri.len(), |offset| query_start + offset);
        let query = &uri[query_start..query_end];
        let mut segment_start = query_start;
        for segment in query.split('&') {
            let segment_end = segment_start + segment.len();
            if let Some(equal_offset) = segment.find('=') {
                let key = &segment[..equal_offset];
                let is_password =
                    urlencoding::decode(key).is_ok_and(|key| postgres_secret_key(&key).is_some());
                if is_password {
                    ranges.push((segment_start + equal_offset + 1, segment_end));
                }
            }
            segment_start = segment_end.saturating_add(1);
        }
    }

    let mut redacted = uri.to_string();
    for (start, end) in ranges.into_iter().rev() {
        redacted.replace_range(start..end, "");
    }
    redacted
}

pub fn resolve_cli_connection_target(
    input: &str,
    validator: &impl SqlitePathValidator,
) -> Result<CliConnectionTarget, CliConnectionResolveError> {
    let input = input.trim();
    if let Some((scheme, _)) = input.split_once("://") {
        return match scheme {
            "postgres" | "postgresql" | "mysql" => Ok(CliConnectionTarget::Uri(Box::new(
                CliUriTarget::parse(input)?,
            ))),
            "sqlite" => Ok(CliConnectionTarget::SQLite(resolve_cli_sqlite_target(
                input, validator,
            )?)),
            _ => Err(CliConnectionResolveError::UnsupportedFormat),
        };
    }
    if input.starts_with("service=") {
        return Err(CliConnectionResolveError::UnsupportedFormat);
    }
    Ok(CliConnectionTarget::SQLite(resolve_cli_sqlite_target(
        input, validator,
    )?))
}

pub fn resolve_cli_connection_env(
    name: &str,
    validator: &impl SqlitePathValidator,
) -> Result<CliConnectionTarget, CliConnectionResolveError> {
    resolve_env_uri(name, std::env::var(name).ok(), validator)
}

fn resolve_env_uri(
    name: &str,
    value: Option<String>,
    validator: &impl SqlitePathValidator,
) -> Result<CliConnectionTarget, CliConnectionResolveError> {
    let value = value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| CliConnectionResolveError::EnvironmentVariableUnavailable(name.into()))?;
    let value = value.trim();
    let Some((scheme, _)) = value.split_once("://") else {
        return Err(CliConnectionResolveError::UnsupportedFormat);
    };
    if !matches!(scheme, "postgres" | "postgresql" | "mysql") {
        return Err(CliConnectionResolveError::UnsupportedFormat);
    }
    resolve_cli_connection_target(value, validator)
}

pub fn activate_cli_connection(
    state: &mut AppState,
    target: &CliConnectionTarget,
    validator: &impl SqlitePathValidator,
) -> Result<(), CliConnectionActivateError> {
    match target {
        CliConnectionTarget::SQLite(target) => {
            activate_cli_sqlite_connection(state, target, validator)?;
        }
        CliConnectionTarget::Uri(target) => {
            state
                .session
                .activate_cli_endpoint(&target.id, &target.name, target.endpoint.clone());
            state.modal.set_mode(InputMode::Normal);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::effect::Effect;
    use crate::domain::SqlitePathError;
    use crate::update::{action::Action, reducer::reduce};
    use std::time::Instant;

    struct AcceptingValidator;

    impl SqlitePathValidator for AcceptingValidator {
        fn validate_database_path(&self, _path: &str) -> Result<(), SqlitePathError> {
            Ok(())
        }

        fn canonicalize_database_path(
            &self,
            path: &str,
        ) -> Result<std::path::PathBuf, SqlitePathError> {
            Ok(path.into())
        }
    }

    #[test]
    fn routes_sqlite_paths_to_existing_target() {
        let target = resolve_cli_connection_target("data.db", &AcceptingValidator).unwrap();

        assert!(matches!(target, CliConnectionTarget::SQLite(_)));
    }

    #[test]
    fn accepts_postgres_uri_schemes() {
        for scheme in ["postgres", "postgresql"] {
            let target = resolve_cli_connection_target(
                &format!("{scheme}://user:secret@localhost/app"),
                &AcceptingValidator,
            )
            .unwrap();

            let CliConnectionTarget::Uri(target) = target else {
                panic!("expected URI target");
            };
            assert_eq!(target.endpoint.engine(), DatabaseType::PostgreSQL);
            assert_eq!(target.name, "localhost");
            assert!(!format!("{target:?}").contains("secret"));
        }
    }

    #[test]
    fn reuses_uri_connection_id_without_password() {
        let first = resolve_cli_connection_target(
            "mysql://user:first-secret@localhost/app",
            &AcceptingValidator,
        )
        .unwrap();
        let second = resolve_cli_connection_target(
            "mysql://user:second-secret@localhost/app",
            &AcceptingValidator,
        )
        .unwrap();

        let (CliConnectionTarget::Uri(first), CliConnectionTarget::Uri(second)) = (first, second)
        else {
            panic!("expected URI targets");
        };
        assert_eq!(first.id, second.id);
        assert!(!first.id.as_str().contains(':'));
    }

    #[rstest::rstest]
    #[case("password")]
    #[case("oauth_client_%73ecret")]
    fn pathless_uri_query_password_is_redacted_from_debug_and_identity(#[case] key: &str) {
        let first = resolve_cli_connection_target(
            &format!("postgresql://user@localhost?{key}=first@secret"),
            &AcceptingValidator,
        )
        .unwrap();
        let second = resolve_cli_connection_target(
            &format!("postgresql://user@localhost?{key}=second-secret"),
            &AcceptingValidator,
        )
        .unwrap();
        let (CliConnectionTarget::Uri(first), CliConnectionTarget::Uri(second)) = (first, second)
        else {
            panic!("expected URI targets");
        };

        assert_eq!(first.id, second.id);
        assert!(!format!("{first:?}").contains("first@secret"));
    }

    #[test]
    fn rejects_unsupported_input_without_echoing_it() {
        let result = resolve_cli_connection_target(
            "redis://user:secret@example.com/db",
            &AcceptingValidator,
        );

        assert!(matches!(
            result,
            Err(CliConnectionResolveError::UnsupportedFormat)
        ));
        assert!(!result.unwrap_err().to_string().contains("secret"));
    }

    #[test]
    fn rejects_keyword_conninfo_from_environment_without_echoing_value() {
        let result = resolve_env_uri(
            "DB_URI",
            Some("host=db password=synthetic-secret".into()),
            &AcceptingValidator,
        );

        let Err(error) = result else {
            panic!("keyword conninfo should be rejected")
        };
        assert!(matches!(
            &error,
            CliConnectionResolveError::UnsupportedFormat
        ));
        assert!(!error.to_string().contains("synthetic-secret"));
    }

    #[test]
    fn trims_environment_uri_before_scheme_validation() {
        let target = resolve_env_uri(
            "DB_URI",
            Some("  postgresql://host/db?oauth_client_secret=synthetic-value  ".into()),
            &AcceptingValidator,
        )
        .unwrap();

        assert!(!format!("{target:?}").contains("synthetic-value"));
    }

    #[test]
    fn accepts_question_mark_in_query_password_without_exposing_it() {
        let first = resolve_cli_connection_target(
            "postgresql://host/db?password=ab?cd",
            &AcceptingValidator,
        )
        .unwrap();
        let second = resolve_cli_connection_target(
            "postgresql://host/db?password=another",
            &AcceptingValidator,
        )
        .unwrap();
        let (CliConnectionTarget::Uri(first), CliConnectionTarget::Uri(second)) = (first, second)
        else {
            panic!("expected URI targets");
        };

        assert_eq!(first.id, second.id);
        assert!(!format!("{first:?}").contains("ab?cd"));
    }

    #[test]
    fn rejects_unescaped_uri_delimiters_without_echoing_credentials() {
        for uri in [
            "postgresql://user:pa?ss@localhost/db",
            "postgresql://user@localhost/db?password=ab#cd",
            "mysql://user:pa#ss@localhost/db",
        ] {
            let result = resolve_cli_connection_target(uri, &AcceptingValidator);
            let Err(error) = result else {
                panic!("ambiguous URI delimiters should be rejected")
            };
            assert!(matches!(&error, CliConnectionResolveError::AmbiguousUri(_)));
            let error = error.to_string();
            assert!(!error.contains("pa?ss"));
            assert!(!error.contains("ab#cd"));
            assert!(error.contains("%3F") && error.contains("%23"));
        }
    }

    #[test]
    fn accepts_encoded_uri_delimiters_and_preserves_ipv6_socket_and_multihost_forms() {
        for uri in [
            "postgresql://user:pa%3Fss%23word@[::1]:5432/db",
            "postgresql://user:secret@/db?host=%2Fvar%2Frun%2Fpostgresql",
            "postgresql://user:secret@host1,host2/db",
        ] {
            let result = resolve_cli_connection_target(uri, &AcceptingValidator);
            assert!(result.is_ok(), "{uri}");
        }
    }

    #[rstest::rstest]
    #[case("accounts/archive")]
    #[case("accounts/../archive")]
    #[case("accounts/%2e%2e/archive")]
    #[case("/")]
    fn rejects_extra_mysql_path_segments(#[case] path: &str) {
        let uri = format!("mysql://host/{path}");

        assert!(matches!(
            resolve_cli_connection_target(&uri, &AcceptingValidator),
            Err(CliConnectionResolveError::InvalidUri("MySQL"))
        ));
    }

    #[test]
    fn accepts_hostless_mysql_socket_with_a_path() {
        let target = CliUriTarget::parse(
            "mysql:///app?transport=UNIX_SOCKET&transport-path=%2Ftmp%2Fmysql.sock",
        )
        .unwrap();
        let ConnectionEndpoint::MySQL(config) = target.endpoint else {
            panic!("expected MySQL");
        };
        assert_eq!(config.database.as_deref(), Some("app"));
        assert_eq!(config.transport, MySqlTransport::UnixSocket);
        assert_eq!(config.transport_path.as_deref(), Some("/tmp/mysql.sock"));
    }

    #[rstest::rstest]
    #[case("mysql:///app")]
    #[case("mysql:///app?transport=UNIX_SOCKET")]
    #[case("mysql:///app?transport=TCP&transport-path=%2Ftmp%2Fmysql.sock")]
    fn rejects_hostless_mysql_uri_without_a_socket(#[case] uri: &str) {
        assert_eq!(
            CliUriTarget::parse(uri),
            Err(CliConnectionResolveError::InvalidUri("MySQL"))
        );
    }

    #[rstest::rstest]
    #[case("mysql://root@localhost")]
    #[case("mysql://root@localhost/")]
    fn requires_mysql_database_at_startup(#[case] uri: &str) {
        assert_eq!(
            CliUriTarget::parse(uri),
            Err(CliConnectionResolveError::MissingMySqlDatabase)
        );
    }

    #[test]
    fn mysql_uri_decodes_database_once_and_uses_first_option_values() {
        let target = resolve_cli_connection_target(
            "mysql://host/my%252Fdb/?ssl-ca=%2Fca&ssl-mode=VERIFY_CA&ssl-mode=invalid&get-server-public-key=true&get-server-public-key=invalid",
            &AcceptingValidator,
        )
        .unwrap();

        let CliConnectionTarget::Uri(target) = target else {
            panic!("expected URI")
        };
        let ConnectionEndpoint::MySQL(config) = target.endpoint else {
            panic!("expected MySQL")
        };
        assert_eq!(target.name, "host/my%2Fdb");
        assert_eq!(config.database.as_deref(), Some("my%2Fdb"));
        assert_eq!(config.ssl_mode, MySqlSslMode::VerifyCa);
        assert_eq!(config.ssl_ca.as_deref(), Some("/ca"));
        assert!(config.get_server_public_key);
    }

    #[test]
    fn activates_mysql_uri_as_an_ephemeral_connection() {
        let target = resolve_cli_connection_target(
            "mysql://user:secret@localhost/app?ssl-mode=REQUIRED",
            &AcceptingValidator,
        )
        .unwrap();
        let CliConnectionTarget::Uri(uri_target) = &target else {
            panic!("expected URI target");
        };
        assert_eq!(uri_target.endpoint.engine(), DatabaseType::MySQL);
        assert_eq!(uri_target.endpoint.selected_database(), Some("app"));
        assert_eq!(uri_target.name, "localhost/app");
        assert!(!format!("{uri_target:?}").contains("secret"));
        let mut state = AppState::new("test".to_string());

        activate_cli_connection(&mut state, &target, &AcceptingValidator).unwrap();

        assert_eq!(
            state.session.active_database_type(),
            Some(DatabaseType::MySQL)
        );
        assert_eq!(state.session.active_database(), Some("app"));
        assert!(state.session.is_ephemeral_connection());
        let now = Instant::now();
        let effects = reduce(&mut state, Action::TryConnect, now);
        let (target, run_id) = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::ProbeMySqlConnection { target, run_id } => Some((target, run_id)),
                _ => None,
            })
            .expect("CLI MySQL connection must start a probe");
        reduce(
            &mut state,
            Action::MySqlConnectionProbed {
                target,
                run_id,
                outcome: Ok(0),
            },
            now,
        );
        assert!(state.session.is_ephemeral_connection());
        assert!(state.connections().is_empty());
        assert_eq!(state.input_mode(), InputMode::Normal);
    }
}
