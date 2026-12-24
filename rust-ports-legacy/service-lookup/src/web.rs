use reqwest::{redirect, Client};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
use url::Url;

const MAX_BODY: usize = 8_000_000;

pub fn endpoint(production: &str, path: &[&str], query: &[(&str, &str)]) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    let base = {
        let _ = production;
        fixture_origin(
            &std::env::var("TEZBAR_SERVICE_LOOKUP_FIXTURE_ORIGIN")
                .map_err(|_| "Fixture workers require a loopback origin")?,
        )?
    };
    #[cfg(not(feature = "fixture-network"))]
    let base = Url::parse(production).map_err(|_| "Invalid service origin")?;

    let mut url = base;
    if !path.is_empty() {
        url.path_segments_mut()
            .map_err(|_| "Invalid service URL")?
            .pop_if_empty()
            .extend(path.iter().copied());
    }
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query.iter().copied());
    }
    Ok(url)
}

#[cfg(any(test, feature = "fixture-network"))]
fn fixture_origin(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Invalid fixture origin")?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !loopback
        || url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Fixture origin must use numeric loopback HTTP with an explicit port".into());
    }
    Ok(url)
}

pub async fn request(
    service: &str,
    url: Url,
    token: &str,
    user_agent: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            let builder = Client::builder()
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .connect_timeout(Duration::from_secs(10))
                .user_agent("TezbarServiceLookup/0.1.0");
            #[cfg(feature = "fixture-network")]
            let builder = builder.no_proxy();
            #[cfg(not(feature = "fixture-network"))]
            let builder = builder.https_only(true);

            builder
                .build()
                .map_err(|_| "Could not initialize HTTPS client".into())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut request = match body {
        Some(body) => client
            .post(url)
            .header("Content-Type", "application/json")
            .body(body.to_string()),
        None => client.get(url),
    }
    .header("Accept", "application/json");
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    if !user_agent.is_empty() {
        request = request.header("User-Agent", user_agent);
    }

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
        if buffer.len() + chunk.len() > MAX_BODY {
            return Err(format!("{service} response exceeds the size limit"));
        }
        buffer.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buffer).map_err(|_| format!("Invalid JSON from {service}"))
}

pub async fn get(service: &str, url: Url, token: &str) -> Result<Value, String> {
    request(service, url, token, "", None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_origins_are_restricted() {
        for value in ["http://127.0.0.1:1234/", "http://[::1]:1234"] {
            assert!(fixture_origin(value).is_ok());
        }
        for value in [
            "http://127.0.0.1",
            "http://localhost:1234",
            "http://192.0.2.1:1234",
            "https://127.0.0.1:1234",
            "http://bob@127.0.0.1:1234/",
            "http://127.0.0.1:1234/a",
            "http://127.0.0.1:1234/?x",
            "http://127.0.0.1:1234/#f",
        ] {
            assert!(fixture_origin(value).is_err(), "{value}");
        }
    }
}
