use reqwest::{redirect, Client};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
use url::{Host, Url};

pub fn endpoint(origin: &str, path: &str) -> Result<Url, String> {
    let mut base = match std::env::var("TEZBAR_DEVELOPER_DOCS_FIXTURE_ORIGIN") {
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
            url
        }
        Err(std::env::VarError::NotPresent) => {
            Url::parse(origin).map_err(|_| "Invalid public origin")?
        }
        Err(_) => return Err("Invalid fixture origin".into()),
    };
    base.set_path(path);
    Ok(base)
}

fn client(fixture: bool) -> Result<&'static Client, String> {
    static PUBLIC: OnceLock<Result<Client, String>> = OnceLock::new();
    static FIXTURE: OnceLock<Result<Client, String>> = OnceLock::new();
    let slot = if fixture { &FIXTURE } else { &PUBLIC };
    slot.get_or_init(|| {
        let builder = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Tezbar Developer Docs/0.1")
            .https_only(!fixture);
        let builder = if fixture { builder.no_proxy() } else { builder };
        builder
            .build()
            .map_err(|_| "Cannot initialize public HTTP client".into())
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub async fn get(url: Url, budget: usize) -> Result<Value, String> {
    let mut response = client(url.scheme() == "http")?
        .get(url)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|_| "Could not reach the service")?;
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
        .map_err(|_| "Could not read the service response")?
    {
        if body.len() + chunk.len() > budget {
            return Err("Service response exceeds the size limit".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "Service returned invalid JSON".into())
}
