//! What connections made without `web::Request` of the shared kit need: that one cannot stream and
//! cannot accept a certificate the user trusts. No redirect is followed here.
use url::Url;

/// Tests only: the same rerouting as `web::Request`, to `<origin>/<real host>/<path>?<query>`.
/// Without a test server the request goes nowhere.
#[cfg(feature = "fixture-network")]
pub fn route(mut url: Url) -> Url {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").ok().and_then(|origin| Url::parse(&origin).ok());
    let port = origin.filter(|origin| origin.scheme() == "http" && origin.host_str() == Some("127.0.0.1")).and_then(|origin| origin.port()).unwrap_or(9);
    let path = format!("/{}{}", url.host_str().unwrap_or_default(), url.path());
    let _ = url.set_scheme("http");
    let _ = url.set_host(Some("127.0.0.1"));
    let _ = url.set_port(Some(port));
    url.set_path(&path);
    url
}

#[cfg(not(feature = "fixture-network"))]
pub fn route(url: Url) -> Url {
    url
}

/// The body of an answer, of at most `limit` bytes. The second value says that it was cut there.
pub async fn body(mut response: reqwest::Response, limit: usize) -> Result<(Vec<u8>, bool), String> {
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
        let room = limit - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() > room {
            return Ok((bytes, true));
        }
    }
    Ok((bytes, false))
}
