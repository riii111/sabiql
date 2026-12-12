use crate::domain::connection::uri::{query_values, userinfo_password};
use crate::domain::connection::{POSTGRES_SECRET_KEYS, postgres_secret_key};

pub fn mask_password(text: &str) -> String {
    let result = mask_url_passwords(text);
    let result = mask_kv_passwords(&result);
    mask_env_passwords(&result)
}

fn mask_url_passwords(text: &str) -> String {
    let mut ranges = Vec::new();
    let mut i = 0;

    while i < text.len() {
        let scheme_len = uri_scheme_len(text, i);
        if scheme_len > 0 {
            let authority_start = i + scheme_len;
            if let Some(at) = find_userinfo_terminator(text, authority_start)
                && let Some(range) = userinfo_password(text, authority_start..at)
                && !range.is_empty()
            {
                i = range.end;
                ranges.push(range);
                continue;
            }
        }

        i += text[i..].chars().next().unwrap().len_utf8();
    }

    // Locate both forms before editing: permissive userinfo can overlap a query value.
    let removed_query_delimiter = ranges.iter().any(|r| text[r.clone()].contains('?'));
    ranges.extend(query_password_ranges(text));

    ranges.sort_unstable_by_key(|range| range.start);
    ranges.dedup_by(|next, prev| {
        if next.start < prev.end {
            prev.end = prev.end.max(next.end);
            true
        } else {
            false
        }
    });
    let mut result = text.to_owned();
    for range in ranges.into_iter().rev() {
        result.replace_range(range, "****");
    }
    // Removing malformed userinfo may expose the real query delimiter.
    if removed_query_delimiter {
        for range in query_password_ranges(&result).into_iter().rev() {
            result.replace_range(range, "****");
        }
    }
    result
}

fn is_uri_secret_key(key: &str) -> bool {
    urlencoding::decode(key).is_ok_and(|key| postgres_secret_key(&key).is_some())
}

fn query_password_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    for (start, end) in uri_query_ranges(text) {
        for (key, value) in query_values(text, start..end) {
            if is_uri_secret_key(key) {
                ranges.push(value);
            }
        }
    }
    ranges
}

fn find_userinfo_terminator(text: &str, authority_start: usize) -> Option<usize> {
    let line_end = text[authority_start..]
        .find(['\n', '\r'])
        .map_or(text.len(), |offset| authority_start + offset);
    let line = &text[authority_start..line_end];
    // A query after a host or database can contain @ in its values.
    // Keep the permissive scan for malformed userinfo such as user:p?w@host.
    let at = line.rfind('@')?;
    let line = if let Some((prefix, _)) = line.split_once('?')
        && (prefix.contains(['@', '/'])
            || prefix.split(',').all(|host| {
                host.rsplit_once(':')
                    .is_none_or(|(_, port)| port.parse::<u16>().is_ok())
            }))
        && query_values(line, prefix.len() + 1..line.len())
            .any(|(key, value)| value.contains(&at) && is_uri_secret_key(key))
    {
        prefix
    } else {
        line
    };

    line.match_indices('@').rev().find_map(|(offset, _)| {
        let at = authority_start + offset;
        let host = &text[at + 1..line_end];
        (!host.starts_with([' ', '\t', '\'', '"', ','])).then_some(at)
    })
}

fn mask_kv_passwords(text: &str) -> String {
    let query_ranges = uri_query_ranges(text);
    let mut query_index = 0;
    mask_after_prefix(text, |pos| {
        let prefix_len = password_assignment_prefix_len(text, pos)?;
        while query_ranges
            .get(query_index)
            .is_some_and(|(_, end)| pos >= *end)
        {
            query_index += 1;
        }
        let in_query = query_ranges
            .get(query_index)
            .is_some_and(|(start, _)| pos >= *start);
        (!in_query).then_some(prefix_len)
    })
}

fn uri_scheme_len(text: &str, pos: usize) -> usize {
    ["postgresql://", "postgres://", "mysql://"]
        .into_iter()
        .find(|scheme| starts_with_ascii_ignore_case(text, pos, scheme))
        .map_or(0, str::len)
}

