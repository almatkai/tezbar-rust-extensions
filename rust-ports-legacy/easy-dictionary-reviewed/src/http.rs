use reqwest::{header::HeaderMap, redirect, Client, Url};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

const MAX_BODY: usize = 4 * 1024 * 1024;
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

pub fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .redirect(redirect::Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(15))
                .connect_timeout(Duration::from_secs(10))
                .user_agent(USER_AGENT)
                .build()
                .map_err(|_| "Could not initialize HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

pub fn is_numeric_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

#[cfg(feature = "fixture-network")]
pub fn fixture_origin() -> Result<Option<Url>, String> {
    let Ok(raw) = std::env::var("TEZBAR_EASYDICT_FIXTURE") else {
        return Ok(None);
    };
    let url = Url::parse(&raw).map_err(|_| "Invalid fixture origin")?;
    if !is_numeric_loopback(&url)
        || url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Fixture origin must be numeric loopback HTTP with an explicit port".into());
    }
    Ok(Some(url))
}

/// Resolve a fixed production URL, or route to `TEZBAR_EASYDICT_FIXTURE` under `fixture-network`.
pub fn provider_url(production_url: &str, fixture_path: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    if let Some(origin) = fixture_origin()? {
        return origin
            .join(fixture_path.trim_start_matches('/'))
            .map_err(|_| "Invalid fixture path".into());
    }
    let _ = fixture_path;
    let url = Url::parse(production_url).map_err(|_| "Invalid provider URL")?;
    if url.scheme() != "https" && !is_loopback(&url) {
        return Err("Provider endpoint must use HTTPS or loopback HTTP".into());
    }
    Ok(url)
}

/// Validate an explicit user-configured endpoint (OpenAI-compatible or DeepL custom).
pub fn validate_endpoint_url(base: &str) -> Result<Url, String> {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) || trimmed.contains(":///") {
        return Err("Invalid provider endpoint URL".into());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid provider endpoint URL")?;
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Invalid provider endpoint URL".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Provider endpoint cannot contain embedded credentials".into());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Provider endpoint cannot contain a query string or fragment".into());
    }
    let allowed = parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback(&parsed));
    if !allowed {
        return Err("Provider endpoint must use HTTPS (or loopback HTTP for local models)".into());
    }
    Ok(parsed)
}

pub fn endpoint_origin(base: &str) -> Result<String, String> {
    Ok(validate_endpoint_url(base)?.origin().ascii_serialization())
}

pub fn validate_optional_website_url(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Invalid provider website URL".into());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid provider website URL")?;
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Invalid provider website URL".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Provider website URL cannot contain embedded credentials".into());
    }
    let allowed = parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback(&parsed));
    if !allowed {
        return Err("Provider website URL must use HTTPS (or loopback HTTP)".into());
    }
    Ok(())
}

pub fn validate_bing_host(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("www.bing.com".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains(['/', '?', '#', '@', '\\', ':'])
    {
        return Err("Invalid Bing host preference".into());
    }
    let probe = Url::parse(&format!("https://{trimmed}/translator"))
        .map_err(|_| "Invalid Bing host preference")?;
    if probe.host_str() != Some(trimmed)
        || !probe.username().is_empty()
        || probe.password().is_some()
        || probe.query().is_some()
        || probe.fragment().is_some()
    {
        return Err("Invalid Bing host preference".into());
    }
    Ok(trimmed.to_string())
}

/// Validate and resolve an explicit user-configured endpoint (OpenAI-compatible or DeepL custom).
pub fn configured_endpoint_url(base: &str, suffix: &str, fixture_path: &str) -> Result<Url, String> {
    let base_url = validate_endpoint_url(base)?;
    let trimmed = base.trim().trim_end_matches('/');
    let full = if suffix.is_empty() || trimmed.ends_with(suffix) {
        trimmed.to_string()
    } else {
        format!("{trimmed}{suffix}")
    };
    let parsed = Url::parse(&full).map_err(|_| "Invalid provider endpoint URL")?;
    if parsed.origin() != base_url.origin()
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Invalid provider endpoint URL".into());
    }
    #[cfg(feature = "fixture-network")]
    if !is_loopback(&parsed) {
        if let Some(origin) = fixture_origin()? {
            return origin
                .join(fixture_path.trim_start_matches('/'))
                .map_err(|_| "Invalid fixture endpoint".into());
        }
    }
    let _ = fixture_path;
    Ok(parsed)
}

pub async fn read_bounded(mut response: reqwest::Response, service: &str) -> Result<Vec<u8>, String> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{service} returned HTTP {}", status.as_u16()));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read {service} response"))?
    {
        if buf.len() + chunk.len() > MAX_BODY {
            return Err(format!("{service} response exceeded size limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub fn collect_nonempty_secrets<'a>(secrets: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = secrets
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out.dedup();
    out
}

pub fn contains_any_secret(text: &str, secrets: &[String]) -> bool {
    secrets.iter().any(|s| !s.is_empty() && text.contains(s.as_str()))
}

pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets {
        if !s.is_empty() && out.contains(s.as_str()) {
            out = out.replace(s.as_str(), "[REDACTED]");
        }
    }
    out
}

pub async fn get_bytes(service: &str, url: Url, headers: HeaderMap) -> Result<Vec<u8>, String> {
    let response = client()?
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|_| format!("Could not reach {service}"))?;
    read_bounded(response, service).await
}

pub async fn post_json(
    service: &str,
    url: Url,
    headers: HeaderMap,
    body: &Value,
    redact_secret: Option<&str>,
) -> Result<Value, String> {
    let response = client()?
        .post(url)
        .headers(headers)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| format!("Could not reach {service}"))?;
    let bytes = read_bounded(response, service).await?;
    let secret = redact_secret.map(str::trim).filter(|s| !s.is_empty());
    if let Some(secret) = secret {
        if String::from_utf8_lossy(&bytes).contains(secret) {
            return Err(format!("{service} returned an unsafe response"));
        }
    }
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("{service} returned invalid JSON"))?;
    if let Some(secret) = secret {
        if val.to_string().contains(secret) {
            return Err(format!("{service} returned an unsafe response"));
        }
    }
    Ok(val)
}

pub async fn post_form(
    service: &str,
    url: Url,
    headers: HeaderMap,
    form: &[(String, String)],
    redact_secret: Option<&str>,
) -> Result<Vec<u8>, String> {
    let response = client()?
        .post(url)
        .headers(headers)
        .form(form)
        .send()
        .await
        .map_err(|_| format!("Could not reach {service}"))?;
    let bytes = read_bounded(response, service).await?;
    if let Some(secret) = redact_secret.map(str::trim).filter(|s| !s.is_empty()) {
        if String::from_utf8_lossy(&bytes).contains(secret) {
            return Err(format!("{service} returned an unsafe response"));
        }
    }
    Ok(bytes)
}
