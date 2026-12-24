//! One request to a cluster: address, sign-in and, if the user allowed it, unchecked certificates.
use crate::kit::text;
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tezbar_port_kit::web;
use url::Url;

const SECONDS: u64 = 20;
const LIMIT: usize = web::JSON_LIMIT;

/// A saved connection with its passwords; never put one into a screen.
#[derive(Clone)]
pub struct Connection(pub Value);

pub struct Answer {
    pub status: u16,
    pub millis: u64,
    pub text: String,
}

pub fn address(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw.trim()).map_err(|_| "Enter a full address, such as https://search.example.com")?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err("Enter a full address, such as https://search.example.com");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave user names and passwords out of the address");
    }
    Ok(url)
}

fn join(base: &str, path: &str) -> Result<Url, String> {
    let base = address(base)?;
    if path.contains("://") || path.chars().any(char::is_control) {
        return Err("Enter only the path of the request, such as /_cluster/health".into());
    }
    let whole = format!("{}/{}", base.as_str().split(['?', '#']).next().unwrap_or_default().trim_end_matches('/'), path.trim_start_matches('/'));
    Url::parse(&whole).map_err(|_| "This path is not valid".into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn keyed(key: &[u8], message: &str) -> Vec<u8> {
    // HMAC takes a key of any length, so this never takes the empty branch.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else { return vec![] };
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn escape(raw: &str) -> String {
    raw.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect()
}

struct Login<'a> {
    key: &'a str,
    secret: &'a str,
    region: &'a str,
    service: &'a str,
}

/// AWS Signature Version 4. `headers` have lower-case names and include `host`.
fn authorization(login: &Login, method: &str, url: &Url, headers: &BTreeMap<&str, String>, payload: &str, stamp: &str) -> String {
    let path: Vec<String> = url.path().split('/').map(escape).collect();
    let mut query: Vec<String> = url.query_pairs().map(|(k, v)| format!("{}={}", escape(&k), escape(&v))).collect();
    query.sort();
    let names = headers.keys().copied().collect::<Vec<_>>().join(";");
    let lines: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let canonical = format!("{method}\n{}\n{}\n{lines}\n{names}\n{payload}", path.join("/"), query.join("&"));
    let day = stamp.get(..8).unwrap_or(stamp);
    let scope = format!("{day}/{}/{}/aws4_request", login.region, login.service);
    let message = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}", hex(&Sha256::digest(canonical.as_bytes())));
    let mut key = keyed(format!("AWS4{}", login.secret).as_bytes(), day);
    for part in [login.region, login.service, "aws4_request"] {
        key = keyed(&key, part);
    }
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}", login.key, hex(&keyed(&key, &message)))
}

impl Connection {
    /// The fallback from the extension settings.
    pub fn from_settings(preferences: &Value) -> Option<Self> {
        let url = text(preferences, "defaultUrl").trim();
        let name = address(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "From Settings".into());
        (!url.is_empty()).then(|| {
            Self(json!({
                "id": super::FROM_SETTINGS, "name": name, "url": url, "auth": "basic", "isDefault": true,
                "username": text(preferences, "username").trim(), "password": text(preferences, "password"),
                "ignoreCerts": preferences["ignoreCerts"] == true,
            }))
        })
    }

    pub fn get(&self, key: &str) -> &str {
        text(&self.0, key)
    }

    /// Without passwords and keys, for screens.
    pub fn brief(&self) -> Value {
        let mut out = json!({});
        for key in ["id", "name", "url", "auth", "isDefault", "username", "awsRegion", "awsService", "awsAccessKeyId", "ignoreCerts"] {
            out[key] = self.0[key].clone();
        }
        out
    }

    fn headers(&self, method: &Method, url: &Url, body: Option<(&str, &str)>, now: DateTime<Utc>) -> Vec<(&'static str, String)> {
        if self.get("auth") != "sigv4" {
            let user = self.get("username");
            let login = STANDARD.encode(format!("{user}:{}", self.get("password")));
            return if user.is_empty() { vec![] } else { vec![("authorization", format!("Basic {login}"))] };
        }
        let host = url.host_str().unwrap_or_default();
        let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
        let payload = hex(&Sha256::digest(body.map_or("", |b| b.0).as_bytes()));
        let mut headers = BTreeMap::from([
            ("host", url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))),
            ("x-amz-date", stamp.clone()),
            ("x-amz-content-sha256", payload.clone()),
        ]);
        if let Some((_, kind)) = body {
            headers.insert("content-type", kind.to_owned());
        }
        if !self.get("awsSessionToken").is_empty() {
            headers.insert("x-amz-security-token", self.get("awsSessionToken").to_owned());
        }
        let service = if self.get("awsService") == "aoss" { "aoss" } else { "es" };
        let login = Login { key: self.get("awsAccessKeyId"), secret: self.get("awsSecretAccessKey"), region: self.get("awsRegion"), service };
        let signature = authorization(&login, method.as_str(), url, &headers, &payload, &stamp);
        // The client writes these two itself.
        let mut out: Vec<(&'static str, String)> = headers.into_iter().filter(|(k, _)| !matches!(*k, "host" | "content-type")).collect();
        out.push(("authorization", signature));
        out
    }

    /// Sends the request once. `body` comes with its content type.
    pub async fn send(&self, method: &str, path: &str, body: Option<(&str, &str)>) -> Result<Answer, String> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| "Unknown request method")?;
        let url = join(self.get("url"), path)?;
        let headers = self.headers(&method, &url, body, Utc::now());
        if headers.iter().any(|(_, v)| v.chars().any(|c| c.is_control() || !c.is_ascii())) {
            return Err("The sign-in contains characters that cannot be sent".into());
        }
        let start = Instant::now();
        let (status, bytes) = if self.0["ignoreCerts"] == true && url.scheme() == "https" {
            unchecked(method, url, headers, body).await?
        } else {
            let mut request = web::Request::new(method, url.as_str()).timeout(SECONDS).limit(LIMIT).allow_http();
            for (name, value) in headers {
                request = request.header(name, value);
            }
            if let Some((content, kind)) = body {
                request = request.body(web::Body::Bytes(content.as_bytes().to_vec(), kind.into()));
            }
            let reply = request.send().await.map_err(|e| self.explain(e))?;
            (reply.status, reply.body)
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Answer { status, millis: start.elapsed().as_millis() as u64, text })
    }

    fn explain(&self, error: String) -> String {
        if error.starts_with("Could not reach") && self.get("url").trim().to_lowercase().starts_with("https:") {
            return format!("Could not reach {}. Check the address, that the cluster is running and that its certificate is trusted.", self.get("name"));
        }
        error
    }
}

