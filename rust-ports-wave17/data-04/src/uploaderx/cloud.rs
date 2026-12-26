//! Storages compatible with S3, and the one of BunnyCDN: where a file goes, whether the place is
//! taken, the upload, and the link.
use super::sigv4::{encode, hex, Call, Key, EMPTY};
use crate::{
    kit::{self, text, Fault},
    server::Server,
};
use futures_util::stream;
use reqwest::Method;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tezbar_port_kit::{ui, web};
use tokio::io::AsyncReadExt;
use url::Url;

/// What S3 takes in one request.
pub const LIMIT: u64 = 5 * 1024 * 1024 * 1024;
/// S3 allows seven days. A day less leaves room for clocks that are wrong.
pub const LONGEST: u64 = 6 * 24 * 3600;

pub enum Content {
    File(PathBuf, u64),
    Bytes(Vec<u8>),
}

pub fn is_s3(provider: &Value) -> bool {
    text(provider, "providerType") == "s3"
}

pub fn is_public(provider: &Value) -> bool {
    text(provider, "accessLevel") == "public"
}

fn detail<'a>(provider: &'a Value, name: &str) -> &'a str {
    text(&provider["credentials"], name)
}

fn region(provider: &Value) -> &str {
    Some(detail(provider, "region")).filter(|region| !region.is_empty()).unwrap_or("us-east-1")
}

pub fn key(provider: &Value, name: &str) -> String {
    let folder = text(provider, "defaultPath").trim_matches('/');
    if folder.is_empty() { name.into() } else { format!("{folder}/{name}") }
}

/// The address of a file in the storage itself.
fn place(provider: &Value, key: &str) -> Result<Url, Fault> {
    let base = if !is_s3(provider) {
        let server = Some(detail(provider, "storageEndpoint")).filter(|server| !server.is_empty()).unwrap_or("storage.bunnycdn.com");
        format!("https://{server}/{}", encode(detail(provider, "storageZone"), false))
    } else {
        let bucket = encode(detail(provider, "bucket"), false);
        let endpoint = detail(provider, "endpoint");
        if !endpoint.is_empty() {
            format!("{}/{bucket}", Server::read(endpoint, "S3 Endpoint")?.base)
        } else if bucket.contains('.') {
            // The certificate of Amazon does not cover names with more dots.
            format!("https://s3.{}.amazonaws.com/{bucket}", region(provider))
        } else {
            format!("https://{bucket}.s3.{}.amazonaws.com", region(provider))
        }
    };
    Url::parse(&format!("{base}/{}", encode(key, true))).map_err(|_| Fault::titled("Wrong Address", "The endpoint of this provider is not a web address."))
}

fn host(url: &Url) -> String {
    let name = url.host_str().unwrap_or_default();
    url.port().map_or_else(|| name.to_owned(), |port| format!("{name}:{port}"))
}

/// Where files go, in words.
pub fn describe(provider: &Value) -> String {
    let server = place(provider, "x").map(|url| host(&url)).unwrap_or_default();
    let folder = text(provider, "defaultPath").trim_matches('/');
    let (kind, name) = if is_s3(provider) { ("bucket", detail(provider, "bucket")) } else { ("storage zone", detail(provider, "storageZone")) };
    let folder = if folder.is_empty() { String::new() } else { format!(", folder “{folder}”") };
    format!("{kind} “{name}”{folder} at {server}")
}

/// The link to share, and how many seconds it works when it ends by itself.
pub fn link(provider: &Value, key: &str, seconds: u64) -> Result<(String, Option<u64>), Fault> {
    let path = encode(key, true);
    if !is_s3(provider) {
        let zone = Some(detail(provider, "pullZoneDomain")).filter(|zone| is_public(provider) && !zone.is_empty()).unwrap_or(detail(provider, "storageZone"));
        return Ok((format!("https://{zone}.b-cdn.net/{path}"), None));
    }
    let url = place(provider, key)?;
    if is_public(provider) {
        let domain = detail(provider, "domain").trim_end_matches('/');
        return Ok((if domain.is_empty() { url.into() } else { format!("{domain}/{path}") }, None));
    }
    let seconds = seconds.clamp(1, LONGEST);
    let query = signer(provider).link(&host(&url), url.path(), &[("response-content-disposition", "inline")], seconds, chrono::Utc::now());
    Ok((format!("{url}?{query}"), Some(seconds)))
}

fn signer(provider: &Value) -> Key<'_> {
    Key { id: detail(provider, "accessKeyId"), secret: detail(provider, "secretAccessKey"), region: region(provider) }
}

