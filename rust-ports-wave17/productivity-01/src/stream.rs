//! One POST request whose answer may arrive piece by piece as server-sent events. `web::Request`
//! of the shared kit reads a response only as a whole.
use crate::task::Fault;
use reqwest::header::HeaderValue;
use serde_json::Value;
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use url::Url;

const MAX_BODY: usize = 8 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

pub struct Call<'a> {
    /// The name of the service, for messages.
    pub service: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'static str, String)],
    pub body: &'a Value,
    /// Accept `http://`, for an address the user typed.
    pub allow_http: bool,
}

pub enum Outcome {
    /// Everything at once, with its status: an answer or a refusal.
    Whole(u16, Value),
    /// The events were given to `take`. Whether one of them was the last.
    Streamed(bool),
}

/// The complete lines in a stream of bytes.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let end = self.0.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let whole: Vec<u8> = self.0.drain(..end).collect();
        String::from_utf8_lossy(&whole).lines().map(str::to_owned).collect()
    }
}

/// Sends the request. `take` gets every event and says whether it was the last one.
pub async fn post(ctx: &ExtensionContext, call: Call<'_>, mut take: impl FnMut(&Value) -> Result<bool, Fault> + Send) -> Result<Outcome, Fault> {
    let service = call.service;
    let too_much = || Fault::from(format!("{service} sent more than Tezbar accepts at once."));
    let mut response = connect(&call).await?;
    let status = response.status().as_u16();
    let kind = response.headers().get("content-type").and_then(|t| t.to_str().ok()).unwrap_or_default();
    if status != 200 || !kind.contains("event-stream") {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err(too_much());
            }
        }
        return Ok(Outcome::Whole(status, serde_json::from_slice(&bytes).unwrap_or_default()));
    }
    let (mut lines, mut ended) = (Lines::default(), false);
    let (mut dirty, mut drawn) = (false, None::<Instant>);
    loop {
        let wait = drawn.map_or(Duration::ZERO, |at| REDRAW.saturating_sub(at.elapsed()));
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk,
            _ = tokio::time::sleep(wait), if dirty => {
                (dirty, drawn) = (false, Some(Instant::now()));
                let _ = ctx.invalidate();
                continue;
            }
        };
        // The last line may lack its end.
        let (ready, over) = match chunk {
            Ok(Some(bytes)) => (lines.push(&bytes), false),
            Ok(None) | Err(_) => (lines.push(b"\n"), true),
        };
        if lines.0.len() > MAX_BODY {
            return Err(too_much());
        }
        // Lines that start with ":" only keep the connection open.
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                ended = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
            ended |= take(&event)?;
            dirty = true;
        }
        if over {
            return Ok(Outcome::Streamed(ended));
        }
    }
}

fn client(http: bool) -> Option<&'static reqwest::Client> {
    static CLIENTS: [OnceLock<Option<reqwest::Client>>; 2] = [const { OnceLock::new() }; 2];
    let made = CLIENTS[usize::from(http)].get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(300))
            .https_only(!http && !cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref()
}

async fn connect(call: &Call<'_>) -> Result<reqwest::Response, Fault> {
    let service = call.service;
    let url = Url::parse(call.url).map_err(|_| Fault::key(format!("The address of {service} in the extension settings is not valid.")))?;
    let http = call.allow_http && url.scheme() == "http";
    if url.host_str().is_none() || !(http || url.scheme() == "https") {
        return Err(Fault::key(format!("The address of {service} in the extension settings must start with https:// or http://.")));
    }
    let client = client(http).ok_or("Could not start the HTTP client.")?;
    let mut request = client.post(address(url)).json(call.body);
    for (name, value) in call.headers {
        let mut value = HeaderValue::from_str(value).map_err(|_| Fault::key("The API key contains characters a key cannot have."))?;
        value.set_sensitive(true);
        request = request.header(*name, value);
    }
    request.send().await.map_err(|error| {
        if error.is_timeout() {
            format!("{service} took too long to answer. Try again.").into()
        } else {
            format!("Could not reach {service}. Check your connection.").into()
        }
    })
}

/// A large public file, to be read piece by piece. It sends no key, so redirects are followed.
pub async fn get(service: &str, url: &str) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client.")?;
    let url = Url::parse(url).map_err(|_| "This address is not valid.")?;
    client.get(address(url)).send().await.map_err(|_| format!("Could not reach {service}. Check your connection.").into())
}

/// Tests only: the same rerouting as `web::Request`.
#[cfg(feature = "fixture-network")]
fn address(url: Url) -> Url {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").unwrap_or_default();
    match Url::parse(&origin) {
        Ok(mut routed) if routed.scheme() == "http" && routed.host_str() == Some("127.0.0.1") => {
            routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
            routed.set_query(url.query());
            routed
        }
        _ => url,
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: Url) -> Url {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_any_border() {
        let wire = "data: Привет\r\n\r\ndata: 👋\n";
        for size in 1..9 {
            let mut lines = Lines::default();
            let got: Vec<String> = wire.as_bytes().chunks(size).flat_map(|c| lines.push(c)).filter(|l| !l.is_empty()).collect();
            assert_eq!(got, ["data: Привет", "data: 👋"], "pieces of {size}");
        }
    }
}
