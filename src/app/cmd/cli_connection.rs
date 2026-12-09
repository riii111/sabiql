use crate::domain::connection::{
    ConnectionEndpoint, MySqlConnectionConfig, MySqlSslMode, PostgresEndpoint, normalize_mysql_host,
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

        let endpoint = if database_type == DatabaseType::MySQL {
            ConnectionEndpoint::MySQL(parse_mysql_dsn(dsn)?)
        } else {
            ConnectionEndpoint::PostgreSQL(PostgresEndpoint::Uri(dsn.to_owned()))
        };
        let parsed = Url::parse(dsn).ok();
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

fn parse_mysql_dsn(dsn: &str) -> Result<MySqlConnectionConfig, CliConnectionResolveError> {
    let url = Url::parse(dsn).map_err(|_| CliConnectionResolveError::InvalidUri("MySQL"))?;
    if url.scheme() != "mysql" {
        return Err(CliConnectionResolveError::InvalidUri("MySQL"));
    }
    for (key, _) in url.query_pairs() {
        if !matches!(
            key.as_ref(),
            "ssl-mode"
                | "ssl-ca"
                | "ssl-cert"
                | "ssl-key"
                | "server-public-key-path"
                | "get-server-public-key"
                | "enable-cleartext-plugin"
                | "transport"
                | "transport-path"
        ) {
            return Err(CliConnectionResolveError::InvalidUri("MySQL"));
        }
    }
    let host = url
        .host_str()
        .ok_or(CliConnectionResolveError::InvalidUri("MySQL"))?;
    let host = normalize_mysql_host(host);
    let username = decode_url_component(url.username())?;
    let password = decode_url_component(url.password().unwrap_or_default())?;
    let database = url
        .path_segments()
        .and_then(|mut segments| segments.next())
        .filter(|segment| !segment.is_empty())
        .map(decode_url_component)
        .transpose()?;
    let ssl_mode = url
        .query_pairs()
        .find_map(|(key, value)| (key == "ssl-mode").then(|| parse_ssl_mode(&value)))
        .transpose()?
        .unwrap_or_default();
    let ssl_ca = ssl_mode.uses_ca().then(|| {
        url.query_pairs()
            .find_map(|(key, value)| (key == "ssl-ca").then(|| value.into_owned()))
    });
    let ssl_ca = ssl_ca.flatten();
    let ssl_cert = url
        .query_pairs()
        .find_map(|(key, value)| (key == "ssl-cert").then(|| value.into_owned()));
    let ssl_key = url
        .query_pairs()
        .find_map(|(key, value)| (key == "ssl-key").then(|| value.into_owned()));
    let server_public_key_path = url
        .query_pairs()
        .find_map(|(key, value)| (key == "server-public-key-path").then(|| value.into_owned()));
    let get_server_public_key = url
        .query_pairs()
        .find_map(|(key, value)| (key == "get-server-public-key").then(|| value.into_owned()))
        .map(|value| match value.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(CliConnectionResolveError::InvalidUri("MySQL")),
        })
        .transpose()?
        .unwrap_or(false);
    let enable_cleartext_plugin = url
        .query_pairs()
        .find_map(|(key, value)| (key == "enable-cleartext-plugin").then(|| value.into_owned()))
        .map(|value| match value.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(CliConnectionResolveError::InvalidUri("MySQL")),
        })
        .transpose()?
        .unwrap_or(false);
    let transport = url
        .query_pairs()
        .find_map(|(key, value)| (key == "transport").then(|| value.parse()))
        .transpose()
        .map_err(|_: String| CliConnectionResolveError::InvalidUri("MySQL"))?
        .unwrap_or_default();
    let transport_path = url
        .query_pairs()
        .find_map(|(key, value)| (key == "transport-path").then(|| value.into_owned()));

    Ok(MySqlConnectionConfig {
        transport,
        transport_path,
        host,
        port: url.port().unwrap_or(3306),
        database,
        username,
        password,
        ssl_mode,
        ssl_ca,
        ssl_cert,
        ssl_key,
        server_public_key_path,
        get_server_public_key,
        enable_cleartext_plugin,
    })
}

fn parse_ssl_mode(value: &str) -> Result<MySqlSslMode, CliConnectionResolveError> {
    value
        .parse()
        .map_err(|_| CliConnectionResolveError::InvalidUri("MySQL"))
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
    if let Some(at) = authority.rfind('@')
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
                let is_password = urlencoding::decode(key).is_ok_and(|key| {
                    crate::domain::connection::postgres_secret_key(&key).is_some()
                });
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
    let value = std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| CliConnectionResolveError::EnvironmentVariableUnavailable(name.into()))?;
    let value = value.trim();
    let Some((scheme, _)) = value.split_once("://") else {
        return Err(CliConnectionResolveError::UnsupportedFormat);
    };
    if !matches!(scheme, "postgres" | "postgresql" | "mysql") {
        return Err(CliConnectionResolveError::UnsupportedFormat);
    }
    let target = resolve_cli_connection_target(value, validator)?;
    Ok(target)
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
        let variable = format!("SABIQL_TEST_URI_{}", uuid::Uuid::new_v4());
        unsafe {
            std::env::set_var(
                &variable,
                format!("postgresql://user@localhost?{key}=first-secret"),
            );
        }
        let first = resolve_cli_connection_env(&variable, &AcceptingValidator);
        unsafe { std::env::remove_var(&variable) };
        let first = first.unwrap();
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
        assert!(!format!("{first:?}").contains("first-secret"));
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
        let variable = format!("SABIQL_TEST_URI_{}", uuid::Uuid::new_v4());
        unsafe { std::env::set_var(&variable, "host=db password=synthetic-secret") };
        let result = resolve_cli_connection_env(&variable, &AcceptingValidator);
        unsafe { std::env::remove_var(&variable) };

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
        let variable = format!("SABIQL_TEST_URI_{}", uuid::Uuid::new_v4());
        unsafe { std::env::set_var(&variable, "  postgresql://host/db?password=ab?cd  ") };
        let result = resolve_cli_connection_env(&variable, &AcceptingValidator);
        unsafe { std::env::remove_var(&variable) };

        assert!(result.is_ok());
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
