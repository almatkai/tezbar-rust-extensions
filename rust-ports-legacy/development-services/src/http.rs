use reqwest::{Client, Method};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent("Tezbar native extension/0.1")
        .build()
        .map_err(|_| "Could not initialize the HTTP client.".into())
}

fn parsed(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "Enter a valid server URL.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Enter an HTTP(S) URL without embedded credentials.".into());
    }
    Ok(url)
}

pub fn link(raw: &str) -> Option<Url> {
    let url = parsed(raw).ok()?;
    (url.scheme() == "https").then_some(url)
}

pub fn base(raw: &str) -> Result<Url, String> {
    let mut url = parsed(raw)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Remove the query and fragment from the server URL.".into());
    }
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => host == "localhost",
        None => false,
    };
    if cfg!(feature = "fixture-network") && !loopback {
        return Err("Fixture builds only connect to loopback servers.".into());
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

pub fn endpoint(base: &Url, segments: &[&str]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("validated HTTP URL")
        .pop_if_empty()
        .extend(segments);
    url
}

pub async fn request(
    client: &Client,
    method: Method,
    url: Url,
    token: &str,
    body: Option<&Value>,
    timeout: Option<Duration>,
) -> Result<Value, String> {
    const MAX_BODY: usize = 8 * 1024 * 1024;
    let mut request = client
        .request(method, url)
        .header("accept", "application/json");
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let mut response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            "Provider request timed out."
        } else {
            "Could not connect to the provider."
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Provider returned HTTP {}.", status.as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read provider response.")?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err("Provider response exceeds the size limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Provider returned invalid JSON.".into())
}
