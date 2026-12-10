use crate::domain::connection::postgres_secret_key;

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
    if let Some(at_offset) = authority_path.find('@')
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
                let secret_key = postgres_secret_key(&key);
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

    #[test]
    fn extracts_pathless_query_password_containing_at_sign() {
        let (connection, password) =
            take_uri_password("postgresql://user@host?password=p@ss").unwrap();
        assert_eq!(connection, "postgresql://user@host?password=");
        assert_eq!(password.as_deref(), Some("p@ss"));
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
