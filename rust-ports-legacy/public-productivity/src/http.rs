use reqwest::{header, Client, Method, Response};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub const WOLFRAM: &str = "https://api.wolframalpha.com";
pub const GITHUB: &str = "https://api.github.com";
pub const CAL_GLOBAL: &str = "https://api.cal.com";
pub const CAL_EU: &str = "https://api.cal.eu";

pub struct Api<'a> {
    client: Client,
    origin: &'static str,
    credential: &'a str,
}

impl<'a> Api<'a> {
    pub fn new(origin: &'static str, credential: &'a str) -> Result<Self, String> {
        if ![WOLFRAM, GITHUB, CAL_GLOBAL, CAL_EU].contains(&origin) {
            return Err("Invalid service origin".into());
        }
        if credential.is_empty()
            || credential.len() > 512
            || !credential.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err("Set a valid credential in Extension Settings.".into());
        }
        #[cfg(feature = "fixture")]
        if !credential.starts_with("fixture-") {
            return Err("The fixture worker requires a synthetic credential.".into());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(12))
            .user_agent("Tezbar-Native-Public-Productivity/0.1")
            .build()
            .map_err(|_| "Could not initialize the service connection")?;
        Ok(Self {
            client,
            origin,
            credential,
        })
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        let base = origin(self.origin)?;
        let url = base.join(path).map_err(|_| "Invalid service path")?;
        if url.origin() != base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("The request is outside the service API".into());
        }
        Ok(url)
    }

    pub async fn wolfram(&self, query: &str, units: &str) -> Result<Response, String> {
        if self.origin != WOLFRAM {
            return Err("Invalid Wolfram service origin".into());
        }
        let mut url = self.url("/v1/simple")?;
        url.query_pairs_mut()
            .append_pair("i", query)
            .append_pair("units", units)
            .append_pair("width", "948")
            .append_pair("fontsize", "28")
            .append_pair("background", "white")
            .append_pair("foreground", "black")
            .append_pair("appid", self.credential);
        checked(
            self.client
                .get(url)
                .send()
                .await
                .map_err(|_| "Could not connect to Wolfram Alpha")?,
        )
    }

    pub async fn json(
        &self,
        method: Method,
        path: &str,
        version: &str,
        query: &[(&str, &str)],
        data: Option<&Value>,
    ) -> Result<Value, String> {
        if self.origin == WOLFRAM {
            return Err("Invalid JSON API origin".into());
        }
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {}", self.credential))
            .map_err(|_| "Invalid API credential")?;
        auth.set_sensitive(true);
        let url = self.url(path)?;
        let mut request = self
            .client
            .request(method, url)
            .header(header::AUTHORIZATION, auth)
            .query(query);
        if self.origin == GITHUB {
            request = request
                .header(header::ACCEPT, "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
        } else if !version.is_empty() {
            request = request.header("cal-api-version", version);
        }
        if let Some(data) = data {
            request = request.json(data);
        }
        let incoming = checked(
            request
                .send()
                .await
                .map_err(|_| "Could not complete the service request")?,
        )?;
        let bytes = body(incoming, 4 * 1024 * 1024).await?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        let mut json: Value =
            serde_json::from_slice(&bytes).map_err(|_| "The service returned invalid JSON")?;
        if self.origin == GITHUB {
            return Ok(json);
        }
        if json["status"] != "success" {
            return Err("Cal.com did not report success".into());
        }
        Ok(json["data"].take())
    }
}

#[cfg(not(feature = "fixture"))]
fn origin(pinned: &str) -> Result<Url, String> {
    Ok(Url::parse(pinned).expect("audited HTTPS origin"))
}

#[cfg(feature = "fixture")]
fn origin(_: &str) -> Result<Url, String> {
    let raw = std::env::var("TEZBAR_PUBLIC_PRODUCTIVITY_FIXTURE_ORIGIN")
        .map_err(|_| "Fixture origin required")?;
    let url = Url::parse(&raw).map_err(|_| "Invalid fixture origin")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Fixture must use an explicit IPv4 loopback origin".into());
    }
    Ok(url)
}

// The reqwest diagnostic may include the entire request URL, including an AppID.
fn checked(response: Response) -> Result<Response, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(match status.as_u16() {
        401 | 403 => "The service refused the credential or its permissions.".into(),
        429 => "The service rate limit was reached.".into(),
        501 => "The service could not compute an answer.".into(),
        code => format!("The service returned HTTP {code}."),
    })
}

pub async fn body(mut response: Response, limit: usize) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "The service response was interrupted")?
    {
        if chunk.len() > limit - output.len() {
            return Err("The service response exceeded the size limit".into());
        }
        output.extend_from_slice(&chunk);
    }
    Ok(output)
}
