//! Uploads one file to S3 or a service that speaks the same language.
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

pub struct Server {
    /// Empty for Amazon itself.
    pub endpoint: String,
    pub region: String,
    pub key_id: String,
    pub secret: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Percent-encodes everything but unreserved characters; slashes separate the parts of a key.
pub fn encode(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The value of the Authorization header, version 4. `headers` are sorted, with small letters.
fn sign(server: &Server, method: &str, path: &str, headers: &[(&str, &str)], body_hash: &str, now: DateTime<Utc>) -> String {
    let (day, moment) = (now.format("%Y%m%d").to_string(), now.format("%Y%m%dT%H%M%SZ").to_string());
    let names = headers.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(";");
    let lines: String = headers.iter().map(|(name, value)| format!("{name}:{}\n", value.trim())).collect();
    let request = format!("{method}\n{path}\n\n{lines}\n{names}\n{body_hash}");
    let scope = format!("{day}/{}/s3/aws4_request", server.region);
    let text = format!("AWS4-HMAC-SHA256\n{moment}\n{scope}\n{}", hex(&Sha256::digest(request.as_bytes())));
    let key = [day.as_str(), &server.region, "s3", "aws4_request"].iter().fold(format!("AWS4{}", server.secret).into_bytes(), |key, part| hmac(&key, part));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={names},Signature={}", server.key_id, hex(&hmac(&key, &text)))
}

/// The address of an object: the bucket is part of the host name where that is possible.
fn object(server: &Server, bucket: &str, key: &str) -> Result<Url, String> {
    let endpoint = if server.endpoint.is_empty() { format!("https://s3.{}.amazonaws.com", server.region) } else { server.endpoint.clone() };
    let mut url = Url::parse(&endpoint).map_err(|_| "The S3 endpoint is not a web address")?;
    let named = matches!(url.host(), Some(Host::Domain(host)) if host != "localhost");
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    if bucket.is_empty() || bucket.contains('/') {
        return Err("The upload step needs the name of a bucket".into());
    }
    let base = url.path().trim_end_matches('/').to_owned();
    if named && bucket.bytes().all(plain) {
        let host = format!("{bucket}.{}", url.host_str().unwrap_or_default());
        url.set_host(Some(&host)).map_err(|_| "The S3 endpoint does not work with this bucket")?;
        url.set_path(&format!("{base}/{}", encode(key)));
    } else {
        url.set_path(&format!("{base}/{}/{}", encode(bucket), encode(key)));
    }
    Ok(url)
}

/// What an error page of S3 says.
fn problem(status: u16, text: &str) -> String {
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(Code|Message)>([^<]*)</").expect("a valid pattern"));
    let said: Vec<String> = PART.captures_iter(text).take(2).map(|part| ui::clean_line(&part[2], 200)).filter(|part| !part.is_empty()).collect();
    if said.is_empty() { format!("The upload was refused (HTTP {status})") } else { format!("The upload was refused: {}", said.join(", ")) }
}

pub async fn put(server: &Server, bucket: &str, key: &str, mime: &str, body: Vec<u8>) -> Result<(), String> {
    let usable = |text: &str| !text.is_empty() && text.len() <= 512 && text.bytes().all(|b| (0x21..=0x7e).contains(&b));
    if !usable(&server.key_id) || !usable(&server.secret) || !usable(&server.region) {
        return Err("Set region, access_key_id and secret_access_key of the s3 service in the workflow file".into());
    }
    let url = object(server, bucket, key)?;
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_owned(),
    };
    let (now, hash) = (Utc::now(), hex(&Sha256::digest(&body)));
    let moment = now.format("%Y%m%dT%H%M%SZ").to_string();
    let headers = [("host", host.as_str()), ("x-amz-content-sha256", hash.as_str()), ("x-amz-date", moment.as_str())];
    let authorization = sign(server, "PUT", url.path(), &headers, &hash, now);
    let mut request = web::Request::new(reqwest::Method::PUT, url.as_str())
        .header("x-amz-content-sha256", hash)
        .header("x-amz-date", moment)
        .header("Authorization", authorization)
        .body(web::Body::Bytes(body, mime.to_owned()))
        .timeout(600);
    // Only for a server of one's own whose address says so.
    if url.scheme() == "http" {
        request = request.allow_http();
    }
    let reply = request.send().await?;
    if reply.ok() { Ok(()) } else { Err(problem(reply.status, &reply.text())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(endpoint: &str) -> Server {
        Server {
            endpoint: endpoint.into(),
            region: "us-east-1".into(),
            key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        }
    }

    /// The PUT example of Amazon's description of the signature.
    #[test]
    fn the_signature_is_the_documented_one() {
        let hash = hex(&Sha256::digest(b"Welcome to Amazon S3."));
        let headers = [
            ("date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("host", "examplebucket.s3.amazonaws.com"),
            ("x-amz-content-sha256", hash.as_str()),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
        ];
        let now = DateTime::from_timestamp(1_369_353_600, 0).unwrap();
        let signed = sign(&server(""), "PUT", "/test%24file.text", &headers, &hash, now);
        assert!(signed.ends_with("Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"), "{signed}");
    }

    #[test]
    fn buckets_go_into_the_host_where_they_can() {
        let at = |endpoint: &str, bucket: &str| object(&server(endpoint), bucket, "a b/ж.png").map(String::from);
        assert_eq!(at("", "pics").unwrap(), "https://pics.s3.us-east-1.amazonaws.com/a%20b/%D0%B6.png");
        assert_eq!(at("https://id.r2.cloudflarestorage.com/", "pics").unwrap(), "https://pics.id.r2.cloudflarestorage.com/a%20b/%D0%B6.png");
        assert_eq!(at("http://127.0.0.1:9000", "pics").unwrap(), "http://127.0.0.1:9000/pics/a%20b/%D0%B6.png");
        assert_eq!(at("", "my.pics").unwrap(), "https://s3.us-east-1.amazonaws.com/my.pics/a%20b/%D0%B6.png");
        assert!(at("", "").is_err() && at("", "a/b").is_err() && at("nope", "pics").is_err());
    }

    #[test]
    fn refusals_are_explained() {
        assert_eq!(problem(403, "<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>"), "The upload was refused: AccessDenied, Access Denied");
        assert_eq!(problem(500, "x"), "The upload was refused (HTTP 500)");
    }
}
