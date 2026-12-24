//! Bounded HTTP. Error messages never contain request URLs, headers or bodies,
//! because those can carry the user's API keys.
use reqwest::{header::HeaderMap, redirect, Client, Method};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
use url::Url;

pub const JSON_LIMIT: usize = 4 * 1024 * 1024;

/// Tests only: every request goes to `<origin>/<real host>/<path>?<query>`.
#[cfg(feature = "fixture-network")]
const FIXTURE_ORIGIN: &str = "TEZBAR_PORT_FIXTURE_ORIGIN";

pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub limit: usize,
    pub timeout: Duration,
    /// Follow up to five redirects. Off by default so that credentials stay with one host.
    pub follow: bool,
    /// Accept `http://`, for servers the user configured on their own network.
    pub allow_http: bool,
}

pub enum Body {
    Empty,
    Json(Value),
    Form(Vec<(String, String)>),
    Bytes(Vec<u8>, String),
    Multipart(reqwest::multipart::Form),
}

pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|_| "The service returned invalid JSON".into())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// Turns a failed status into a message the user can act on.
    pub fn success(self) -> Result<Self, String> {
        if self.ok() {
            return Ok(self);
        }
        Err(match self.status {
            401 => "The service rejected your credentials. Check them in the extension settings.".into(),
            403 => "The service refused the request (HTTP 403). If it needs a key, check it in the extension settings.".into(),
            404 => "The service could not find that item".into(),
            429 => "The service is rate limiting requests. Try again in a moment.".into(),
            500..=599 => format!("The service is having problems (HTTP {}). Try again later.", self.status),
            status => format!("The service returned HTTP {status}"),
        })
    }
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: vec![],
            body: Body::Empty,
            limit: JSON_LIMIT,
            timeout: Duration::from_secs(12),
            follow: false,
            allow_http: false,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new(Method::GET, url)
    }

    pub fn post(url: impl Into<String>, json: Value) -> Self {
        let mut request = Self::new(Method::POST, url);
        request.body = Body::Json(json);
        request
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {}", token.trim()))
    }

    pub fn body(mut self, body: Body) -> Self {
        self.body = body;
        self
    }

    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Duration::from_secs(seconds);
        self
    }

    pub fn follow(mut self) -> Self {
        self.follow = true;
        self
    }

    pub fn allow_http(mut self) -> Self {
        self.allow_http = true;
        self
    }

    /// Sends the request. A non-2xx status is a `Reply`, not an error; see `Reply::success`.
    pub async fn send(self) -> Result<Reply, String> {
        let real = Url::parse(self.url.trim()).map_err(|_| "Invalid address")?;
        let scheme_ok = real.scheme() == "https" || (self.allow_http && real.scheme() == "http");
        if !scheme_ok || real.host_str().is_none() {
            return Err("Only secure web addresses are supported".into());
        }
        let url = route(real)?;
        let mut builder = client(self.follow, self.allow_http)?
            .request(self.method, url)
            .timeout(self.timeout);
        for (name, value) in &self.headers {
            builder = builder.header(name, value);
        }
        builder = match self.body {
            Body::Empty => builder,
            Body::Json(value) => builder.json(&value),
            Body::Form(fields) => builder.form(&fields),
            Body::Bytes(bytes, mime) => builder.header("Content-Type", mime).body(bytes),
            Body::Multipart(form) => builder.multipart(form),
        };
        let mut response = builder.send().await.map_err(|error| {
            if error.is_timeout() {
                "The service took too long to answer"
            } else {
                "Could not reach the service. Check your connection."
            }
        })?;
        if response.content_length().is_some_and(|n| n > self.limit as u64) {
            return Err("The service response is too large".into());
        }
        let (status, headers) = (response.status().as_u16(), response.headers().clone());
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "The connection dropped while reading the response")?
        {
            if body.len() + chunk.len() > self.limit {
                return Err("The service response is too large".into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply { status, headers, body })
    }

    pub async fn json(self) -> Result<Value, String> {
        self.send().await?.success()?.json()
    }
}

#[cfg(feature = "fixture-network")]
fn route(real: Url) -> Result<Url, String> {
    let Ok(origin) = std::env::var(FIXTURE_ORIGIN) else {
        return Ok(real);
    };
    let base = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    if base.scheme() != "http" || base.host_str() != Some("127.0.0.1") {
        return Err("Fixture origin must be http://127.0.0.1:<port>".into());
    }
    let mut routed = base;
    routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
    routed.set_query(real.query());
    Ok(routed)
}

#[cfg(not(feature = "fixture-network"))]
fn route(real: Url) -> Result<Url, String> {
    Ok(real)
}

fn client(follow: bool, http: bool) -> Result<&'static Client, String> {
    static CLIENTS: [OnceLock<Result<Client, String>>; 4] = [const { OnceLock::new() }; 4];
    CLIENTS[usize::from(follow) + 2 * usize::from(http)]
        .get_or_init(|| {
            Client::builder()
                .redirect(if follow { redirect::Policy::limited(5) } else { redirect::Policy::none() })
                .connect_timeout(Duration::from_secs(5))
                .https_only(!http && !cfg!(feature = "fixture-network"))
                .user_agent("Tezbar-Extension/0.1")
                .build()
                .map_err(|_| "Could not start the HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// A link that is safe to hand to the browser.
pub fn safe_link(raw: &str) -> Option<String> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw.trim()).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_reject_scripts_and_credentials() {
        assert_eq!(safe_link("https://example.com/a").as_deref(), Some("https://example.com/a"));
        for bad in ["javascript:alert(1)", "file:///c:/x", "https://u:p@example.com", "nope", "https://a\n.com"] {
            assert!(safe_link(bad).is_none(), "{bad}");
        }
    }
}
