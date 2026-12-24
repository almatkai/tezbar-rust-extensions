use crate::{required_text, text};
use reqwest::{header::HeaderValue, redirect, Client, RequestBuilder, Url};
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};

pub enum Auth<'a> {
    None,
    Bearer(&'a str),
    Anthropic(&'a str),
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .redirect(redirect::Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(30))
                .connect_timeout(Duration::from_secs(10))
                .user_agent("TezbarPromptTools/0.1.0")
                .build()
                .map_err(|_| "Could not initialize the HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(feature = "fixture-network")]
fn fixture_url(path: &str) -> Result<Url, String> {
    let origin = std::env::var("TEZBAR_PROMPT_TOOLS_FIXTURE")
        .map_err(|_| "Fixture workers require a numeric loopback HTTP origin")?;
    let url = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    if !numeric_loopback(&url)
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
    url.join(path)
        .map_err(|_| "Invalid fixture endpoint".into())
}

fn numeric_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

pub fn fixed_url(origin: &str, path: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    {
        let _ = origin;
        fixture_url(path)
    }
    #[cfg(not(feature = "fixture-network"))]
    {
        Url::parse(origin)
            .and_then(|url| url.join(path))
            .map_err(|_| "Invalid provider endpoint".into())
    }
}

pub fn ollama_url(endpoint: &str) -> Result<Url, String> {
    let endpoint = if endpoint.is_empty() {
        "http://localhost:11434/v1"
    } else {
        endpoint
    };
    let mut url = Url::parse(endpoint).map_err(|_| "Invalid Ollama endpoint")?;
    if url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1"))
            .map_err(|_| "Invalid Ollama endpoint")?;
    }
    if !numeric_loopback(&url)
        || url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path().trim_end_matches('/'), "" | "/v1" | "/api/chat")
    {
        return Err("Use a loopback Ollama HTTP endpoint with an explicit port".into());
    }
    url.set_path("/api/chat");
    #[cfg(feature = "fixture-network")]
    return fixture_url("/api/chat");
    #[cfg(not(feature = "fixture-network"))]
    Ok(url)
}

async fn body(service: &str, request: RequestBuilder, max: usize) -> Result<Vec<u8>, String> {
    let mut response = request
        .send()
        .await
        .map_err(|_| format!("Could not reach {service}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "{service} returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read {service} response"))?
    {
        if buffer.len() + chunk.len() > max {
            return Err(format!("{service} response exceeds the size limit"));
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub async fn get(service: &str, url: Url, max: usize) -> Result<Vec<u8>, String> {
    body(service, client()?.get(url), max).await
}

pub async fn post(
    service: &str,
    url: Url,
    auth: Auth<'_>,
    payload: &Value,
) -> Result<Value, String> {
    let request = client()?
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(payload.to_string());
    let (request, key) = match auth {
        Auth::None => (request, None),
        Auth::Bearer(key) => (request.bearer_auth(key), Some(key)),
        Auth::Anthropic(key) => {
            let mut header = HeaderValue::from_str(key).map_err(|_| "Invalid Anthropic API key")?;
            header.set_sensitive(true);
            (
                request
                    .header("x-api-key", header)
                    .header("anthropic-version", "2023-06-01"),
                Some(key),
            )
        }
    };
    let response: Value = serde_json::from_slice(&body(service, request, 1_500_000).await?)
        .map_err(|_| format!("{service} returned invalid JSON"))?;
    if key.is_some_and(|key| response.to_string().contains(key)) {
        return Err(format!("{service} returned an unsafe response"));
    }
    Ok(response)
}

pub async fn ollama(endpoint: &str, model: &str, messages: &Value) -> Result<String, String> {
    let model = required_text(model, 200, "Ollama model")?;
    let payload =
        json!({"model":model,"messages":messages,"stream":false,"options":{"num_predict":2048}});
    let result = post("Ollama", ollama_url(endpoint)?, Auth::None, &payload).await?;
    Ok(required_text(
        text(&result["message"], "content"),
        96_000,
        "Ollama response",
    )?
    .to_owned())
}