/// For a cluster whose certificate the user chose not to check.
async fn unchecked(method: Method, url: Url, headers: Vec<(&'static str, String)>, body: Option<(&str, &str)>) -> Result<(u16, Vec<u8>), String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .danger_accept_invalid_certs(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(SECONDS))
                .user_agent("Tezbar-Extension/0.1")
                .build()
                .ok()
        })
        .as_ref()
        .ok_or("Could not start the HTTP client")?;
    let mut request = client.request(method, url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some((content, kind)) = body {
        request = request.header("Content-Type", kind).body(content.to_owned());
    }
    let mut response = request.send().await.map_err(|error| {
        if error.is_timeout() { "The cluster took too long to answer" } else { "Could not reach the cluster. Check the address and that it is running." }
    })?;
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err("The service response is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((response.status().as_u16(), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn signature(url: &str) -> String {
        let login = Login { key: "AKIDEXAMPLE", secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", region: "us-east-1", service: "service" };
        let headers = BTreeMap::from([("host", "example.amazonaws.com".to_owned()), ("x-amz-date", "20150830T123600Z".into())]);
        let whole = authorization(&login, "GET", &Url::parse(url).unwrap(), &headers, EMPTY, "20150830T123600Z");
        whole.rsplit('=').next().unwrap().to_owned()
    }

    #[test]
    fn signatures_match_the_published_examples() {
        assert_eq!(hex(&Sha256::digest(b"")), EMPTY);
        assert_eq!(signature("https://example.amazonaws.com/"), "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
        let ordered = signature("https://example.amazonaws.com/?Param1=value1&Param2=value2");
        assert_eq!(ordered, "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500");
        assert_eq!(signature("https://example.amazonaws.com/?Param2=value2&Param1=value1"), ordered);
    }

    #[test]
    fn aws_logins_sign_every_header_they_send() {
        let connection = Connection(json!({"auth": "sigv4", "awsRegion": "eu-west-1", "awsService": "aoss", "awsAccessKeyId": "AKID", "awsSecretAccessKey": "s3", "awsSessionToken": "tok"}));
        let url = Url::parse("https://x.aoss.amazonaws.com:8443/logs-*/_search").unwrap();
        let headers = connection.headers(&Method::POST, &url, Some(("{}", "application/json")), Utc::now());
        let names: Vec<&str> = headers.iter().map(|(k, _)| *k).collect();
        assert_eq!(names, ["x-amz-content-sha256", "x-amz-date", "x-amz-security-token", "authorization"]);
        let signed = &headers[3].1;
        assert!(signed.contains("/eu-west-1/aoss/aws4_request") && signed.contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token"), "{signed}");
    }

    #[test]
    fn addresses_are_joined_with_care() {
        assert_eq!(join("https://a.com/prefix/", "_cat/indices?v&format=json").unwrap().as_str(), "https://a.com/prefix/_cat/indices?v&format=json");
        assert_eq!(join("http://10.0.0.1:9200", "/логи/_search").unwrap().port(), Some(9200));
        assert!(join("https://a.com", "https://b.com/x").is_err());
        for bad in ["", "a.com", "ftp://a.com", "https://u:p@a.com"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_brief_has_no_secrets() {
        let whole = Connection(json!({"id": "1", "name": "n", "password": "p4ss", "awsSecretAccessKey": "k3y", "awsSessionToken": "t0k"}));
        let brief = whole.brief().to_string();
        assert!(!brief.contains("p4ss") && !brief.contains("k3y") && !brief.contains("t0k"));
        assert!(Connection::from_settings(&json!({})).is_none());
        let fallback = Connection::from_settings(&json!({"defaultUrl": " https://a.com ", "username": "u", "password": "p"})).unwrap();
        assert_eq!((fallback.get("name"), fallback.get("url")), ("a.com", "https://a.com"));
    }
}
