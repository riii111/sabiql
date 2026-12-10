use std::ops::Range;

/// Byte ranges in the original URI, before percent decoding.
pub fn uri_password_fields(
    uri: &str,
    authority_start: usize,
) -> (Option<Range<usize>>, Range<usize>) {
    let tail = &uri[authority_start..];
    let authority_len = tail.find(['/', '?', '#']).unwrap_or(tail.len());
    let password = tail[..authority_len]
        .rfind('@')
        .and_then(|at| userinfo_password(uri, authority_start..authority_start + at));
    let query_start = tail
        .find('?')
        .map_or(uri.len(), |q| authority_start + q + 1);
    let query_len = uri[query_start..]
        .find('#')
        .unwrap_or(uri.len() - query_start);
    (password, query_start..query_start + query_len)
}

pub fn userinfo_password(uri: &str, userinfo: Range<usize>) -> Option<Range<usize>> {
    let colon = uri[userinfo.clone()].find(':')?;
    Some(userinfo.start + colon + 1..userinfo.end)
}

pub fn query_values(uri: &str, query: Range<usize>) -> impl Iterator<Item = (&str, Range<usize>)> {
    let mut start = query.start;
    uri[query].split('&').filter_map(move |pair| {
        let end = start + pair.len();
        start = end + 1;
        let (key, value) = pair.split_once('=')?;
        Some((key, end - value.len()..end))
    })
}
