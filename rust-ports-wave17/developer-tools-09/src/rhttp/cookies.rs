//! Cookies that servers set for a domain, kept from one request to the next as RFC 6265 describes.
//! Like in the original, a cookie without a domain is not kept. They are session keys, so they are
//! saved encrypted.
use crate::secrets;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tezbar_extension_sdk::ExtensionContext;
use url::Url;

const SECRET: &str = "cookies";
const MOST: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    domain: String,
    name: String,
    value: String,
    path: String,
    secure: bool,
    /// Seconds since 1970. Without it the cookie stays until it is cleared.
    until: Option<i64>,
}

fn within(host: &str, domain: &str) -> bool {
    host == domain || (host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.')) && host.parse::<std::net::IpAddr>().is_err())
}

/// The path of the cookie covers that of the request.
fn covers(cookie: &str, path: &str) -> bool {
    path == cookie || path.strip_prefix(cookie).is_some_and(|rest| cookie.ends_with('/') || rest.starts_with('/'))
}

fn moment(raw: &str) -> Option<i64> {
    // Older servers write "21-Oct-2015".
    let plain = raw.trim().replace('-', " ");
    DateTime::parse_from_rfc2822(&plain).ok().map(|at| at.timestamp())
}

/// A `Set-Cookie` line of the server at `url`.
fn parse(raw: &str, url: &Url, now: DateTime<Utc>) -> Option<Cookie> {
    let mut parts = raw.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    let host = url.host_str()?.to_lowercase();
    let (mut domain, mut path, mut secure, mut until, mut age) = (String::new(), "/".to_owned(), false, None, None);
    for part in parts {
        let (key, given) = part.split_once('=').unwrap_or((part, ""));
        let given = given.trim();
        match key.trim().to_lowercase().as_str() {
            "domain" => domain = given.trim_start_matches('.').to_lowercase(),
            "path" if given.starts_with('/') => path = given.into(),
            "secure" => secure = true,
            "expires" => until = moment(given),
            "max-age" => age = given.parse::<i64>().ok(),
            _ => {}
        }
    }
    // A server speaks for its own domain only, and never for a whole top level.
    let own = within(&host, &domain) && (domain.contains('.') || domain == host);
    let clean = |text: &str| text.len() <= 4096 && !text.chars().any(char::is_control);
    if name.is_empty() || !own || !clean(name) || !clean(value) || !clean(&path) {
        return None;
    }
    let until = age.map(|age| now.timestamp().saturating_add(age)).or(until);
    Some(Cookie { domain, name: name.into(), value: value.into(), path, secure, until })
}

fn alive(cookie: &Cookie, now: DateTime<Utc>) -> bool {
    cookie.until.is_none_or(|until| until > now.timestamp())
}

/// Takes the lines of an answer over. Says whether something changed.
fn learn(jar: &mut Vec<Cookie>, lines: &[&str], url: &Url, now: DateTime<Utc>) -> bool {
    let before = jar.clone();
    for new in lines.iter().filter_map(|line| parse(line, url, now)) {
        jar.retain(|old| (&old.domain, &old.name, &old.path) != (&new.domain, &new.name, &new.path));
        jar.push(new);
    }
    // An expiry in the past is how a server deletes a cookie.
    jar.retain(|one| alive(one, now));
    let over = jar.len().saturating_sub(MOST);
    jar.drain(..over);
    *jar != before
}

/// The value of the `Cookie` header for an address, or nothing.
pub fn header(jar: &[Cookie], url: &Url, now: DateTime<Utc>) -> Option<String> {
    let host = url.host_str()?.to_lowercase();
    let fits = |one: &&Cookie| within(&host, &one.domain) && covers(&one.path, url.path()) && (!one.secure || url.scheme() == "https") && alive(one, now);
    let all: Vec<String> = jar.iter().filter(fits).map(|one| format!("{}={}", one.name, one.value)).collect();
    (!all.is_empty()).then(|| all.join("; "))
}

/// The saved cookies. When they cannot be read, requests go without them.
pub async fn load(ctx: &ExtensionContext) -> Vec<Cookie> {
    let text = secrets::load(ctx, SECRET).await.unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

pub async fn keep(ctx: &ExtensionContext, lines: &[&str], url: &Url) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut jar = load(ctx).await;
    if !learn(&mut jar, lines, url, Utc::now()) {
        return Ok(());
    }
    secrets::save(ctx, SECRET, &serde_json::to_string(&jar).map_err(|error| error.to_string())?).await
}

pub async fn clear(ctx: &ExtensionContext) -> Result<(), String> {
    secrets::remove(ctx, SECRET).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        raw.parse().unwrap()
    }

    #[test]
    fn cookies_go_where_they_belong() {
        let (now, site) = (at("2026-01-01T00:00:00Z"), Url::parse("https://api.shop.example/v1/login").unwrap());
        let mut jar = vec![];
        let lines = [
            "id=a=b==; Domain=.shop.example; Path=/; HttpOnly", "only=1; Domain=api.shop.example; Path=/v1; Secure", "bare=1", "far=1; Domain=evil.example", "tld=1; Domain=example",
            "old=1; Domain=shop.example; Expires=Wed, 21-Oct-2015 07:28:00 GMT", "soon=1; Domain=shop.example; Max-Age=60; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
        ];
        assert!(learn(&mut jar, &lines, &site, now));
        let of = |url: &str, jar: &[Cookie], now| header(jar, &Url::parse(url).unwrap(), now).unwrap_or_default();
        assert_eq!(of("https://api.shop.example/v1/x", &jar, now), "id=a=b==; only=1; soon=1");
        assert_eq!(of("http://api.shop.example/v1", &jar, now), "id=a=b==; soon=1");
        assert_eq!(of("https://api.shop.example/v12", &jar, at("2026-01-01T00:02:00Z")), "id=a=b==");
        assert_eq!(of("https://badshop.example/", &jar, now) + &of("https://example/", &jar, now), "");
        assert!(learn(&mut jar, &["id=; Domain=shop.example; Max-Age=0"], &site, now) && !learn(&mut jar, &["x"], &site, now));
        assert_eq!(of("https://www.shop.example/", &jar, now), "soon=1");
    }

    #[test]
    fn strange_lines_do_no_harm() {
        let (now, site) = (at("2026-01-01T00:00:00Z"), Url::parse("http://127.0.0.1/").unwrap());
        for line in ["", ";;;", "=", "a", "a=b; Domain=", "a=b; Domain=0.0.1", "a=\u{1}; Domain=127.0.0.1", "a=b; Max-Age=99999999999999999999"] {
            assert_eq!(parse(line, &site, now), None, "{line}");
        }
        assert!(parse("a=b; Domain=127.0.0.1; Max-Age=9223372036854775807", &site, now).is_some());
        let mut jar = vec![];
        let lines: Vec<String> = (0..MOST + 5).map(|n| format!("c{n}=1; Domain=127.0.0.1")).collect();
        learn(&mut jar, &lines.iter().map(String::as_str).collect::<Vec<_>>(), &site, now);
        assert_eq!((jar.len(), jar[0].name.as_str()), (MOST, "c5"));
    }
}
