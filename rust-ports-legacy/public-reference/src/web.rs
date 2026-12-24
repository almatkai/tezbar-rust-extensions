use reqwest::{redirect, Client};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
#[cfg(feature = "fixture-network")]
use url::Host;
use url::Url;

pub const API_BODY_LIMIT: usize = 512 * 1024;
pub const ASSET_BODY_LIMIT: usize = 1024 * 1024;
#[cfg(feature = "fixture-network")]
const FIXTURE_ORIGIN: &str = "TEZBAR_PUBLIC_REFERENCE_FIXTURE_ORIGIN";

#[cfg(feature = "fixture-network")]
pub fn uses_fixture_origin() -> bool {
    std::env::var_os(FIXTURE_ORIGIN).is_some()
}

pub fn safe_https_url(raw: &str) -> Option<String> {
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none())
    .then(|| parsed.into())
}

pub fn endpoint(origin: &str, path_and_query: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    let fixture = match std::env::var(FIXTURE_ORIGIN) {
        Ok(raw) => {
            let url = Url::parse(&raw).map_err(|_| "Invalid fixture origin")?;
            let loopback = match url.host() {
                Some(Host::Ipv4(ip)) => ip.is_loopback(),
                Some(Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            if url.scheme() != "http"
                || !loopback
                || url.port().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "Fixture origin must be numeric loopback HTTP with an explicit port".into(),
                );
            }
            Some(url)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return Err("Invalid fixture origin".into()),
    };
    #[cfg(not(feature = "fixture-network"))]
    let fixture = None;

    let base = match fixture {
        Some(url) => url,
        None => Url::parse(origin).map_err(|_| "Invalid public endpoint origin")?,
    };
    base.join(path_and_query)
        .map_err(|_| "Invalid public endpoint path".into())
}

fn client(fixture: bool) -> Result<&'static Client, String> {
    static PUBLIC: OnceLock<Result<Client, String>> = OnceLock::new();
    static FIXTURE: OnceLock<Result<Client, String>> = OnceLock::new();
    let slot = if fixture { &FIXTURE } else { &PUBLIC };
    slot.get_or_init(|| {
        let builder = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent("Tezbar-Public-Reference/0.1");
        let builder = if fixture {
            builder.https_only(false).no_proxy()
        } else {
            builder.https_only(true)
        };
        builder
            .build()
            .map_err(|_| "Cannot initialize HTTP client".into())
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub async fn get_bytes(url: Url, accept: &str, budget: usize) -> Result<Vec<u8>, String> {
    let mut response = client(url.scheme() == "http")?
        .get(url)
        .header("Accept", accept)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|_| "Could not reach public service")?;
    if !response.status().is_success() {
        return Err(format!(
            "Service returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > budget as u64)
    {
        return Err("Service response exceeds the size limit".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read service response")?
    {
        if body.len() + chunk.len() > budget {
            return Err("Service response exceeds the size limit".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub async fn get_text(url: Url, accept: &str, budget: usize) -> Result<String, String> {
    let bytes = get_bytes(url, accept, budget).await?;
    String::from_utf8(bytes).map_err(|_| "Service returned non-UTF-8 response".into())
}

pub async fn get_json(url: Url, budget: usize) -> Result<Value, String> {
    let bytes = get_bytes(url, "application/json", budget).await?;
    serde_json::from_slice(&bytes).map_err(|_| "Service returned invalid JSON".into())
}
