//! Two kinds of request the shared kit does not offer: a server with a certificate nobody has
//! signed, and a file that is too large to keep in memory.
use reqwest::{redirect, Client, Method, Response};
use std::{path::Path, sync::OnceLock, time::Duration};
use tezbar_port_kit::web::{self, Reply};
use tokio::io::AsyncWriteExt;
use url::Url;

/// Tests only: every request goes to `<origin>/<real host>/<path>?<query>`, as in the kit.
#[cfg(feature = "fixture-network")]
fn route(real: Url) -> Result<Url, String> {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").map_err(|_| "The test gave no server")?;
    let mut routed = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    if routed.scheme() != "http" || routed.host_str() != Some("127.0.0.1") {
        return Err("Fixture origin must be http://127.0.0.1:<port>".into());
    }
    routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
    routed.set_query(real.query());
    Ok(routed)
}

#[cfg(not(feature = "fixture-network"))]
fn route(real: Url) -> Result<Url, String> {
    Ok(real)
}

fn client(unverified: bool) -> Result<&'static Client, String> {
    static CLIENTS: [OnceLock<Result<Client, String>>; 2] = [const { OnceLock::new() }; 2];
    CLIENTS[usize::from(unverified)]
        .get_or_init(|| {
            Client::builder()
                // A server without a verified certificate must not send the token anywhere else.
                .redirect(if unverified { redirect::Policy::none() } else { redirect::Policy::limited(5) })
                .danger_accept_invalid_certs(unverified)
                .connect_timeout(Duration::from_secs(5))
                .https_only(!cfg!(feature = "fixture-network"))
                .user_agent("Tezbar-Extension/0.1")
                .build()
                .map_err(|_| "Could not start the HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn send(client: &Client, request: &web::Request) -> Result<Response, String> {
    let real = Url::parse(&request.url).ok().filter(|url| url.scheme() == "https").ok_or("Only secure web addresses are supported")?;
    let mut builder = client.request(Method::GET, route(real)?).timeout(request.timeout);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    builder.send().await.map_err(|error| {
        String::from(if error.is_timeout() {
            "The service took too long to answer"
        } else {
            "Could not reach the service. Check your connection."
        })
    })
}

const DROPPED: &str = "The connection dropped while reading the response";
const TOO_LARGE: &str = "The service response is too large";

/// A GET request that accepts any certificate. Only for a server whose user asked for that.
pub async fn get_unverified(request: web::Request) -> Result<Reply, String> {
    let mut response = send(client(true)?, &request).await?;
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| DROPPED)? {
        if body.len() + chunk.len() > request.limit {
            return Err(TOO_LARGE.into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, headers, body })
}

/// Downloads into a file piece by piece, within the limit and the time of the request.
pub async fn download(request: web::Request, target: &Path) -> Result<(), String> {
    let mut response = send(client(false)?, &request).await?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let reply = Reply { status, headers: response.headers().clone(), body: vec![] };
        return reply.success().map(|_| ());
    }
    let unsaved = |error: std::io::Error| format!("Could not save the file: {error}");
    let mut file = tokio::fs::File::create(target).await.map_err(unsaved)?;
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| DROPPED)? {
        size += chunk.len();
        if size > request.limit {
            return Err(TOO_LARGE.into());
        }
        file.write_all(&chunk).await.map_err(unsaved)?;
    }
    file.flush().await.map_err(unsaved)?;
    if size == 0 { Err("The service sent an empty file".into()) } else { Ok(()) }
}
