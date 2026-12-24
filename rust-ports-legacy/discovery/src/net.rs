use reqwest::{Client, RequestBuilder, Url};
use serde_json::Value;
use std::time::Duration;

pub fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent("Tezbar Discovery/0.1")
        .build()
        .map_err(|_| "Could not initialize HTTP client".into())
}

pub fn endpoint(origin: &str, path: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    if let Ok(raw) = std::env::var("TEZBAR_DISCOVERY_FIXTURE_ORIGIN") {
        let mut fixture = Url::parse(&raw).map_err(|_| "Invalid fixture origin")?;
        let loopback = match fixture.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !loopback
            || fixture.scheme() != "http"
            || fixture.port().is_none()
            || fixture.path() != "/"
            || fixture.query().is_some()
            || fixture.fragment().is_some()
            || !fixture.username().is_empty()
            || fixture.password().is_some()
        {
            return Err("Fixture origin must be numeric loopback with an explicit port".into());
        }
        fixture.set_path(path);
        return Ok(fixture);
    }
    let mut target = Url::parse(origin).map_err(|_| "Invalid provider origin")?;
    target.set_path(path);
    Ok(target)
}

pub async fn bytes(request: RequestBuilder, limit: usize) -> Result<Vec<u8>, String> {
    let mut response = request
        .send()
        .await
        .map_err(|_| "Provider request failed")?;
    if !response.status().is_success() {
        return Err(format!(
            "Provider returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err("Provider response exceeded the size limit".into());
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read provider response")?
    {
        if chunk.len() > limit - buffer.len() {
            return Err("Provider response exceeded the size limit".into());
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub async fn json(request: RequestBuilder, limit: usize) -> Result<Value, String> {
    serde_json::from_slice(&bytes(request, limit).await?)
        .map_err(|_| "Provider returned invalid JSON".into())
}

pub fn token(value: &str) -> &str {
    let token = value.trim();
    if token.len() <= 2048 && token.bytes().all(|b| b.is_ascii_graphic()) {
        token
    } else {
        ""
    }
}
