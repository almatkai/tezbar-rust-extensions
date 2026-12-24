use reqwest::{header, redirect::Policy, Client, Method, StatusCode};
use serde_json::Value;
use std::time::Duration;
use url::Url;

const MAX_REPLY: usize = 8 * 1024 * 1024;
pub const SERVICE: &str = "https://readwise.io";

pub struct Api {
    client: Client,
    origin: Url,
    token: header::HeaderValue,
}

impl Api {
    pub fn new(token: &str) -> Result<Self, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err("Set your Readwise access token in Extension Settings".into());
        }
        if token.len() > 512 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("The Readwise access token is invalid".into());
        }
        let mut token = header::HeaderValue::from_str(&format!("Token {token}"))
            .map_err(|_| "The Readwise access token is invalid")?;
        token.set_sensitive(true);
        let client = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Could not initialize the Readwise connection")?;
        Ok(Self { client, origin: origin()?, token })
    }

    pub async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        self.request(Method::GET, path, params, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.request(Method::POST, path, &[], Some(body)).await
    }

    async fn request(&self, method: Method, path: &str, params: &[(&str, &str)], body: Option<&Value>) -> Result<Value, String> {
        let mut url = self.origin.clone();
        url.set_path(path);
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params.iter().copied());
        }
        let mut request = self.client.request(method, url)
            .header(header::ACCEPT, "application/json")
            .header(header::AUTHORIZATION, self.token.clone());
        if let Some(body) = body {
            request = request.json(body);
        }
        let transport_error = if body.is_some() {
            "Readwise did not confirm the save. Check Reader before trying again."
        } else {
            "Could not reach Readwise"
        };
        let mut response = request.send().await.map_err(|_| transport_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "Readwise rejected the access token".into(),
                StatusCode::TOO_MANY_REQUESTS => {
                    let wait = response.headers().get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());
                    match wait {
                        Some(seconds) => format!("Readwise rate limit reached. Try again in {seconds} seconds."),
                        None => "Readwise rate limit reached. Try again later.".into(),
                    }
                }
                _ if status.is_redirection() => "Readwise returned an unexpected redirect".into(),
                _ => format!("Readwise returned HTTP {}", status.as_u16()),
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| transport_error)? {
            if bytes.len() + chunk.len() > MAX_REPLY {
                return Err("Readwise response exceeded the size limit".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "Readwise returned an invalid response".into())
    }
}

#[cfg(not(feature = "fixture"))]
fn origin() -> Result<Url, String> {
    Ok(Url::parse(SERVICE).expect("valid Readwise origin"))
}

#[cfg(feature = "fixture")]
fn origin() -> Result<Url, String> {
    let value = std::env::var("TEZBAR_READING_FIXTURE_ORIGIN").unwrap_or_default();
    let url = Url::parse(&value).map_err(|_| "A loopback fixture server is required")?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.port().is_none()
        || !url.username().is_empty() || url.password().is_some() || url.path() != "/"
        || url.query().is_some() || url.fragment().is_some() {
        return Err("A loopback fixture server is required".into());
    }
    Ok(url)
}
