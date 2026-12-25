//! Reads an answer line by line while it arrives, which `web::Request` cannot do.
use reqwest::{header::HeaderValue, redirect::Policy, Client, Method, Response};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};

/// The longest line that is accepted.
const MAX_LINE: usize = 1024 * 1024;

pub struct Lines {
    response: Response,
    buffer: Vec<u8>,
    ended: bool,
}

impl Lines {
    pub fn new(response: Response) -> Self {
        Self { response, buffer: vec![], ended: false }
    }

    /// The next line without its end, or `None` after the last one. Nothing is lost when the
    /// returned future is dropped.
    pub async fn next(&mut self) -> Result<Option<String>, String> {
        loop {
            if let Some(line) = cut(&mut self.buffer, self.ended) {
                return Ok(Some(line));
            }
            if self.ended {
                return Ok(None);
            }
            if self.buffer.len() > MAX_LINE {
                return Err("The service sent more than Tezbar accepts at once".into());
            }
            match self.response.chunk().await {
                Ok(Some(bytes)) => self.buffer.extend_from_slice(&bytes),
                Ok(None) => self.ended = true,
                Err(_) => return Err("The connection dropped while reading the answer".into()),
            }
        }
    }
}

/// Takes the first line out of `buffer`. The rest without a line end counts once all is there.
fn cut(buffer: &mut Vec<u8>, ended: bool) -> Option<String> {
    let line: Vec<u8> = match buffer.iter().position(|b| *b == b'\n') {
        Some(end) => buffer.drain(..=end).collect(),
        None if ended && !buffer.is_empty() => std::mem::take(buffer),
        None => return None,
    };
    Some(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_owned())
}

/// Sends a request and returns as soon as the status is known. `http` allows a plain address,
/// for a server that the user set up. A token is only ever sent to the host of `url`.
pub async fn open(method: Method, url: &str, token: &str, json: Option<&Value>, http: bool) -> Result<Response, String> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        let builder = Client::builder().redirect(Policy::none()).connect_timeout(Duration::from_secs(8));
        builder.user_agent("Tezbar-Extension/0.1").build().ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client")?;
    if !(url.starts_with("https://") || (http && url.starts_with("http://"))) {
        return Err("Only secure web addresses are supported".into());
    }
    let mut request = client.request(method, address(url));
    if !token.is_empty() {
        let mut header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| "The key contains characters a key cannot have")?;
        header.set_sensitive(true);
        request = request.header("Authorization", header);
    }
    if let Some(json) = json {
        request = request.json(json);
    }
    let sent = tokio::time::timeout(Duration::from_secs(60), request.send()).await;
    sent.map_err(|_| "The service took too long to answer")?.map_err(|_| "Could not reach the service. Check your connection.".into())
}

/// The first 64 KB of an answer, for a message about a failure.
pub async fn beginning(mut response: Response) -> Vec<u8> {
    let mut body = vec![];
    while let Ok(Ok(Some(chunk))) = tokio::time::timeout(Duration::from_secs(10), response.chunk()).await {
        body.extend_from_slice(&chunk);
        if body.len() > 64 * 1024 {
            break;
        }
    }
    body
}

/// Tests only: the same rerouting as `web::Request`.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match (std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN"), url::Url::parse(url)) {
        (Ok(origin), Ok(real)) if origin.starts_with("http://127.0.0.1:") => {
            let query = real.query().map(|q| format!("?{q}")).unwrap_or_default();
            format!("{origin}/{}{}{query}", real.host_str().unwrap_or_default(), real.path())
        }
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_any_border() {
        let wire = "Привет\r\n\n👋 end".as_bytes();
        for size in 1..9 {
            let (mut buffer, mut lines) = (vec![], vec![]);
            for chunk in wire.chunks(size) {
                buffer.extend_from_slice(chunk);
                lines.extend(std::iter::from_fn(|| cut(&mut buffer, false)));
            }
            assert_eq!(lines, ["Привет", ""], "chunk size {size}");
            assert_eq!(cut(&mut buffer, true).as_deref(), Some("👋 end"));
            assert_eq!(cut(&mut buffer, true), None);
        }
    }
}