fn signed(provider: &Value, method: &str, url: &Url, headers: Vec<(String, String)>, body: &str) -> Vec<(String, String)> {
    signer(provider).sign(Call { method, host: &host(url), path: url.path(), query: vec![], headers, body }, chrono::Utc::now())
}

/// Whether each key is taken. Nothing for a key means that the storage does not tell.
pub async fn taken(provider: &Value, keys: Vec<String>) -> Result<Vec<Option<bool>>, Fault> {
    if is_s3(provider) {
        let mut jobs = vec![];
        for key in keys {
            let url = place(provider, &key)?;
            jobs.push((url.clone(), signed(provider, "HEAD", &url, vec![], EMPTY)));
        }
        let answers = kit::fan_out(jobs, 6, |(url, headers)| async move {
            let status = kit::read(|| {
                let request = web::Request::new(Method::HEAD, url.as_str());
                let request = if url.scheme() == "http" { request.allow_http() } else { request };
                headers.iter().fold(request, |request, (name, value)| request.header(name, value))
            })
            .await?
            .status;
            Ok::<_, String>(match status {
                200..=299 => Some(true),
                404 => Some(false),
                // Without the right to list a bucket, S3 also says this about files that do not exist.
                _ => None,
            })
        })
        .await;
        return answers.into_iter().map(|answer| answer.map_err(Fault::from)).collect();
    }
    let folder = key(provider, "");
    let url = place(provider, &if folder.is_empty() || folder.ends_with('/') { folder } else { format!("{folder}/") })?;
    let access = detail(provider, "apiKey");
    let reply = kit::read(|| web::Request::get(url.as_str()).header("AccessKey", access).limit(32 * 1024 * 1024)).await?;
    let names: Vec<String> = match reply.status {
        404 => vec![],
        200 => match reply.json() {
            Ok(Value::Array(files)) => files.iter().map(|file| text(file, "ObjectName").to_owned()).collect(),
            _ => return Ok(vec![None; keys.len()]),
        },
        401 | 403 => return Err(refused(provider, reply.status, "")),
        _ => return Ok(vec![None; keys.len()]),
    };
    Ok(keys.iter().map(|key| Some(names.iter().any(|name| key.rsplit('/').next() == Some(name)))).collect())
}

/// Why a storage did not take a file, from the code in its answer.
fn refused(provider: &Value, status: u16, answer: &str) -> Fault {
    let code = answer.split_once("<Code>").and_then(|(_, rest)| rest.split_once("</Code>")).map_or("", |(code, _)| code);
    let why = match (code, status) {
        ("AccessControlListNotSupported", _) => "This bucket does not take files that are public one by one. Choose the access level “Private”, or allow access lists for the bucket.",
        ("SignatureDoesNotMatch" | "InvalidAccessKeyId" | "InvalidArgument", 400..=403) => "The storage did not accept the access key. Check the keys of the provider.",
        ("NoSuchBucket", _) => "There is no bucket with this name.",
        ("AuthorizationHeaderMalformed" | "PermanentRedirect" | "TemporaryRedirect" | "IllegalLocationConstraintException", _) | ("", 301 | 302 | 307 | 308) => "The bucket is in another region. Check the region and the endpoint of the provider.",
        ("RequestTimeTooSkewed", _) => "The clock of this computer is wrong, so the storage does not trust the request.",
        ("EntityTooLarge", _) | (_, 413) => "The file is too large for the storage.",
        ("XAmzContentSHA256Mismatch" | "BadDigest", _) => "The file changed while it was sent.",
        (_, 401 | 403) if !is_s3(provider) => "BunnyCDN did not accept the API key. Use the password of the storage zone, and check its region.",
        (_, 401 | 403) => "The storage refused the file. Check whether the access key may write to this bucket.",
        (_, 500..=599) => "The storage has problems at the moment. Try again later.",
        _ => "",
    };
    if why.is_empty() {
        let code = if code.is_empty() { String::new() } else { format!(", {}", ui::clean_line(code, 60)) };
        return Fault::titled("Not Uploaded", format!("The storage refused the file (HTTP {status}{code})."));
    }
    Fault::titled("Not Uploaded", why)
}

async fn digest(content: &Content) -> Result<String, Fault> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    match content {
        Content::Bytes(bytes) => hash.update(bytes),
        Content::File(path, size) => {
            let mut file = tokio::fs::File::open(path).await.map_err(|_| unreadable())?.take(*size);
            let mut chunk = vec![0; 256 * 1024];
            while let count @ 1.. = file.read(&mut chunk).await.map_err(|_| unreadable())? {
                hash.update(&chunk[..count]);
            }
        }
    }
    Ok(hex(hash.finish().as_ref()))
}

