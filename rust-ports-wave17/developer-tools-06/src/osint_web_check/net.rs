//! Names, ports and pages of the website that is checked.
//!
//! In a build for the protocol tests nothing real is reachable: every name and every port has to be
//! listed in `TEZBAR_PORT_FIXTURE_NET`, a JSON object such as
//! `{"site.com": "127.0.0.1", "site.com:443": "127.0.0.1:50443", "dns": "127.0.0.1:50053"}`.
use crate::kit;
use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::{Resolver, TokioResolver};
use reqwest::{redirect, tls::TlsInfo, Certificate, Client, Response};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::net::TcpStream;
use url::Url;

const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn fixture(name: &str) -> Result<String, String> {
    let all = std::env::var("TEZBAR_PORT_FIXTURE_NET").unwrap_or_default();
    let all: Value = serde_json::from_str(&all).unwrap_or_default();
    all[name].as_str().map(str::to_owned).ok_or_else(|| format!("{name} does not answer"))
}

fn stand_in(host: &str, port: u16) -> Result<SocketAddr, String> {
    fixture(&format!("{host}:{port}"))?.parse().map_err(|_| "Bad address in the test".to_owned())
}

/// The host of an address, without the brackets of IPv6.
pub fn host(url: &Url) -> String {
    url.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']').to_owned()
}

pub async fn lookup(host: &str) -> Result<IpAddr, String> {
    let missing = || format!("The address of {host} was not found");
    if TEST_BUILD {
        return fixture(host)?.parse().map_err(|_| missing());
    }
    let mut found = tokio::net::lookup_host((host, 0)).await.map_err(|_| missing())?;
    found.next().map(|address| address.ip()).ok_or_else(missing)
}

pub async fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let failed = |_| format!("{host} does not answer on port {port}");
    if TEST_BUILD {
        return TcpStream::connect(stand_in(host, port)?).await.map_err(failed);
    }
    TcpStream::connect((host, port)).await.map_err(failed)
}

/// Asks the name servers of this computer.
pub fn resolver() -> Result<TokioResolver, String> {
    let mut builder = if TEST_BUILD {
        let place: SocketAddr = fixture("dns")?.parse().map_err(|_| "Bad address in the test")?;
        let mut server = NameServerConfig::tcp(place.ip());
        server.connections.iter_mut().for_each(|connection| connection.port = place.port());
        Resolver::builder_with_config(ResolverConfig::from_parts(None, vec![], vec![server]), TokioRuntimeProvider::default())
    } else {
        Resolver::builder_tokio().map_err(|_| "The name servers of this computer are not known")?
    };
    let options = builder.options_mut();
    options.timeout = Duration::from_secs(3);
    options.attempts = 1;
    builder.build().map_err(|error| error.to_string())
}

/// Requests one address without following a redirect.
async fn open(url: &Url, checked: bool) -> Result<Response, reqwest::Error> {
    let mut url = url.clone();
    let mut builder = Client::builder()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .user_agent("Tezbar-Extension/0.1")
        .danger_accept_invalid_certs(!checked)
        .tls_info(true);
    if TEST_BUILD {
        let name = host(&url);
        // Port 9 of this computer: nobody answers there.
        let place = stand_in(&name, url.port_or_known_default().unwrap_or(0)).unwrap_or(SocketAddr::from(([127, 0, 0, 1], 9)));
        let _ = url.set_port(Some(place.port()));
        builder = builder.resolve(&name, place);
        if let Some(authority) = fixture("authority").ok().and_then(|pem| Certificate::from_pem(pem.as_bytes()).ok()) {
            builder = builder.add_root_certificate(authority);
        }
    }
    builder.build()?.get(url).send().await
}

fn about_certificate(error: &reqwest::Error) -> bool {
    kit::causes(error).to_lowercase().contains("certificate")
}

fn reason(url: &Url, error: &reqwest::Error) -> String {
    let host = host(url);
    if about_certificate(error) {
        format!("The certificate of {host} is not trusted")
    } else if error.is_timeout() {
        format!("{host} took too long to answer")
    } else {
        format!("{host} could not be opened")
    }
}

#[derive(Default)]
pub struct Page {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Every redirect on the way: from where, to where.
    pub hops: Vec<(String, String)>,
    pub body: String,
}

/// Opens an address, follows up to ten redirects and keeps the first `keep` bytes of the text.
pub async fn fetch(start: &Url, keep: usize) -> Result<Page, String> {
    let (mut at, mut hops) = (start.clone(), vec![]);
    loop {
        let mut response = open(&at, true).await.map_err(|error| reason(&at, &error))?;
        let status = response.status().as_u16();
        let named = |name: &str| response.headers().get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        let target = named("location").filter(|_| matches!(status, 300..=303 | 307 | 308) && hops.len() < 10);
        let target = target.and_then(|to| at.join(&to).ok()).filter(|to| matches!(to.scheme(), "http" | "https"));
        if let Some(to) = target {
            hops.push((at.to_string(), to.to_string()));
            at = to;
            continue;
        }
        let headers = response.headers().iter().map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())).collect();
        let mut body = vec![];
        while body.len() < keep {
            match response.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(error) => return Err(reason(&at, &error)),
            }
        }
        body.truncate(keep);
        return Ok(Page { status, headers, hops, body: String::from_utf8_lossy(&body).into_owned() });
    }
}

/// The certificate of a site and whether this computer trusts it.
pub async fn certificate(site: &Url) -> Result<(Vec<u8>, bool), String> {
    let mut url = site.clone();
    url.set_scheme("https").map_err(|()| "This address has no certificate")?;
    url.set_path("/");
    url.set_query(None);
    let (response, trusted) = match open(&url, true).await {
        Ok(response) => (response, true),
        Err(error) if about_certificate(&error) => (open(&url, false).await.map_err(|error| reason(&url, &error))?, false),
        Err(error) => return Err(format!("No secure connection: {}", reason(&url, &error))),
    };
    let found = response.extensions().get::<TlsInfo>().and_then(TlsInfo::peer_certificate).map(<[u8]>::to_vec);
    found.map(|found| (found, trusted)).ok_or_else(|| "The server showed no certificate".into())
}
