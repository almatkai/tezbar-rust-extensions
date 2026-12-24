use crate::{text, Provider};
use reqwest::{header, Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;

#[derive(Deserialize, Serialize)]
pub struct Account {
    pub site: Url,
    pub email: String,
    pub cloud: String,
    token: String,
}

impl Account {
    pub fn from_form(provider: Provider, values: &Value) -> Result<Self, String> {
        let site = site_url(text(values, "site"))?;
        let email = text(values, "email").trim();
        let cloud = text(values, "cloud").trim();
        let token = text(values, "token").trim();
        if token.is_empty() || token.len() > 4096 || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Err("Enter a valid personal API token.".into());
        }
        if provider == Provider::Jira {
            if !site
                .host_str()
                .is_some_and(|s| s.ends_with(".atlassian.net"))
                || site.port().is_some()
                || site.path() != "/"
            {
                return Err("Enter the HTTPS address of your Jira Cloud site.".into());
            }
            if !email.contains('@') || email.contains(':') || email.len() > 254 {
                return Err("Enter your Atlassian account email.".into());
            }
            if !cloud_id(cloud) {
                return Err("Enter the Jira Cloud ID for this site.".into());
            }
        }
        Ok(Self {
            site,
            email: email.into(),
            cloud: cloud.into(),
            token: token.into(),
        })
    }
}