fn unreadable() -> Fault {
    Fault::titled("Not Uploaded", "The file could not be read.")
}

/// The body as a stream, with a count of what the connection has taken.
async fn body(content: Content, sent: Arc<AtomicU64>) -> Result<reqwest::Body, Fault> {
    let (path, size) = match content {
        Content::Bytes(bytes) => {
            sent.store(bytes.len() as u64, Ordering::Relaxed);
            return Ok(bytes.into());
        }
        Content::File(path, size) => (path, size),
    };
    let file = tokio::fs::File::open(path).await.map_err(|_| unreadable())?;
    // Exactly the announced number of bytes, even if the file grows.
    Ok(reqwest::Body::wrap_stream(stream::try_unfold(file.take(size), move |mut reader| {
        let sent = sent.clone();
        async move {
            let mut chunk = vec![0; 128 * 1024];
            let count = reader.read(&mut chunk).await?;
            chunk.truncate(count);
            sent.fetch_add(count as u64, Ordering::Relaxed);
            Ok::<_, std::io::Error>((count > 0).then_some((chunk, reader)))
        }
    })))
}

/// Uploads a file, and never waits longer than `until`.
pub async fn upload(provider: &Value, key: &str, content: Content, until: Instant) -> Result<(), Fault> {
    let url = place(provider, key)?;
    let size = match &content {
        Content::Bytes(bytes) => bytes.len() as u64,
        Content::File(_, size) => *size,
    };
    if size > LIMIT {
        return Err(Fault::titled("Not Uploaded", "The file is larger than 5 GB, the most a storage takes at once."));
    }
    let mut headers = vec![("content-type".to_owned(), mime(key).to_owned())];
    if is_s3(provider) {
        headers.push(("content-disposition".into(), "inline".into()));
        if is_public(provider) {
            headers.push(("x-amz-acl".into(), "public-read".into()));
        }
        let hash = digest(&content).await?;
        headers = signed(provider, "PUT", &url, headers, &hash);
    } else {
        headers.push(("AccessKey".into(), detail(provider, "apiKey").into()));
    }
    let sent = Arc::new(AtomicU64::new(0));
    let http = url.scheme() == "http";
    let mut request = client(http)?.put(route(url)?).header("Content-Length", size).body(body(content, sent.clone()).await?);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let lost = |why: &str| Fault::titled("Upload Interrupted", format!("{why} The file may still have arrived; look into the storage before you try again."));
    let answer = async {
        let mut response = request.send().await.map_err(|error| {
            if error.is_connect() {
                Fault::titled("Not Uploaded", "The storage could not be reached. Check your connection and the endpoint.")
            } else {
                lost("The connection was lost.")
            }
        })?;
        let status = response.status().as_u16();
        let mut answer = vec![];
        while let Ok(Some(chunk)) = response.chunk().await {
            answer.extend_from_slice(&chunk);
            if answer.len() > 64 * 1024 {
                break;
            }
        }
        if (200..300).contains(&status) { Ok(()) } else { Err(refused(provider, status, &String::from_utf8_lossy(&answer))) }
    };
    let stalled = async {
        let mut last = u64::MAX;
        loop {
            let now = sent.load(Ordering::Relaxed);
            if now == last {
                return;
            }
            last = now;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    };
    tokio::select! {
        answer = answer => answer,
        () = stalled => Err(lost("The storage has not taken any data for a minute.")),
        () = tokio::time::sleep_until(until.into()) => Err(lost("There was not enough time for the whole file.")),
    }
}

fn client(http: bool) -> Result<reqwest::Client, Fault> {
    let test = cfg!(feature = "fixture-network");
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(10)).https_only(!http && !test).user_agent("Tezbar-Extension/0.1");
    // A proxy of the system is for the internet, not for a server next door.
    let builder = if http || test { builder.no_proxy() } else { builder };
    builder.build().map_err(|_| Fault::titled("Not Uploaded", "The upload could not be started."))
}

/// Test builds send everything to the server of the test, like the shared kit.
#[cfg(feature = "fixture-network")]
fn route(real: Url) -> Result<Url, Fault> {
    let Some(mut routed) = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").ok().and_then(|origin| Url::parse(&origin).ok()).filter(|url| url.host_str() == Some("127.0.0.1")) else {
        return Err("Uploads of test builds need the test server".into());
    };
    routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
    routed.set_query(real.query());
    Ok(routed)
}

