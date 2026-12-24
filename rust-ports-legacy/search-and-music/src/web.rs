use super::*;
use reqwest::{header, redirect, Client};
use std::{sync::OnceLock, time::Duration};

const MAX_BODY: usize = 256 * 1024;

pub fn url(value: &str) -> Option<Url> {
    if value.len() > MAX_URL
        || value.contains('\\')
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
    Url::parse(value)
        .ok()
        .filter(|url| url.has_host() && url.username().is_empty() && url.password().is_none())
}

pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => host == "localhost",
        None => false,
    }
}

#[cfg(feature = "protocol-fixtures")]
fn fixture_base() -> Result<Option<Url>, String> {
    use url::Host;
    let raw = match std::env::var("TEZBAR_SEARCH_MUSIC_FIXTURE_ORIGIN") {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err("Invalid fixture origin".into()),
    };
    let origin = url(&raw)
        .filter(|origin| {
            let loopback = match origin.host() {
                Some(Host::Ipv4(ip)) => ip.is_loopback(),
                Some(Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            loopback
                && origin.scheme() == "http"
                && origin.port().is_some()
                && origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none()
        })
        .ok_or("Fixtures require a numeric loopback HTTP origin with an explicit port")?;
    Ok(Some(origin))
}

#[cfg(not(feature = "protocol-fixtures"))]
fn fixture_base() -> Result<Option<Url>, String> {
    Ok(None)
}

fn client(allow_local_http: bool) -> Result<&'static Client, String> {
    static HTTPS: OnceLock<Result<Client, String>> = OnceLock::new();
    static LOOPBACK: OnceLock<Result<Client, String>> = OnceLock::new();
    let cache = if allow_local_http { &LOOPBACK } else { &HTTPS };
    cache
        .get_or_init(|| {
            Client::builder()
                .user_agent("Mozilla/5.0 (compatible; Tezbar/0.3)")
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .redirect(redirect::Policy::none())
                .no_proxy()
                .https_only(!allow_local_http)
                .build()
                .map_err(|_| "Cannot initialize HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub async fn request(
    mut target: Url,
    body: Option<&Value>,
    auth: Option<(&str, &str)>,
) -> CoreResult {
    let fast_gpt = auth.is_some() && target.path() == "/api/v0/fastgpt";
    if auth.is_some()
        && (target.origin().ascii_serialization() != "https://kagi.com"
            || !matches!(target.path(), "/api/v1/search" | "/api/v0/fastgpt"))
    {
        return Err("Invalid Kagi API endpoint".into());
    }
    let fixture = fixture_base()?;
    if let Some(base) = &fixture {
        let path = target.path().to_owned();
        let query = target.query().map(str::to_owned);
        target = base.clone();
        target.set_path(&path);
        target.set_query(query.as_deref());
    }
    let client = client(target.scheme() == "http" && is_loopback(&target))?;
    let mut request = if let Some(body) = body {
        client
            .post(target)
            .header("Content-Type", "application/json")
            .body(body.to_string())
    } else {
        client.get(target)
    };
    if let Some((scheme, key)) = auth {
        if fixture.is_some() && key != "synthetic-kagi-key" {
            return Err("Fixtures require the synthetic Kagi API key".into());
        }
        let mut header = header::HeaderValue::from_str(&format!("{scheme} {key}"))
            .map_err(|_| "Invalid Kagi API key")?;
        header.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, header);
    }
    if fast_gpt {
        request = request.timeout(Duration::from_secs(16));
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| "Could not reach the provider")?;
    match response.status().as_u16() {
        200 => {}
        400 => return Err("Provider rejected the request".into()),
        401 | 403 => {
            return Err("Provider denied access. Check your API key and account access.".into())
        }
        429 => return Err("Rate limit reached. Try again shortly.".into()),
        status => return Err(format!("Provider returned HTTP {status}")),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read provider reply")?
    {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("Provider reply is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    // Both autocomplete endpoints have returned Latin-1 replies in the upstream clients.
    let body = String::from_utf8(body)
        .unwrap_or_else(|e| e.as_bytes().iter().copied().map(char::from).collect());
    serde_json::from_str(&body).map_err(|_| "Invalid provider reply".into())
}
