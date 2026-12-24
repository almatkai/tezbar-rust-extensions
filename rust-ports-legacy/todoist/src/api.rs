use reqwest::{redirect::Policy, Client, Method, Response, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, net::SocketAddrV4, time::Duration};

pub(crate) const AUTH_REJECTED: &str =
    "Todoist rejected the API token. Update it in Tezbar’s Todoist preferences.";
const WRITE_UNCERTAIN: &str =
    "Todoist did not confirm the change. Check Todoist before submitting it again.";
const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_PAGES: usize = 32;

pub struct Api {
    http: Client,
    base: Url,
}

pub(crate) struct Account<'a> {
    api: &'a Api,
    token: &'a str,
}

#[derive(Deserialize)]
struct Page {
    #[serde(alias = "items")]
    results: Vec<Value>,
    next_cursor: Option<String>,
}

impl Api {
    pub fn production() -> Result<Self, String> {
        Self::new("https://api.todoist.com/api/v1/")
    }

    /// The standalone protocol fixture can use only an IPv4 loopback server.
    pub fn loopback(address: SocketAddrV4) -> Result<Self, String> {
        if !address.ip().is_loopback() {
            return Err("Fixture endpoint must be loopback.".into());
        }
        Self::new(&format!("http://{address}/api/v1/"))
    }

    fn new(base: &str) -> Result<Self, String> {
        let http = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| "Could not initialize the Todoist HTTP client.")?;
        Ok(Self {
            http,
            base: Url::parse(base).map_err(|_| "Invalid Todoist API endpoint.")?,
        })
    }

    pub(crate) fn account<'a>(&'a self, token: &'a str) -> Account<'a> {
        Account { api: self, token }
    }
}

impl Account<'_> {
    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, String> {
        let mut url = self.api.base.clone();
        url.path_segments_mut()
            .map_err(|_| "Invalid Todoist API endpoint.")?
            .pop_if_empty()
            .extend(path.split('/'));
        Ok(self.api.http.request(method, url).bearer_auth(self.token))
    }

    async fn response(
        &self,
        request: reqwest::RequestBuilder,
        mutation: bool,
    ) -> Result<Response, String> {
        let response = request.send().await.map_err(|_| {
            if mutation {
                WRITE_UNCERTAIN
            } else {
                "Could not reach Todoist or the request timed out."
            }
        })?;
        let status = response.status();
        match status.as_u16() {
            400 | 422 => Err("Todoist rejected the supplied fields or filter syntax.".into()),
            401 => Err(AUTH_REJECTED.into()),
            403 => Err(
                "Todoist denied access. Check the account, plan, or project permissions.".into(),
            ),
            404 => Err("This Todoist item is unavailable.".into()),
            429 => Err("Todoist rate limit reached. Try again later.".into()),
            408 | 500..=599 if mutation => Err(WRITE_UNCERTAIN.into()),
            _ if status.is_success() => Ok(response),
            _ => Err(format!("Todoist returned HTTP {}.", status.as_u16())),
        }
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, String> {
        let mut response = self.response(request, false).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the Todoist response.")?
        {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err("Todoist response exceeds the size limit.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "Invalid JSON response from Todoist.".into())
    }

    pub(crate) async fn get(&self, path: &str) -> Result<Value, String> {
        self.json(self.request(Method::GET, path)?).await
    }

    pub(crate) async fn pages(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Vec<Value>, String> {
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        let mut results = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut request = self
                .request(Method::GET, path)?
                .query(params)
                .query(&[("limit", 100)]);
            if let Some(cursor) = &cursor {
                request = request.query(&[("cursor", cursor)]);
            }
            let page: Page = serde_json::from_value(self.json(request).await?)
                .map_err(|_| "Invalid Todoist page response.")?;
            results.extend(page.results);
            let Some(next) = page.next_cursor else {
                return Ok(results);
            };
            if next.is_empty() || !seen.insert(next.clone()) {
                return Err("Todoist returned an invalid pagination cursor.".into());
            }
            cursor = Some(next);
        }
        Err("Todoist returned too many pages. Narrow the view and try again.".into())
    }

    pub(crate) async fn sync_read(&self, resources: &[&str]) -> Result<Value, String> {
        self.json(self.request(Method::POST, "sync")?.form(&[
            ("sync_token", "*".into()),
            ("resource_types", json!(resources).to_string()),
        ]))
        .await
    }

    pub(crate) async fn write(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(), String> {
        let request = self.request(method, path)?;
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        self.response(request, true).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_endpoint_rejects_non_loopback_addresses() {
        assert!(Api::loopback("192.0.2.1:4444".parse().unwrap()).is_err());
    }

    #[test]
    fn production_client_uses_only_the_official_base() {
        assert_eq!(
            Api::production().unwrap().base.as_str(),
            "https://api.todoist.com/api/v1/"
        );
    }

    #[test]
    fn page_contract_distinguishes_empty_and_malformed_data() {
        for field in ["items", "results"] {
            let page = serde_json::from_value::<Page>(json!({(field):[]})).unwrap();
            assert!(page.results.is_empty() && page.next_cursor.is_none());
        }
        assert!(serde_json::from_value::<Page>(json!({"next_cursor":null})).is_err());
    }
}
