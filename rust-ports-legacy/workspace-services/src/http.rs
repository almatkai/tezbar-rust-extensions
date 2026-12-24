use reqwest::{Client, RequestBuilder};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent("Tezbar workspace services/0.1")
        .build()
        .map_err(|_| "Could not initialize the provider connection.".into())
}

pub fn link(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub fn api(production: &str, fixture_path: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    {
        let _ = production;
        let raw = std::env::var("TEZBAR_WORKSPACE_FIXTURE")
            .map_err(|_| "Set the loopback fixture endpoint.")?;
        let base = Url::parse(&raw).map_err(|_| "Invalid fixture endpoint.")?;
        let ipv4_loopback = matches!(base.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback());
        if base.scheme() != "http"
            || !ipv4_loopback
            || base.port().is_none()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err("The fixture endpoint must be an HTTP IPv4 loopback origin.".into());
        }
        return base
            .join(fixture_path)
            .map_err(|_| "Invalid fixture path.".into());
    }
    #[cfg(not(feature = "fixture-network"))]
    {
        let _ = fixture_path;
        link(production).ok_or_else(|| "Invalid provider endpoint.".into())
    }
}

pub fn endpoint(base: &Url, parts: &[&str]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("validated HTTP URL")
        .pop_if_empty()
        .extend(parts);
    url
}

pub async fn send(request: RequestBuilder) -> Result<Value, String> {
    let mut response = request
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "Provider request timed out."
            } else {
                "Could not connect to the provider."
            }
        })?;
    match response.status().as_u16() {
        200..=299 => {}
        401 => {
            return Err(
                "Provider rejected the credentials (HTTP 401). Check extension preferences.".into(),
            )
        }
        403 => {
            return Err("Provider denied access (HTTP 403). Check permissions and scopes.".into())
        }
        429 => return Err("Provider rate limit reached (HTTP 429). Retry later.".into()),
        code => return Err(format!("Provider returned HTTP {code}.")),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the provider response.")?
    {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err("Provider response exceeds the size limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        Ok(Value::Null)
    } else {
        serde_json::from_slice(&bytes).map_err(|_| "Provider returned invalid JSON.".into())
    }
}
