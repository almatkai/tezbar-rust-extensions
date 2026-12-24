use super::*;
use reqwest::{redirect, Client};
use std::{net::IpAddr, sync::OnceLock, time::Duration};
use url::Host;

const MAX_BODY: usize = 256 * 1024;
const FIXTURE_ORIGIN: &str = "TEZBAR_SEARCH_BROWSER_FIXTURE_ORIGIN";

pub fn url(value: &str) -> Option<Url> {
    if value.len() > MAX_URL
        || value.contains(['\\', '\0'])
        || value.chars().any(char::is_control)
        || !value.split_once("://").is_some_and(|(scheme, rest)| {
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                && !rest.starts_with('/')
                && !rest
                    .split(['/', '?', '#'])
                    .next()
                    .unwrap_or_default()
                    .contains('@')
        })
    {
        return None;
    }
    Url::parse(value).ok().filter(|url| {
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.as_str().len() <= MAX_URL
    })
}

pub fn likely_url(value: &str) -> Option<Url> {
    url(value).or_else(|| {
        if value.chars().any(char::is_whitespace) {
            return None;
        }
        let authority = value.split(['/', '?', '#']).next()?;
        let (host, _) = authority.split_once(':').unwrap_or((authority, ""));
        if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::Ipv4Addr>().is_ok() {
            return url(&format!("http://{value}"));
        }
        let (domain, suffix) = host.rsplit_once('.')?;
        if domain.is_empty() || suffix.len() < 2 || !suffix.chars().all(char::is_alphabetic) {
            return None;
        }
        url(&format!("https://{value}"))
    })
}

pub fn explicit_scheme(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    // A bare host followed by a numeric port is a web address candidate.
    if !rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .is_empty()
        && rest
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .bytes()
            .all(|b| b.is_ascii_digit())
        && (scheme.contains('.') || scheme.eq_ignore_ascii_case("localhost"))
    {
        return false;
    }
    scheme
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

fn fixture_base() -> Result<Option<Url>, String> {
    let raw = match std::env::var(FIXTURE_ORIGIN) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err("Invalid search fixture origin".into()),
    };
    let origin = url(&raw).ok_or("Invalid search fixture origin")?;
    let ip = match origin.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        _ => return Err("Search fixtures require a numeric loopback address".into()),
    };
    if !ip.is_loopback()
        || origin.scheme() != "http"
        || origin.port().is_none()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err("Search fixtures require a loopback HTTP origin with an explicit port".into());
    }
    Ok(Some(origin))
}

fn client(fixture: bool) -> Result<&'static Client, String> {
    static LIVE: OnceLock<Result<Client, String>> = OnceLock::new();
    static FIXTURE: OnceLock<Result<Client, String>> = OnceLock::new();
    let cache = if fixture { &FIXTURE } else { &LIVE };
    cache
        .get_or_init(|| {
            let builder = Client::builder()
                .user_agent("Mozilla/5.0 (compatible; Tezbar/0.3)")
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .redirect(redirect::Policy::none());
            let builder = if fixture {
                builder.no_proxy()
            } else {
                builder.https_only(true)
            };
            builder
                .build()
                .map_err(|_| "Cannot initialize search HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub async fn get(target: &str) -> Result<String, String> {
    let mut target = url(target).ok_or("Invalid search service URL")?;
    let fixture = fixture_base()?;
    if let Some(base) = &fixture {
        let route = format!(
            "{}{}",
            target.path(),
            target
                .query()
                .map(|query| format!("?{query}"))
                .unwrap_or_default()
        );
        target = base
            .join(&route)
            .map_err(|_| "Invalid search fixture path")?;
    }
    let mut response = client(fixture.is_some())?
        .get(target)
        .send()
        .await
        .map_err(|_| "Search provider could not be reached")?;
    if !response.status().is_success() {
        return Err(format!(
            "Search provider returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read provider reply")?
    {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("Search provider reply is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| "Search provider reply is not UTF-8".into())
}

pub async fn json(target: &str) -> CoreResult {
    serde_json::from_str(&get(target).await?).map_err(|_| "Invalid provider reply".into())
}
