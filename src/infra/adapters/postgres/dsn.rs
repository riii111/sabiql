use crate::domain::connection::PostgresEndpoint;

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    reason = "Every PostgreSQL endpoint must specify its reported database name."
)]
pub(super) fn database_name(endpoint: &PostgresEndpoint) -> String {
    match endpoint {
        PostgresEndpoint::Uri(uri) => uri
            .split_once("://")
            .and_then(|(_, rest)| rest.split(['?', '#']).next()?.split_once('/'))
            .map(|(_, name)| name)
            .filter(|name| !name.is_empty())
            .map_or_else(
                || "unknown".into(),
                |name| {
                    urlencoding::decode(name)
                        .unwrap_or_else(|_| name.into())
                        .into_owned()
                },
            ),
        PostgresEndpoint::Settings(config) => {
            let name = config.database.trim();
            if name.is_empty() {
                "unknown".to_string()
            } else {
                name.to_string()
            }
        }
        PostgresEndpoint::Service(name) => name.clone(),
    }
}

pub(super) fn quote_conninfo_value(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

pub(super) fn take_uri_password(dsn: &str) -> Result<(String, Option<String>), &'static str> {
    let scheme_end = dsn
        .find("://")
        .filter(|end| matches!(&dsn[..*end], "postgres" | "postgresql"))
        .ok_or("Invalid PostgreSQL connection URI")?;
    let authority_start = scheme_end + 3;
    let authority_path_end = dsn[authority_start..]
        .find('/')
        .map_or(dsn.len(), |offset| authority_start + offset);
    let authority_path = &dsn[authority_start..authority_path_end];
    let authority_end = dsn[authority_start..]
        .find(['/', '?', '#'])
        .map_or(dsn.len(), |offset| authority_start + offset);
    let authority = &dsn[authority_start..authority_end];
    if let Some(at_offset) = authority_path.rfind('@')
        && authority_path[..at_offset].contains(['?', '#'])
    {
        return Err(
            "PostgreSQL URI contains an unescaped '?' or '#' in userinfo; percent-encode it as %3F or %23",
        );
    }
    let mut password = None;
    let mut ranges = Vec::new();

    if let Some(at_offset) = authority.rfind('@') {
        let userinfo = &authority[..at_offset];
        if let Some(colon_offset) = userinfo.find(':') {
            let password_start = authority_start + colon_offset + 1;
            let password_end = authority_start + at_offset;
            let encoded_password = &dsn[password_start..password_end];
            if !encoded_password.is_empty() {
                password = Some(
                    decode_uri_component(encoded_password)
                        .map_err(|()| "Invalid PostgreSQL URI password encoding")?,
                );
                ranges.push((authority_start + colon_offset, password_end));
            }
        }
    }

    if let Some(query_offset) = dsn[authority_end..].find('?') {
        let query_start = authority_end + query_offset + 1;
        let query_end = dsn[query_start..]
            .find('#')
            .map_or(dsn.len(), |offset| query_start + offset);
        let query = &dsn[query_start..query_end];
        let mut segment_start = query_start;
        for segment in query.split('&') {
            let segment_end = segment_start + segment.len();
            if let Some(equal_offset) = segment.find('=') {
                let key = decode_uri_component(&segment[..equal_offset])
                    .map_err(|()| "Invalid PostgreSQL URI parameter encoding")?;
                let value_start = segment_start + equal_offset + 1;
                let encoded_value = &dsn[value_start..segment_end];
                let secret_key = crate::domain::connection::postgres_secret_key(&key);
                if !encoded_value.is_empty() {
                    match secret_key {
                        Some("sslpassword") => {
                            return Err(
                                "PostgreSQL URI sslpassword cannot be passed securely to psql",
                            );
                        }
                        Some("oauth_client_secret") => {
                            return Err(
                                "PostgreSQL URI oauth_client_secret cannot be passed securely to psql",
                            );
                        }
                        _ => {}
                    }
                }
                if secret_key == Some("password") {
                    password = Some(
                        decode_uri_component(encoded_value)
                            .map_err(|()| "Invalid PostgreSQL URI password encoding")?,
                    );
                    ranges.push((value_start, segment_end));
                }
            }
            segment_start = segment_end.saturating_add(1);
        }
    }

    if !ranges.is_empty() && dsn[authority_end..].contains('#') {
        return Err(
            "PostgreSQL URI contains an unescaped '?' or '#' in a password; percent-encode it as %3F or %23",
        );
    }
    let mut connection = dsn.to_string();
    for (start, end) in ranges.into_iter().rev() {
        connection.replace_range(start..end, "");
    }
    Ok((connection, password.filter(|value| !value.is_empty())))
}

pub(super) fn add_uri_password_file(dsn: &str, passfile: &str) -> String {
    let separator = if dsn.contains('?') { '&' } else { '?' };
    format!(
        "{dsn}{separator}password=&passfile={}",
        urlencoding::encode(passfile)
    )
}

fn decode_uri_component(value: &str) -> Result<String, ()> {
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if bytes
                .get(i + 1)
                .is_none_or(|byte| !byte.is_ascii_hexdigit())
                || bytes
                    .get(i + 2)
                    .is_none_or(|byte| !byte.is_ascii_hexdigit())
            {
                return Err(());
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    urlencoding::decode(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::connection::{ConnectionProfile, SslMode};

    mod reported_database_name {
        use super::*;
        use rstest::rstest;

        fn database_name_for_settings(database: &str) -> String {
            let profile = ConnectionProfile::new_postgres(
                "Test",
                "localhost",
                5432,
                database,
                "user",
                "secret",
                SslMode::Prefer,
            )
            .unwrap();
            database_name(&PostgresEndpoint::Settings(
                profile.config.as_postgres().unwrap().clone(),
            ))
        }

        fn database_name_for_service(service_name: &str) -> String {
            let endpoint = PostgresEndpoint::Service(service_name.to_string());
            database_name(&endpoint)
        }

        #[rstest]
        #[case::inner_spaces("my db", "my db")]
        #[case::surrounding_spaces("  padded  ", "padded")]
        #[case::single_quote("it's", "it's")]
        #[case::backslash("C:\\db", "C:\\db")]
        #[case::slash("my/db", "my/db")]
        fn saved_settings_report_the_trimmed_database_name(
            #[case] database: &str,
            #[case] expected: &str,
        ) {
            assert_eq!(database_name_for_settings(database), expected);
        }

        #[test]
        fn saved_settings_keep_percent_sequences_in_the_database_name() {
            assert_eq!(database_name_for_settings("a%20b"), "a%20b");
        }

        #[rstest]
        #[case::empty("")]
        #[case::whitespace("   ")]
        fn saved_settings_without_a_database_report_unknown(#[case] database: &str) {
            assert_eq!(database_name_for_settings(database), "unknown");
        }

        #[test]
        fn service_connections_report_the_service_name() {
            assert_eq!(database_name_for_service("my service"), "my service");
        }
    }

    mod uri_password_file {
        use super::*;

        #[test]
        fn forces_explicit_passwords_to_the_generated_file_after_service_and_uri_passfile() {
            let dsn = "postgresql://user@localhost/db?service=sample&passfile=%2Fmissing%2Fservice.pgpass";
            let rewritten = add_uri_password_file(dsn, "/tmp/sabiql pass.pgpass");

            assert_eq!(
                rewritten,
                "postgresql://user@localhost/db?service=sample&passfile=%2Fmissing%2Fservice.pgpass&password=&passfile=%2Ftmp%2Fsabiql%20pass.pgpass"
            );
        }
    }
}