fn uri_query_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let scheme_len = uri_scheme_len(text, i);
        if scheme_len == 0 {
            i += text[i..].chars().next().unwrap().len_utf8();
            continue;
        }
        let authority_start = i + scheme_len;
        let token_end = uri_token_end(text, authority_start);
        if let Some(query_offset) = text[authority_start..token_end].find('?') {
            ranges.push((authority_start + query_offset + 1, token_end));
        }
        i = token_end;
    }
    ranges
}

fn uri_token_end(text: &str, start: usize) -> usize {
    let mut query_started = false;
    let mut key_start = None;
    let mut sensitive_value = false;
    for (offset, ch) in text[start..].char_indices() {
        let pos = start + offset;
        match ch {
            '\n' | '\r' | ' ' | '\t' | '\'' | '"' => return pos,
            '?' if !query_started => {
                query_started = true;
                key_start = Some(pos + 1);
            }
            '&' if query_started => {
                key_start = Some(pos + 1);
                sensitive_value = false;
            }
            '=' if key_start.is_some() => {
                let key = &text[key_start.take().unwrap()..pos];
                sensitive_value = is_uri_secret_key(key);
            }
            ',' if !sensitive_value => {
                let next = pos + 1;
                if password_assignment_prefix_len(text, next).is_some()
                    || uri_scheme_len(text, next) > 0
                {
                    return pos;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn mask_env_passwords(text: &str) -> String {
    const PREFIXES: &[&str] = &["PGPASSWORD=", "MYSQL_PASSWORD=", "MYSQL_PWD="];
    mask_after_prefix(text, |pos| {
        PREFIXES.iter().find_map(|prefix| {
            (has_assignment_boundary(text, pos) && starts_with_ascii_ignore_case(text, pos, prefix))
                .then_some(prefix.len())
        })
    })
}

fn starts_with_ascii_ignore_case(text: &str, pos: usize, needle: &str) -> bool {
    text.as_bytes()
        .get(pos..pos + needle.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(needle.as_bytes()))
}

fn has_assignment_boundary(text: &str, pos: usize) -> bool {
    pos == 0
        || text
            .as_bytes()
            .get(pos - 1)
            .is_some_and(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
}

fn password_assignment_prefix_len(text: &str, pos: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if let Some(key) = POSTGRES_SECRET_KEYS.iter().find(|key| {
        has_assignment_boundary(text, pos) && starts_with_ascii_ignore_case(text, pos, key)
    }) {
        let mut i = pos + key.len();
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }

        return Some(i - pos);
    }

    if !has_assignment_boundary(text, pos) {
        return None;
    }
    let mut key_end = pos;
    // Each byte of a key can occupy three percent-encoded bytes.
    let max_encoded_key_bytes = POSTGRES_SECRET_KEYS.iter().map(|key| key.len()).max()? * 3;
    while key_end - pos <= max_encoded_key_bytes
        && bytes
            .get(key_end)
            .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b'=')
    {
        key_end += 1;
    }
    if key_end - pos > max_encoded_key_bytes {
        return None;
    }
    let encoded_key = text.get(pos..key_end)?;
    let decoded_key = urlencoding::decode(encoded_key).ok()?;
    postgres_secret_key(&decoded_key)?;
    if bytes.get(key_end) != Some(&b'=') {
        return None;
    }
    let mut i = key_end + 1;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }

    Some(i - pos)
}

fn mask_after_prefix(text: &str, mut find_prefix: impl FnMut(usize) -> Option<usize>) -> String {
    let mut result = String::with_capacity(text.len());
    let mut i = 0;

    while i < text.len() {
        if let Some(prefix_len) = find_prefix(i) {
            let eq_end = i + prefix_len;
            result.push_str(&text[i..eq_end]);
            i = skip_masked_assignment_value(text, eq_end, &mut result);
        } else {
            let ch = text[i..].chars().next().unwrap();
            result.push(ch);
            i += ch.len_utf8();
        }
    }

    result
}

fn is_assignment_terminator(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b';' | b'\'' | b'"' | b',')
}

fn skip_masked_assignment_value(text: &str, value_start: usize, result: &mut String) -> usize {
    let bytes = text.as_bytes();

    if let Some(b'\'' | b'"') = bytes.get(value_start) {
        let quote = bytes[value_start];
        result.push(quote as char);
        result.push_str("****");

        let mut i = value_start + 1;
        while i < text.len() {
            let byte = bytes[i];
            if byte == b'\\' && bytes.get(i + 1).is_some() {
                i += 2;
                continue;
            }
            if byte == quote {
                if quote == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                result.push(quote as char);
                return i + 1;
            }
            if byte == b'\n' || byte == b'\r' {
                return i;
            }
            i += 1;
        }

        i
    } else {
        result.push_str("****");
        let mut i = value_start;
        while i < text.len() && !is_assignment_terminator(bytes[i]) {
            i += 1;
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("postgres://user:secret@host", "postgres://user:****@host")]
    #[case("postgres://user:p@ss@host", "postgres://user:****@host")]
    #[case(
        "postgres://user:p@ss@host:5432/db",
        "postgres://user:****@host:5432/db"
    )]
    #[case("postgres://user:p/w@host/db", "postgres://user:****@host/db")]
    #[case(
        "postgres://user:p?w@host:5432/db",
        "postgres://user:****@host:5432/db"
    )]
    #[case("postgres://user:p#w@host", "postgres://user:****@host")]
    #[case("postgres://user:p w@host", "postgres://user:****@host")]
    #[case("postgresql://user:secret@host", "postgresql://user:****@host")]
    #[case(
        "postgresql://user:secret@/db?host=/var/run/postgresql",
        "postgresql://user:****@/db?host=/var/run/postgresql"
    )]
    #[case("mysql://user:secret@host", "mysql://user:****@host")]
    #[case("mysql://user:@host", "mysql://user:@host")]
    #[case(
        "mysql://user:p@ss%23word@host:3306/db?ssl-mode=REQUIRED",
        "mysql://user:****@host:3306/db?ssl-mode=REQUIRED"
    )]
    #[case(
        "postgresql://user@host/db?pass%77ord=secret&sslmode=require",
        "postgresql://user@host/db?pass%77ord=****&sslmode=require"
    )]
    #[case(
        "postgresql://user@host/db?password=ab#cd&sslmode=require",
        "postgresql://user@host/db?password=****&sslmode=require"
    )]
    fn masks_passwords_in_urls(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(mask_password(input), expected);
    }

    #[rstest]
    #[case("password=mysecret host=localhost", "password=**** host=localhost")]
    #[case("password = mysecret host=localhost", "password = **** host=localhost")]
    #[case("password= secret host=localhost", "password= **** host=localhost")]
    #[case(
        "sslpassword=mysecret host=localhost",
        "sslpassword=**** host=localhost"
    )]
    #[case(
        "sslpassword = mysecret host=localhost",
        "sslpassword = **** host=localhost"
    )]
    #[case("PGPASSWORD=secret123 psql", "PGPASSWORD=**** psql")]
    #[case("pgpassword=secret123 psql", "pgpassword=**** psql")]
    fn masks_password_assignments(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(mask_password(input), expected);
    }

    #[rstest]
    #[case("password=secret;host=localhost", "password=****;host=localhost")]
    #[case("password=secret,host=localhost", "password=****,host=localhost")]
    #[case("password=secret' host=localhost", "password=****' host=localhost")]
    #[case("password=secret\" host=localhost", "password=****\" host=localhost")]
    #[case("password=ab#cd", "password=****")]
    #[case("password=ab&cd", "password=****")]
    #[case("password='secret' host=localhost", "password='****' host=localhost")]
    #[case(
        "password=\"secret\" host=localhost",
        "password=\"****\" host=localhost"
    )]
    #[case("password='se''cret' host=localhost", "password='****' host=localhost")]
    #[case(
        "password=\"sec\\\"ret\" host=localhost",
        "password=\"****\" host=localhost"
    )]
    fn stops_at_common_assignment_terminators(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(mask_password(input), expected);
    }

    #[rstest]
    #[case(
        "newpassword=secret host=localhost",
        "newpassword=secret host=localhost"
    )]
    #[case(
        "old_password=secret host=localhost",
        "old_password=secret host=localhost"
    )]
    #[case("xPGPASSWORD=secret psql", "xPGPASSWORD=secret psql")]
    fn ignores_non_password_boundaries(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(mask_password(input), expected);
    }

    #[rstest]
    #[case(
        "postgresql://host/db?password=abc,def&sslmode=require",
        "postgresql://host/db?password=****&sslmode=require"
    )]
    #[case(
        "postgres://host/db?sslpassword=abc,def&password=ab?cd",
        "postgres://host/db?sslpassword=****&password=****"
    )]
    #[case(
        "postgresql://host/db?oauth_client_%73ecret=abc,def",
        "postgresql://host/db?oauth_client_%73ecret=****"
    )]
    #[case("MYSQL://host/db?password=abc,def", "MYSQL://host/db?password=****")]
    #[case(
        "postgresql://host/db?password=abc,def password=outside",
        "postgresql://host/db?password=**** password=****"
    )]
    #[case(
        "postgresql://h1,h2/db?password=abc,def",
        "postgresql://h1,h2/db?password=****"
    )]
    #[case(
        "postgresql://h1,h2/db?port=5432,5433&pass%77ord=abc,def",
        "postgresql://h1,h2/db?port=5432,5433&pass%77ord=****"
    )]
    #[case(
        "postgresql:///db?host=h1,h2&password=abc,def",
        "postgresql:///db?host=h1,h2&password=****"
    )]
    #[case(
        "postgresql://u:pw@h1,h2/db?password=p@ss,more",
        "postgresql://u:****@h1,h2/db?password=****"
    )]
    #[case(
        "postgresql://h1:5432,h2/db?password=p@ss,more",
        "postgresql://h1:5432,h2/db?password=****"
    )]
    #[case(
        "postgresql://h1:5432,h2?password=p@ss,more",
        "postgresql://h1:5432,h2?password=****"
    )]
    #[case(
        "postgresql://u:p@ss?word@host/db?password=foo",
        "postgresql://u:****@host/db?password=****"
    )]
    #[case(
        "postgresql://user:p@ss?foo=bar@host/db",
        "postgresql://user:****@host/db"
    )]
    fn masks_entire_query_password_with_commas(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(mask_password(input), expected);
    }

    #[test]
    fn masks_comma_separated_uris_without_splitting_password_values() {
        assert_eq!(
            mask_password(
                "postgresql://one/db?application_name=x,postgresql://two/db?password=secret"
            ),
            "postgresql://one/db?application_name=x,postgresql://two/db?password=****"
        );
        assert_eq!(
            mask_password("postgresql://one/db?application_name=x,password=secret"),
            "postgresql://one/db?application_name=x,password=****"
        );
        assert_eq!(
            mask_password("%73%73%6c%70%61%73%73%77%6f%72%64=secret"),
            "%73%73%6c%70%61%73%73%77%6f%72%64=****"
        );
        assert_eq!(
            mask_password("postgresql://one/db?password=abc,postgresql://suffix"),
            "postgresql://one/db?password=****"
        );
        assert_eq!(
            mask_password(&format!("{} password=secret", "-".repeat(256_000))),
            format!("{} password=****", "-".repeat(256_000))
        );
    }

    #[test]
    fn preserves_long_non_uri_text_and_masks_following_assignments() {
        let plain = "x".repeat(256_000);
        let input = format!(
            "{plain} password=secret postgresql://host/db?password=abc,def password=outside"
        );

        assert_eq!(
            mask_password(&input),
            format!("{plain} password=**** postgresql://host/db?password=**** password=****")
        );
    }

    #[test]
    fn handles_multibyte_input_without_boundary_mismatch() {
        assert_eq!(
            mask_password("接続先İ password=secret"),
            "接続先İ password=****"
        );
    }
}
