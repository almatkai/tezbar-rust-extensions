use crate::text;
use reqwest::{redirect, Client, RequestBuilder};
use serde_json::Value;
use std::{net::IpAddr, sync::OnceLock, time::Duration};
use url::{Host, Url};

const MAX_BODY: usize = 4 * 1024 * 1024;

pub fn endpoint(service: &str, path: &str) -> Result<Url, String> {
    let mut url = Url::parse(service).map_err(|e| e.to_string())?;
    url.set_path(path);
    if let Some(value) = std::env::var_os("TEZBAR_DESIGN_FIXTURE_ORIGIN") {
        let value = value.to_str().ok_or("Invalid fixture origin")?;
        let mut fixture = Url::parse(value).map_err(|_| "Invalid fixture origin")?;
        let ip = match fixture.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
            _ => return Err("Fixture must be a numeric loopback origin".into()),
        };
        if !ip.is_loopback()
            || fixture.scheme() != "http"
            || fixture.port().is_none()
            || !fixture.username().is_empty()
            || fixture.password().is_some()
            || fixture.path() != "/"
            || fixture.query().is_some()
            || fixture.fragment().is_some()
        {
            return Err("Invalid loopback fixture origin".into());
        }
        fixture.set_path(path);
        url = fixture;
    }
    Ok(url)
}

fn client(url: &Url) -> Result<&'static Client, String> {
    static PRODUCTION: OnceLock<Result<Client, String>> = OnceLock::new();
    static FIXTURE: OnceLock<Result<Client, String>> = OnceLock::new();
    let fixture = url.scheme() == "http";
    let cache = if fixture { &FIXTURE } else { &PRODUCTION };
    cache
        .get_or_init(|| {
            let builder = Client::builder()
                .user_agent("TezbarDesignTools/0.1")
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(10))
                .redirect(redirect::Policy::none());
            let builder = if fixture {
                builder.no_proxy()
            } else {
                builder.https_only(true)
            };
            builder.build().map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn body(request: RequestBuilder) -> Result<String, String> {
    let mut response = request
        .send()
        .await
        .map_err(|_| "Unable to reach the service")?;
    if !response.status().is_success() {
        return Err(format!(
            "Service returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read service response")?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err("Service response exceeds the size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "Service returned invalid UTF-8".into())
}

pub async fn get(url: Url) -> Result<String, String> {
    body(client(&url)?.get(url)).await
}

pub async fn json(url: Url) -> Result<Value, String> {
    serde_json::from_str(&get(url).await?).map_err(|_| "Service returned invalid JSON".into())
}

pub async fn react(data: Value) -> Result<String, String> {
    let url = endpoint("https://svgl.app", "/api/svgs/svgr")?;
    let response: Value = serde_json::from_str(&body(client(&url)?.post(url).json(&data)).await?)
        .map_err(|_| "Svgl returned invalid React component JSON")?;
    let component = text(&response, "data");
    if component.is_empty() {
        return Err("Svgl returned an empty React component".into());
    }
    Ok(component.to_owned())
}
