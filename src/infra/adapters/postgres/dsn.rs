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

// Keep credentials out of child argv for generated conninfo and PostgreSQL URIs.
pub(super) fn take_explicit_password(dsn: &str) -> Result<Option<(String, String)>, &'static str> {
    if let Some((password, range)) = find_conninfo_part(dsn, "password") {
        if password.is_empty() {
            return Ok(None);
        }
        let mut connection = dsn.to_string();
        // An explicit empty password suppresses service/environment defaults while allowing passfile.
        connection.replace_range(range, "password=''");
        return Ok(Some((connection, password)));
    }
    take_uri_password(dsn)
}

fn take_uri_password(dsn: &str) -> Result<Option<(String, String)>, &'static str> {
    if !(dsn.starts_with("postgres://") || dsn.starts_with("postgresql://")) {
        return Ok(None);
    }

    let Some(scheme_end) = dsn.find("://") else {
        return Ok(None);
    };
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
    if let Some(at_offset) = authority.rfind('@')
        && authority[..at_offset].contains(['?', '#'])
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
                if secret_key == Some("password") && !encoded_value.is_empty() {
                    if encoded_value.contains('#') {
                        return Err(
                            "PostgreSQL URI contains an unescaped '?' or '#' in a password; percent-encode it as %3F or %23",
                        );
                    }
                    let decoded_password = decode_uri_component(encoded_value)
                        .map_err(|()| "Invalid PostgreSQL URI password encoding")?;
                    if !decoded_password.is_empty() {
                        // libpq applies later non-empty URI keywords last.
                        password = Some(decoded_password);
                    }
                    ranges.push((value_start, segment_end));
                }
            }
            segment_start = segment_end.saturating_add(1);
        }
    }

    let Some(password) = password else {
        return Ok(None);
    };
    if dsn[authority_end..].contains('#') {
        return Err(
            "PostgreSQL URI contains an unescaped '?' or '#' in a password; percent-encode it as %3F or %23",
        );
    }
    let mut connection = dsn.to_string();
    for (start, end) in ranges.into_iter().rev() {
        connection.replace_range(start..end, "");
    }
    Ok(Some((connection, password)))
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

fn find_conninfo_part(dsn: &str, key: &str) -> Option<(String, std::ops::Range<usize>)> {
    let bytes = dsn.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let key_start = i;
        while bytes
            .get(i)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            i += 1;
        }
        let candidate = &dsn[key_start..i];
        if bytes.get(i) != Some(&b'=') {
            while bytes.get(i).is_some_and(|byte| !byte.is_ascii_whitespace()) {
                i += 1;
            }
            continue;
        }
        i += 1;
        let (value, next) = parse_conninfo_value(dsn, i);
        if candidate.eq_ignore_ascii_case(key) {
            return Some((value, key_start..next));
        }
        i = next;
    }
    None
}

fn parse_conninfo_value(dsn: &str, start: usize) -> (String, usize) {
    let bytes = dsn.as_bytes();
    if bytes.get(start) == Some(&b'\'') {
        let mut value = String::new();
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' && bytes.get(i + 1).is_some() {
                let next = dsn[i + 1..].chars().next().unwrap();
                value.push(next);
                i += 1 + next.len_utf8();
            } else if bytes[i] == b'\'' {
                return (value, i + 1);
            } else {
                let ch = dsn[i..].chars().next().unwrap();
                value.push(ch);
                i += ch.len_utf8();
            }
        }
        (value, i)
    } else {
        let end = dsn[start..]
            .find(char::is_whitespace)
            .map_or(dsn.len(), |offset| start + offset);
        (dsn[start..end].to_string(), end)
    }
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
