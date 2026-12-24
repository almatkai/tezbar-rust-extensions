use reqwest::{redirect, Client};
use serde_json::Value;
use std::{net::IpAddr, sync::OnceLock, time::Duration};
use url::{Host, Url};

const MAX_BODY: usize = 1_500_000;

pub fn endpoint(fixture: &str, production: &str, route: &str) -> Result<Url, String> {
    let base = match std::env::var(fixture) {
        Ok(value) => {
            let url = Url::parse(&value).map_err(|_| "Invalid fixture URL")?;
            let ip = match url.host() {
                Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
                Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
                _ => return Err("Fixture URL must use a numeric loopback address".into()),
            };
            if url.scheme() != "http"
                || !ip.is_loopback()
                || url.port().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "Fixture URL must be a loopback HTTP origin with an explicit port".into(),
                );
            }
            url
        }
        Err(std::env::VarError::NotPresent) => Url::parse(production).map_err(|e| e.to_string())?,
        Err(_) => return Err("Invalid fixture URL environment value".into()),
    };
    base.join(route).map_err(|e| e.to_string())
}

fn client(fixture: bool) -> Result<&'static Client, String> {
    static PRODUCTION: OnceLock<Result<Client, String>> = OnceLock::new();
    static FIXTURE: OnceLock<Result<Client, String>> = OnceLock::new();
    let cache = if fixture { &FIXTURE } else { &PRODUCTION };
    cache
        .get_or_init(|| {
            let builder = Client::builder()
                .user_agent("TezbarSearchReference/0.1 (https://tezbar.app)")
                .timeout(Duration::from_secs(12))
                .connect_timeout(Duration::from_secs(10));
            let builder = if fixture {
                builder.no_proxy().redirect(redirect::Policy::none())
            } else {
                builder
                    .https_only(true)
                    .redirect(redirect::Policy::limited(5))
            };
            builder.build().map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub async fn get(url: Url, language: Option<&str>) -> Result<String, String> {
    let host = url.host_str().unwrap_or("remote service").to_owned();
    let mut request = client(url.scheme() == "http")?.get(url);
    if let Some(language) = language {
        request = request.header("Accept-Language", language);
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| format!("Unable to reach {host}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "{host} returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read response from {host}"))?
    {
        if buffer.len() + chunk.len() > MAX_BODY {
            return Err("Response exceeds the extension's size limit".into());
        }
        buffer.extend_from_slice(&chunk);
    }
    String::from_utf8(buffer).map_err(|_| "Response is not UTF-8".into())
}

pub async fn json(url: Url, language: Option<&str>) -> Result<Value, String> {
    serde_json::from_str(&get(url, language).await?).map_err(|_| "Invalid JSON response".into())
}