#[cfg(not(feature = "fixture-network"))]
#[expect(clippy::unnecessary_wraps, reason = "the test build can fail here")]
fn route(real: Url) -> Result<Url, Fault> {
    Ok(real)
}

/// The kind of a file by the end of its name, for browsers that open the link.
fn mime(name: &str) -> &'static str {
    let end = name.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map(|(_, end)| end.to_ascii_lowercase()).unwrap_or_default();
    match end.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/x-flac",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn s3(access: &str, more: Value) -> Value {
        let mut credentials = json!({"accessKeyId": "AKIDEXAMPLE", "secretAccessKey": "s3cret", "bucket": "pics", "region": "eu-west-1"});
        for (name, value) in more.as_object().unwrap() {
            credentials[name] = value.clone();
        }
        json!({"providerType": "s3", "accessLevel": access, "defaultPath": "/up loads/", "credentials": credentials})
    }

    #[test]
    fn files_go_where_the_provider_says() {
        let at = |provider: &Value| place(provider, &key(provider, "ü.png")).unwrap().to_string();
        assert_eq!(at(&s3("public", json!({}))), "https://pics.s3.eu-west-1.amazonaws.com/up%20loads/%C3%BC.png");
        assert_eq!(at(&s3("public", json!({"bucket": "my.pics", "region": ""}))), "https://s3.us-east-1.amazonaws.com/my.pics/up%20loads/%C3%BC.png");
        assert_eq!(at(&s3("public", json!({"endpoint": "https://id.r2.example.com/"}))), "https://id.r2.example.com/pics/up%20loads/%C3%BC.png");
        assert_eq!(at(&s3("public", json!({"endpoint": "http://192.168.0.5:9000"}))), "http://192.168.0.5:9000/pics/up%20loads/%C3%BC.png");
        assert!(place(&s3("public", json!({"endpoint": "http://example.com"})), "x").is_err());
        assert_eq!(describe(&s3("public", json!({"endpoint": "http://nas:9000"}))), "bucket “pics”, folder “up loads” at nas:9000");
    }

    #[test]
    fn links_fit_the_access_level() {
        let of = |provider: &Value| link(provider, "a b.png", 3600).unwrap();
        assert_eq!(of(&s3("public", json!({"domain": "https://cdn.example.com/"}))), ("https://cdn.example.com/a%20b.png".into(), None));
        assert_eq!(of(&s3("public", json!({}))), ("https://pics.s3.eu-west-1.amazonaws.com/a%20b.png".into(), None));
        let (signed, seconds) = of(&s3("private", json!({"domain": "https://cdn.example.com"})));
        assert!(signed.starts_with("https://pics.s3.eu-west-1.amazonaws.com/a%20b.png?X-Amz-Algorithm=") && signed.contains("&X-Amz-Expires=3600&") && signed.contains("&response-content-disposition=inline&X-Amz-Signature="), "{signed}");
        assert!(!signed.contains("s3cret") && seconds == Some(3600));
        assert_eq!(link(&s3("private", json!({})), "a", u64::MAX).unwrap().1, Some(LONGEST));
        let bunny = |access: &str| json!({"providerType": "bunnycdn", "accessLevel": access, "credentials": {"storageZone": "zone", "pullZoneDomain": "pull", "apiKey": "k"}});
        assert_eq!((of(&bunny("public")).0, of(&bunny("private")).0), ("https://pull.b-cdn.net/a%20b.png".into(), "https://zone.b-cdn.net/a%20b.png".into()));
        assert_eq!(place(&bunny("public"), "a/b").unwrap().as_str(), "https://storage.bunnycdn.com/zone/a/b");
    }

    #[test]
    fn refusals_are_explained() {
        let of = |status, code: &str| refused(&s3("public", json!({})), status, &format!("<Error><Code>{code}</Code></Error>")).message;
        assert!(of(400, "AccessControlListNotSupported").contains("Private") && of(403, "SignatureDoesNotMatch").contains("access key") && of(301, "PermanentRedirect").contains("region"));
        assert_eq!(of(409, "Odd\u{1b}\nCode"), "The storage refused the file (HTTP 409, Odd Code).");
        assert!(refused(&json!({"providerType": "bunnycdn"}), 401, "").message.contains("BunnyCDN"));
        assert_eq!((mime("a/B.PNG"), mime("a.b/c"), mime("x")), ("image/png", "application/octet-stream", "application/octet-stream"));
    }
}