fn cloud_id(value: &str) -> bool {
    let lengths = [8, 4, 4, 4, 12];
    let parts: Vec<_> = value.split('-').collect();
    parts.len() == lengths.len()
        && parts.iter().zip(lengths).all(|(part, length)| {
            part.len() == length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

pub fn site_url(raw: &str) -> Result<Url, String> {
    let mut url = Url::parse(raw.trim()).map_err(|_| "Enter a valid HTTPS site URL.")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an HTTPS site URL without credentials, a query, or a fragment.".into());
    }
    url.path_segments_mut()
        .map_err(|_| "Invalid site URL.")?
        .pop_if_empty()
        .push("");
    Ok(url)
}

pub fn client() -> Result<Client, String> {
    let builder = Client::builder()
        .user_agent("Tezbar-work-tracking/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(12));
    #[cfg(feature = "fixture-network")]
    let builder = builder.no_proxy();
    builder
        .build()
        .map_err(|_| "Could not initialize provider networking.".into())
}

pub struct Api<'a> {
    pub client: &'a Client,
    pub provider: Provider,
    pub account: &'a Account,
}

pub struct Reply {
    pub data: Value,
    pub next: String,
}

impl Api<'_> {
    fn endpoint(&self, path: &str) -> Result<Url, String> {
        let mut base = match self.provider {
            Provider::Jira => Url::parse(&format!(
                "https://api.atlassian.com/ex/jira/{}/",
                self.account.cloud
            ))
            .map_err(|_| "Invalid Jira API URL.")?,
            Provider::GitLab => self.account.site.clone(),
        };
        for part in path.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains(['?', '#', '\\']) {
                return Err("Invalid provider route.".into());
            }
        }
        // All route components are fixed strings or separately validated identifiers.
        base = base.join(path).map_err(|_| "Invalid provider route.")?;
        #[cfg(feature = "fixture-network")]
        {
            let raw = std::env::var("TEZBAR_WORK_TRACKING_FIXTURE")
                .map_err(|_| "Loopback fixture URL is required.")?;
            let fixture = Url::parse(&raw).map_err(|_| "Invalid fixture URL.")?;
            if fixture.scheme() != "http"
                || fixture.host_str() != Some("127.0.0.1")
                || fixture.port().is_none()
                || fixture.path() != "/"
                || !fixture.username().is_empty()
                || fixture.password().is_some()
                || fixture.query().is_some()
                || fixture.fragment().is_some()
            {
                return Err("The fixture must use an explicit IPv4 loopback port.".into());
            }
            base = fixture
                .join(base.path())
                .map_err(|_| "Invalid fixture route.")?;
        }
        Ok(base)
    }

    pub fn web(&self, path: &str) -> Result<String, String> {
        let url = self
            .account
            .site
            .join(path)
            .map_err(|_| "Invalid provider link.")?;
        self.validate_web(url.as_str())
    }

    pub fn validate_web(&self, raw: &str) -> Result<String, String> {
        let url = Url::parse(raw).map_err(|_| "Invalid provider link.")?;
        if url.origin() != self.account.site.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || !url.path().starts_with(self.account.site.path())
        {
            return Err("The link points outside the configured provider site.".into());
        }
        Ok(url.into())
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Reply, String> {
        self.request(Method::GET, path, query, None).await
    }

    pub async fn write(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Value,
    ) -> Result<Value, String> {
        Ok(self.request(method, path, query, Some(body)).await?.data)
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Reply, String> {
        let url = self.endpoint(path)?;
        let writing =
            body.is_some() && !(path.ends_with("/search/jql") || path.ends_with("/graphql"));
        let builder = self
            .client
            .request(method, url)
            .query(query)
            .header(header::ACCEPT, "application/json");
        let mut builder = match self.provider {
            Provider::Jira => builder.basic_auth(&self.account.email, Some(&self.account.token)),
            Provider::GitLab => {
                let mut token = header::HeaderValue::from_str(&self.account.token)
                    .map_err(|_| "Invalid GitLab token.")?;
                token.set_sensitive(true);
                builder.header("PRIVATE-TOKEN", token)
            }
        };
        if let Some(body) = body {
            if !body.is_null() {
                builder = builder.json(&body);
            }
        }
        let mut response = builder.send().await.map_err(|_| {
            if writing {
                "The provider did not confirm the change. Check it before retrying."
            } else {
                "Could not reach the provider. Check your connection and site URL."
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status.as_u16() {
                400 | 422 => {
                    "The provider rejected the request. Check the input and required fields."
                }
                401 => "Authentication failed. Check your API token and account settings.",
                403 => "The provider denied access. Check token scopes and project permissions.",
                404 => "The item or feature is unavailable on this instance or to this account.",
                409 => "The item changed on the provider. Refresh and try again.",
                429 => "The provider rate limit was reached. Wait and refresh.",
                500..=599 if writing => {
                    "The provider did not confirm the change. Check it before retrying."
                }
                300..=399 => {
                    "The provider redirected the request. Check the configured site address."
                }
                _ => "The provider returned an unexpected status.",
            }
            .into());
        }
        let next = response
            .headers()
            .get("x-next-page")
            .and_then(|h| h.to_str().ok())
            .filter(|p| p.parse::<u32>().is_ok_and(|n| n > 1))
            .unwrap_or("")
            .to_owned();
        let mut bytes = Vec::new();
        let payload = async {
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "Could not read the provider response.")?
            {
                if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                    return Err("The provider response exceeded 8 MiB.");
                }
                bytes.extend_from_slice(&chunk);
            }
            if bytes.is_empty() {
                Ok(Value::Null)
            } else {
                serde_json::from_slice(&bytes).map_err(|_| "The provider returned invalid JSON.")
            }
        }
        .await;
        let data = match payload {
            Ok(data) => data,
            // The 2xx response already acknowledged the write. Do not present its form for replay.
            Err(_) if writing => Value::Null,
            Err(error) => return Err(error.into()),
        };
        Ok(Reply { data, next })
    }

    pub async fn verify(&self) -> Result<(), String> {
        let path = match self.provider {
            Provider::Jira => "rest/api/3/myself",
            Provider::GitLab => "api/v4/user",
        };
        let reply = self.get(path, &[]).await?.data;
        if self.provider == Provider::Jira {
            if text(&reply, "accountId").is_empty() {
                return Err("The Atlassian API did not confirm your account.".into());
            }
            // Confirm the browse address belongs to the same Cloud site without sending credentials to it.
            let tenant = self
                .account
                .site
                .join("_edge/tenant_info")
                .map_err(|_| "Invalid Jira site address.")?;
            #[cfg(feature = "fixture-network")]
            let tenant = {
                let fixture = self.endpoint("rest/api/3/myself")?;
                fixture
                    .join(tenant.path())
                    .map_err(|_| "Invalid fixture route.")?
            };
            let mut response = self
                .client
                .get(tenant)
                .send()
                .await
                .map_err(|_| "Could not confirm the Jira site address.")?;
            if !response.status().is_success() {
                return Err("Could not confirm the Jira site address.".into());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "Could not read the Jira site ID.")?
            {
                if bytes.len() + chunk.len() > 32_768 {
                    return Err("The Jira site ID response was too large.".into());
                }
                bytes.extend_from_slice(&chunk);
            }
            let tenant: Value =
                serde_json::from_slice(&bytes).map_err(|_| "Could not read the Jira site ID.")?;
            if !text(&tenant, "cloudId").eq_ignore_ascii_case(&self.account.cloud) {
                return Err("The Jira site address and Cloud ID do not match.".into());
            }
        } else if reply["id"].as_u64().is_none() {
            return Err("The GitLab API did not confirm your account.".into());
        }
        Ok(())
    }

    pub async fn graphql(&self, query: &str, variables: Value) -> Result<Value, String> {
        let value = self
            .write(
                Method::POST,
                "api/graphql",
                &[],
                json!({"query":query,"variables":variables}),
            )
            .await?;
        if value["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
            || !value["data"].is_object()
        {
            return Err("This GitLab instance could not run the query. Check feature availability and permissions.".into());
        }
        Ok(value["data"].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_addresses_require_https_without_embedded_secrets() {
        assert_eq!(
            site_url("https://gitlab.example.test/sub").unwrap().path(),
            "/sub/"
        );
        for url in [
            "http://gitlab.example.test",
            "https://person@example.test",
            "https://gitlab.example.test/?token=example",
            "https://gitlab.example.test/#fragment",
        ] {
            assert!(site_url(url).is_err());
        }
        assert!(cloud_id("10000000-1000-1000-1000-100000000000"));
        assert!(!cloud_id("10000000/1000-1000-1000-100000000000"));
    }

    #[test]
    fn provider_links_stay_on_the_configured_origin_and_subpath() {
        let account = Account::from_form(
            Provider::GitLab,
            &json!({
                "site":"https://gitlab.example.test/sub/", "token":"synthetic-value"
            }),
        )
        .unwrap();
        let client = client().unwrap();
        let api = Api {
            client: &client,
            provider: Provider::GitLab,
            account: &account,
        };
        assert!(api
            .validate_web("https://gitlab.example.test/sub/project")
            .is_ok());
        for url in [
            "https://gitlab.example.test/substitute/project",
            "https://another.example.test/sub/project",
            "https://gitlab.example.test:1234/sub/project",
            "https://user@gitlab.example.test/sub/project",
        ] {
            assert!(api.validate_web(url).is_err());
        }
    }
}
