use crate::{id, text, Provider};
use reqwest::{header, Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use url::Url;

#[derive(Serialize, Deserialize)]
pub struct Account {
    provider: Provider,
    key: String,
    token: String,
    #[serde(default)]
    pub binding: [u8; 16],
    pub default_list: Option<Destination>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
    pub name: String,
}

impl Account {
    pub fn new(provider: Provider, values: &Value) -> Result<Self, String> {
        let token = text(values, "token").trim();
        let key = if provider == Provider::Trello {
            text(values, "key").trim()
        } else {
            ""
        };
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= 4096
                && s.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        };
        if !valid(token) || (provider == Provider::Trello && !valid(key)) {
            return Err("Enter your own valid API credential.".into());
        }
        Ok(Self {
            provider,
            key: key.into(),
            token: token.into(),
            binding: crate::random_bytes()?,
            default_list: None,
        })
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    fn authorization(&self) -> Result<header::HeaderValue, String> {
        let value = match self.provider {
            Provider::Trello => format!(
                "OAuth oauth_consumer_key=\"{}\", oauth_token=\"{}\"",
                self.key, self.token
            ),
            Provider::Asana => format!("Bearer {}", self.token),
            Provider::ClickUp => self.token.clone(),
        };
        let mut value = header::HeaderValue::from_str(&value)
            .map_err(|_| "The stored API credential is invalid.")?;
        value.set_sensitive(true);
        Ok(value)
    }

    fn redact(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                for secret in [&self.token, &self.key] {
                    if !secret.is_empty() && text.contains(secret.as_str()) {
                        *text = text.replace(secret, "[redacted]");
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.redact(item)),
            Value::Object(items) => items.values_mut().for_each(|item| self.redact(item)),
            _ => {}
        }
    }
}

pub fn client() -> Result<Client, String> {
    let builder = Client::builder()
        .user_agent("Tezbar-task-services/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20));
    builder.build().map_err(|_| "Could not initialize provider networking.".into())
}

pub struct Api<'a> {
    pub client: &'a Client,
    pub account: &'a Account,
}

impl Api<'_> {
    pub fn endpoint(&self, path: &str) -> Result<Url, String> {
        let root = match self.account.provider {
            Provider::Trello => "https://api.trello.com",
            Provider::Asana => "https://app.asana.com",
            Provider::ClickUp => "https://api.clickup.com",
        };
        if !path.starts_with('/') || !path[1..].split('/').all(id) {
            return Err("Invalid provider route.".into());
        }
        #[cfg(feature = "fixture-network")]
        let root = {
            let fixture = std::env::var("TEZBAR_TASK_SERVICES_FIXTURE")
                .ok()
                .and_then(|raw| Url::parse(&raw).ok())
                .filter(|url| {
                    url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
                        && url.port().is_some() && url.path() == "/" && url.query().is_none()
                        && url.fragment().is_none() && url.username().is_empty()
                        && url.password().is_none()
                })
                .ok_or("An explicit IPv4 loopback fixture port is required.")?;
            // Validate against the production base first. Only the fixture build rewrites it.
            if !root.starts_with("https://") {
                return Err("Invalid API origin.".into());
            }
            fixture.origin().ascii_serialization()
        };
        Url::parse(&format!("{root}{path}")).map_err(|_| "Invalid provider route.".into())
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        self.request(Method::GET, path, query, None).await
    }

    pub async fn write(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), String> {
        self.request(method, path, &[], body).await.map(|_| ())
    }

    async fn request(
        &self, method: Method, path: &str, query: &[(&str, &str)], body: Option<Value>,
    ) -> Result<Value, String> {
        let writing = method != Method::GET;
        let unconfirmed = "The provider did not confirm the change. Check it before retrying.";
        let mut request = self.client.request(method, self.endpoint(path)?)
            .query(query)
            .header(header::ACCEPT, "application/json")
            .header(header::AUTHORIZATION, self.account.authorization()?);
        if let Some(value) = body {
            request = request.json(&value);
        }
        let mut response = request.send().await.map_err(|_| {
            if writing { unconfirmed } else { "Could not reach the provider." }
        })?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                300..=399 => "Blocked a provider redirect.",
                400 | 422 => "The provider rejected the input. Check the required fields.",
                401 => "Authentication denied. Check the saved API credential.",
                403 => "Action denied by the provider. Check account access and token permissions.",
                404 | 410 | 409 => "This item may be stale or inaccessible. Refresh and choose it again.",
                429 => "Provider rate limit reached. Wait and refresh.",
                500..=599 if writing => unconfirmed,
                _ => "The provider returned an unexpected status.",
            }.into());
        }
        // A successful status has acknowledged the mutation. Never offer a replay because
        // its response body was empty, malformed, or unusually large.
        if writing {
            return Ok(Value::Null);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "Could not read the provider response.")? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err("The provider response exceeded 2 MiB. Open it in the provider to continue.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut result = serde_json::from_slice(&bytes).map_err(|_| "The provider returned invalid JSON.")?;
        self.account.redact(&mut result);
        Ok(result)
    }

    pub async fn user(&self) -> Result<String, String> {
        let value = match self.account.provider {
            Provider::Trello => self.get("/1/members/me", &[("fields", "id")]).await?,
            Provider::Asana => self.get("/api/1.0/users/me", &[("opt_fields", "gid")]).await?["data"].clone(),
            Provider::ClickUp => self.get("/api/v2/user", &[]).await?["user"].clone(),
        };
        crate::item_id(&value, if self.account.provider == Provider::Asana { "gid" } else { "id" })
            .ok_or_else(|| "The provider did not confirm the account.".into())
    }
}

pub fn web_url(provider: Provider, raw: &str) -> Option<String> {
    let origin = match provider {
        Provider::Trello => "https://trello.com",
        Provider::Asana => "https://app.asana.com",
        Provider::ClickUp => "https://app.clickup.com",
    };
    let url = Url::parse(raw).ok()?;
    if url.origin().ascii_serialization() != origin || !url.username().is_empty()
        || url.password().is_some() || url.query().is_some() || url.fragment().is_some()
        || url.as_str().len() > 1024
    {
        return None;
    }
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_links_require_exact_https_provider_origin() {
        for url in ["http://trello.com/c/1", "https://trello.com.example.com/c/1",
            "https://trello.com:444/c/1", "https://user@trello.com/c/1",
            "https://trello.com/c/1?token=secret", "https://trello.com/c/1#secret"] {
            assert!(web_url(Provider::Trello, url).is_none());
        }
        assert!(web_url(Provider::Trello, "https://trello.com/c/1").is_some());
    }
}
