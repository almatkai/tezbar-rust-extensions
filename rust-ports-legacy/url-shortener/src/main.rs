use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
enum Service {
    TinyUrl,
    Vgd,
}

impl Service {
    fn domain(self) -> &'static str {
        match self {
            Self::TinyUrl => "tinyurl.com",
            Self::Vgd => "v.gd",
        }
    }

    fn endpoint(self) -> Url {
        let path = match self {
            Self::TinyUrl => "api-create.php",
            Self::Vgd => "create.php",
        };
        Url::parse(&format!("https://{}/{path}", self.domain())).expect("fixed provider URL")
    }

    fn request_url(self, mut endpoint: Url, target: &Url) -> Url {
        if matches!(self, Self::Vgd) {
            endpoint.query_pairs_mut().append_pair("format", "simple");
        }
        endpoint
            .query_pairs_mut()
            .append_pair("url", target.as_str());
        endpoint
    }

    fn parse_result(self, bytes: &[u8]) -> Result<Url, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "The provider returned invalid text")?;
        let link =
            Url::parse(text.trim()).map_err(|_| "The provider did not return a short URL")?;
        if link.scheme() != "https"
            || link.host_str() != Some(self.domain())
            || link.path() == "/"
            || link.port().is_some()
            || !link.username().is_empty()
            || link.password().is_some()
        {
            return Err("The provider returned an unexpected short URL".into());
        }
        Ok(link)
    }
}

fn target(raw: &str) -> Result<Url, String> {
    let text = raw.trim();
    if text.len() > 8192 || text.chars().any(char::is_whitespace) {
        return Err("Enter a single URL of at most 8192 bytes".into());
    }
    let link = Url::parse(text).map_err(|_| "Enter a complete http:// or https:// URL")?;
    if !matches!(link.scheme(), "http" | "https") || link.host().is_none() {
        return Err("Only HTTP and HTTPS URLs are supported".into());
    }
    if !link.username().is_empty() || link.password().is_some() {
        return Err("Remove the username or password from the URL".into());
    }
    Ok(link)
}

struct Shortener {
    client: Client,
    #[cfg(feature = "fixture-network")]
    fixture_origin: Option<Url>,
}

impl Shortener {
    fn new() -> Result<Self, String> {
        #[cfg(feature = "fixture-network")]
        let origin = std::env::var("TEZBAR_URL_SHORTENER_FIXTURE")
            .ok()
            .map(|origin| {
                let url = Url::parse(&origin).map_err(|_| "Invalid loopback fixture URL")?;
                if url.scheme() != "http"
                    || url.host_str() != Some("127.0.0.1")
                    || url.port().is_none()
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err("Fixture must use a numeric loopback origin");
                }
                Ok(url)
            })
            .transpose()?;
        let tls_only = {
            #[cfg(feature = "fixture-network")]
            {
                origin.is_none()
            }
            #[cfg(not(feature = "fixture-network"))]
            {
                true
            }
        };
        let client = Client::builder()
            .https_only(tls_only)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            client,
            #[cfg(feature = "fixture-network")]
            fixture_origin: origin,
        })
    }

    async fn shorten(&self, service: Service, target: &Url) -> Result<Url, String> {
        let endpoint = service.endpoint();
        #[cfg(feature = "fixture-network")]
        let endpoint = match &self.fixture_origin {
            Some(origin) => origin
                .join(endpoint.path())
                .map_err(|_| "Invalid provider fixture path")?,
            None => endpoint,
        };
        let mut response = self
            .client
            .get(service.request_url(endpoint, target))
            .send()
            .await
            .map_err(|_| format!("Could not reach {}", service.domain()))?;
        if !response.status().is_success() {
            return Err(format!(
                "{} returned HTTP {}",
                service.domain(),
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the shortened URL")?
        {
            if bytes.len() + chunk.len() > 4096 {
                return Err("The provider response is too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        service.parse_result(&bytes)
    }

    async fn run(&self, ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
        let prefs = &payload["preferences"];
        let service = if prefs["domain"] == "5" {
            Service::Vgd
        } else {
            Service::TinyUrl
        };
        let selection = if command == "shorten-url" {
            Some(
                ctx.host("host.selection.read", json!({"kind":"text"}))
                    .await?,
            )
        } else {
            None
        };
        let raw = selection
            .as_ref()
            .map(|value| value.as_str().unwrap_or_default())
            .or_else(|| payload["argumentValues"]["url"].as_str())
            .unwrap_or_default();
        let link = self.shorten(service, &target(raw)?).await?;
        let (reply, message) = if selection.is_some() && prefs["clipboard"] != "2" {
            (
                ctx.host("host.clipboard.pasteText", json!({"text":link.as_str()}))
                    .await?,
                "Pasted the shortened URL",
            )
        } else {
            (
                sdk::copy(ctx, link.as_str()).await?,
                "Copied the shortened URL",
            )
        };
        if reply == false || reply["ok"] == false || reply["success"] == false {
            return Err("Tezbar could not deliver the shortened URL".into());
        }
        Ok(sdk::no_view(message))
    }
}

impl Extension for Shortener {
    fn id(&self) -> &'static str {
        "com.tezbar.native.url-shortener"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["shorten-url", "shorten-url-withargs"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" => self.run(ctx, command, payload).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported URL Shortener operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Shortener::new()?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_query_and_fragment_in_a_single_provider_parameter() {
        let target = target("https://example.test/a?x=1&y=2#section").unwrap();
        let input = Service::Vgd.request_url(Service::Vgd.endpoint(), &target);
        assert_eq!(
            input.query_pairs().collect::<Vec<_>>(),
            [
                ("format".into(), "simple".into()),
                ("url".into(), target.as_str().into())
            ]
        );
    }

    #[test]
    fn rejects_invalid_input_and_mismatched_short_domains() {
        assert!(target("https://user:pass@example.test/a").is_err());
        assert!(target("file:///Users/example/file").is_err());
        assert!(target("https://exam ple.test/a").is_err());
        assert!(Service::Vgd.parse_result(b"https://v.gd/valid\n").is_ok());
        assert!(Service::Vgd
            .parse_result(b"https://evil.test/invalid")
            .is_err());
        assert!(Service::TinyUrl
            .parse_result(b"Error: invalid URL")
            .is_err());
    }
}
