use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;

pub struct Http {
    client: Client,
    #[cfg(feature = "qa")]
    loopback: Option<Url>,
}

impl Http {
    pub fn production() -> Result<Self, String> {
        Ok(Self {
            client: Self::builder()
                .https_only(true)
                .build()
                .map_err(|_| "HTTP setup failed")?,
            #[cfg(feature = "qa")]
            loopback: None,
        })
    }

    fn builder() -> reqwest::ClientBuilder {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent("Tezbar public-service extension")
    }

    #[cfg(feature = "qa")]
    pub fn fixture() -> Result<Self, String> {
        let origin = std::env::var("TEZBAR_QA_ORIGIN").map_err(|_| "Missing fixture origin")?;
        let url = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().is_none()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Fixture requires a numeric loopback origin".into());
        }
        Ok(Self {
            client: Self::builder().build().map_err(|_| "HTTP setup failed")?,
            loopback: Some(url),
        })
    }

    pub async fn get(
        &self,
        ctx: &ExtensionContext,
        url: Url,
        credential: Option<(&str, &str)>,
    ) -> Result<Value, String> {
        #[cfg(feature = "qa")]
        let url = if let Some(origin) = &self.loopback {
            let mut fixture = origin.clone();
            fixture.set_path(url.path());
            fixture.set_query(url.query());
            fixture
        } else {
            url
        };

        let work = async {
            let mut request = self.client.get(url).header("Accept", "application/json");
            if let Some((name, value)) = credential {
                let mut header = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|_| "Invalid API credential")?;
                header.set_sensitive(true);
                request = request.header(name, header);
            }
            let mut response = request
                .send()
                .await
                .map_err(|_| "Service request failed or timed out")?;
            if !response.status().is_success() {
                return Err(match response.status().as_u16() {
                    401 | 403 => "Service denied access. Check credentials and availability.",
                    404 => "Service could not find the requested data.",
                    429 => "Service rate limit reached. Try again later.",
                    _ => "Service returned an unexpected HTTP status.",
                }
                .into());
            }
            const LIMIT: usize = 2 * 1024 * 1024;
            if response
                .content_length()
                .is_some_and(|size| size > LIMIT as u64)
            {
                return Err("Service response exceeded the size limit".into());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "Service response was interrupted")?
            {
                if body.len() + chunk.len() > LIMIT {
                    return Err("Service response exceeded the size limit".into());
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&body).map_err(|_| "Service returned invalid JSON".into())
        };
        tokio::select! {
            biased;
            _ = ctx.cancelled() => Err("Request cancelled".into()),
            result = work => result,
        }
    }
}

pub fn setting<'a>(payload: &'a Value, name: &str, default: &'a str) -> &'a str {
    payload["preferences"][name].as_str().unwrap_or(default)
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

pub fn settings_action() -> Value {
    json!({"id":"settings","title":"Open Extension Preferences","kind":"action"})
}

pub async fn open_settings(ctx: &ExtensionContext) -> Result<Value, String> {
    ctx.host(
        "host.settings.open",
        json!({"surface":"settings-extensions"}),
    )
    .await?;
    Ok(tezbar_extension_sdk::unchanged())
}
