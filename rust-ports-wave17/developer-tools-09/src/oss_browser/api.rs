//! Requests to Alibaba Cloud OSS, signed with version 4 of its signature:
//! <https://www.alibabacloud.com/help/en/oss/developer-reference/recommend-to-use-signature-version-4>
use crate::{kit::Fault, wire};
use chrono::{DateTime, Utc};
use reqwest::{Body, Client, Method, RequestBuilder, Response};
use ring::{digest, hmac};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::OnceLock, time::Duration};
use tezbar_port_kit::ui;
use url::Url;

const ANSWER: usize = 4 * 1024 * 1024;
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";
/// Seconds a link to a private file works.
pub const LINK: u32 = 1800;

/// A bucket with its region, such as "oss-cn-hangzhou".
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub bucket: String,
    pub region: String,
}

/// A refusal of the service, with its code.
#[derive(Debug)]
pub struct Refused {
    pub code: String,
    pub fault: Fault,
}

impl From<Fault> for Refused {
    fn from(fault: Fault) -> Self {
        Self { code: String::new(), fault }
    }
}

impl From<String> for Refused {
    fn from(message: String) -> Self {
        Fault::from(message).into()
    }
}

impl From<Refused> for Fault {
    fn from(refused: Refused) -> Self {
        refused.fault
    }
}

pub struct Oss {
    pub id: String,
    pub secret: String,
    /// The bucket and region of the settings.
    pub own: Place,
    pub endpoint: Option<Url>,
    /// The endpoint is a domain that stands for the bucket of the settings.
    pub custom: bool,
}

/// Percent-encoding as OSS wants it for a signature: only letters, digits and `-._~` stay.
pub fn encode(raw: &str, slashes: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || (slashes && byte == b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(raw: &str) -> String {
    url::form_urlencoded::parse(format!("k={}", raw.replace('&', "%26")).as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default()
}

fn query_text(pairs: &[(&str, String)]) -> String {
    let mut pairs: Vec<(String, String)> = pairs.iter().map(|(name, value)| (encode(name, false), encode(value, false))).collect();
    pairs.sort();
    let pairs: Vec<String> = pairs.into_iter().map(|(name, value)| if value.is_empty() { name } else { format!("{name}={value}") }).collect();
    pairs.join("&")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `resource` is encoded already. All of `headers` are signed; their names are in lower case.
fn canonical(method: &str, resource: &str, query: &str, headers: &BTreeMap<String, String>, additional: &str) -> String {
    let headers: String = headers.iter().map(|(name, value)| format!("{name}:{}\n", value.trim())).collect();
    format!("{method}\n{resource}\n{query}\n{headers}\n{additional}\n{UNSIGNED}")
}

/// `region` is without "oss-", `stamp` like 20250411T064124Z.
fn sign(secret: &str, region: &str, stamp: &str, canonical: &str) -> String {
    let mac = |key: &[u8], text: &str| hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes());
    let day = &stamp[..8];
    let scope = format!("{day}/{region}/oss/aliyun_v4_request");
    let hash = hex(digest::digest(&digest::SHA256, canonical.as_bytes()).as_ref());
    let mut key = mac(format!("aliyun_v4{secret}").as_bytes(), day);
    for part in [region, "oss", "aliyun_v4_request"] {
        key = mac(key.as_ref(), part);
    }
    hex(mac(key.as_ref(), &format!("OSS4-HMAC-SHA256\n{stamp}\n{scope}\n{hash}")).as_ref())
}

/// Whether a name can be part of a web address. Programs on the way shorten "a/../b" to "b", which
/// is another object, so such names are only shown.
pub fn reachable(key: &str) -> Result<(), Fault> {
    if key.split('/').any(|part| part == "." || part == "..") || key.starts_with(['/', '\\']) {
        return Err(Fault::titled("This Name Cannot Be Used", "The object name has a part “.” or “..”, or starts with a slash. A web address with it would lead to another object, so Tezbar leaves it alone."));
    }
    Ok(())
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let make = || Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(60)).user_agent("Tezbar-Extension/0.1").build().ok();
    CLIENT.get_or_init(make).as_ref().ok_or_else(|| "Could not start the HTTP client.".into())
}

fn lost(error: reqwest::Error) -> String {
    if error.is_timeout() { "OSS took too long to answer." } else { "Could not reach OSS. Check your connection and the endpoint in the settings." }.into()
}

/// The code and the message in an answer that says no.
fn refusal(status: u16, body: &[u8]) -> Refused {
    let body = String::from_utf8_lossy(body);
    let field = |name: &str| {
        let document = roxmltree::Document::parse(&body).ok()?;
        let found = document.root_element().children().find(|node| node.has_tag_name(name))?.text().map(|text| ui::clean_line(text, 300));
        found
    };
    let (code, said) = (field("Code").unwrap_or_default(), field("Message").unwrap_or_default());
    let reason = if said.is_empty() { String::new() } else { format!(" It says: {said}") };
    let fault = match code.as_str() {
        "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidAccessKeySecret" => Fault::setup("Access Key Not Accepted", format!("OSS does not accept the access key. Check AccessKeyId and AccessKeySecret in the settings.{reason}"), None),
        "NoSuchBucket" | "InvalidBucketName" => Fault::setup("No Such Bucket", format!("OSS does not know this bucket. Check its name and region in the settings.{reason}"), None),
        "AccessDenied" => Fault::setup("Access Denied", format!("The access key may not do this, or the bucket is in another region.{reason}"), None),
        "RequestTimeTooSkewed" => Fault::titled("The Clock Is Wrong", "The clock of this computer differs too much from the real time. Set it, then try again."),
        "NoSuchKey" => Fault::titled("Not Found", "This object does not exist any more. Refresh the list."),
        "FileAlreadyExists" => Fault::titled("Already There", "An object with this name exists already and was left as it is."),
        _ if status >= 500 => Fault::titled("Service Trouble", format!("OSS has problems at the moment (HTTP {status}). Try again later.")),
        "" => Fault::setup("Request Refused", format!("OSS answered with HTTP {status}. Check the region and the endpoint in the settings."), None),
        code => Fault::titled("Request Refused", format!("OSS refused this ({}).{reason}", ui::clean_line(code, 60))),
    };
    Refused { code, fault }
}

/// Fields of the elements called `name`, at any depth.
fn rows<const N: usize>(document: &roxmltree::Document, name: &str, fields: [&str; N]) -> Vec<[String; N]> {
    let field = |node: roxmltree::Node, field: &str| node.children().find(|child| child.has_tag_name(field)).and_then(|child| child.text()).unwrap_or_default().to_owned();
    document.descendants().filter(|node| node.has_tag_name(name)).map(|node| fields.map(|one| field(node, one))).collect()
}

fn parsed<T>(body: &[u8], work: impl FnOnce(&roxmltree::Document) -> T) -> Result<T, Refused> {
    let unreadable = || Refused::from(Fault::titled("Unreadable Answer", "OSS sent something that cannot be read. Check the endpoint in the settings."));
    let text = std::str::from_utf8(body).map_err(|_| unreadable())?;
    roxmltree::Document::parse(text).map(|document| work(&document)).map_err(|_| unreadable())
}

/// A page of a folder: `files`, `folders` and the `marker` of the next page.
fn listing(document: &roxmltree::Document) -> Value {
    let [encoding, cut, marker] = rows(document, "ListBucketResult", ["EncodingType", "IsTruncated", "NextMarker"]).pop().unwrap_or_default();
    let plain = |raw: &str| if encoding == "url" { decode(raw) } else { raw.to_owned() };
    let files = rows(document, "Contents", ["Key", "Size", "LastModified"]).into_iter().map(|[key, size, time]| json!({"key": plain(&key), "size": size.parse::<u64>().unwrap_or(0), "time": time}));
    let folders = rows(document, "CommonPrefixes", ["Prefix"]).into_iter().map(|[prefix]| plain(&prefix));
    json!({"files": files.collect::<Vec<_>>(), "folders": folders.collect::<Vec<_>>(), "marker": (cut == "true" && !marker.is_empty()).then(|| plain(&marker))})
}

impl Oss {
    pub fn ready(&self) -> Result<(), Fault> {
        let good = |text: &str, most: usize| !text.is_empty() && text.len() <= most && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if self.id.is_empty() || self.secret.is_empty() || !good(&self.own.bucket, 63) || !good(&self.own.region, 60) {
            return Err(Fault::setup("OSS Is Not Set Up", "Enter the region, the access key and the bucket in the extension settings. A bucket name has only lower-case letters, digits and hyphens.", None));
        }
        Ok(())
    }

    /// Scheme and host for a bucket, or for the account.
    fn origin(&self, place: Option<&Place>) -> String {
        let site = |url: &Url, before: &str| {
            let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
            format!("{}://{before}{}{port}", url.scheme(), url.host_str().unwrap_or_default())
        };
        match (place, &self.endpoint) {
            (Some(place), Some(url)) if self.custom && *place == self.own => site(url, ""),
            (Some(place), Some(url)) if !self.custom && place.region == self.own.region => site(url, &format!("{}.", place.bucket)),
            (None, Some(url)) if !self.custom => site(url, ""),
            (Some(place), _) => format!("https://{}.{}.aliyuncs.com", place.bucket, place.region),
            (None, _) => format!("https://{}.aliyuncs.com", self.own.region),
        }
    }

    fn region(&self, place: Option<&Place>) -> String {
        let region = &place.unwrap_or(&self.own).region;
        region.strip_prefix("oss-").unwrap_or(region).to_owned()
    }

    fn resource(place: Option<&Place>, key: &str) -> String {
        place.map_or("/".into(), |place| format!("/{}/{}", place.bucket, encode(key, true)))
    }

    /// The address without a signature, for files everybody may read.
    pub fn public(&self, place: &Place, key: &str) -> Result<String, Fault> {
        reachable(key)?;
        Ok(format!("{}/{}", self.origin(Some(place)), encode(key, true)))
    }

    /// An address that lets anybody read the file for half an hour.
    pub fn signed(&self, place: &Place, key: &str, now: DateTime<Utc>) -> Result<String, Fault> {
        let (stamp, region) = (now.format("%Y%m%dT%H%M%SZ").to_string(), self.region(Some(place)));
        let query = query_text(&[
            ("x-oss-signature-version", "OSS4-HMAC-SHA256".into()), ("x-oss-credential", format!("{}/{}/{region}/oss/aliyun_v4_request", self.id, &stamp[..8])),
            ("x-oss-date", stamp.clone()), ("x-oss-expires", LINK.to_string()),
        ]);
        let signature = sign(&self.secret, &region, &stamp, &canonical("GET", &Self::resource(Some(place), key), &query, &BTreeMap::new(), ""));
        Ok(format!("{}?{query}&x-oss-signature={signature}", self.public(place, key)?))
    }

    fn request(&self, method: Method, place: Option<&Place>, key: &str, query: &[(&str, String)], headers: &[(&str, String)]) -> Result<RequestBuilder, Refused> {
        self.ready()?;
        reachable(key)?;
        let (stamp, region, query) = (Utc::now().format("%Y%m%dT%H%M%SZ").to_string(), self.region(place), query_text(query));
        let mut all: BTreeMap<String, String> = headers.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect();
        all.insert("x-oss-content-sha256".into(), UNSIGNED.into());
        all.insert("x-oss-date".into(), stamp.clone());
        let signature = sign(&self.secret, &region, &stamp, &canonical(method.as_str(), &Self::resource(place, key), &query, &all, ""));
        let mark = if query.is_empty() { "" } else { "?" };
        let path = if place.is_some() { encode(key, true) } else { String::new() };
        let url = Url::parse(&format!("{}/{path}{mark}{query}", self.origin(place))).map_err(|_| Fault::setup("Endpoint Not Valid", "The endpoint in the settings is not a web address.", None))?;
        if url.path() != format!("/{path}") {
            return Err(Fault::titled("This Name Cannot Be Used", "The object name cannot be written as a web address.").into());
        }
        let mut request = client()?.request(method, wire::route(url));
        for (name, value) in all {
            request = request.header(name, value);
        }
        let credential = format!("OSS4-HMAC-SHA256 Credential={}/{}/{region}/oss/aliyun_v4_request,Signature={signature}", self.id, &stamp[..8]);
        Ok(request.header("Authorization", credential))
    }

    async fn judged(response: Response) -> Result<Response, Refused> {
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(response);
        }
        Err(refusal(status, &wire::body(response, 64 * 1024).await.unwrap_or_default().0))
    }

    /// A small answer. Reads are repeated when the service is busy, changes never.
    async fn ask(&self, method: Method, place: Option<&Place>, key: &str, query: &[(&str, String)], headers: &[(&str, String)]) -> Result<Vec<u8>, Refused> {
        let read = method == Method::GET;
        for wait in [Some(300), Some(1000), None] {
            let sent = self.request(method.clone(), place, key, query, headers)?.timeout(Duration::from_secs(if read { 15 } else { 60 })).send().await;
            let response = sent.map_err(|error| if read { lost(error) } else { crate::kit::unsure(lost(error)) })?;
            if let Some(wait) = wait.filter(|_| read && matches!(response.status().as_u16(), 502..=504)) {
                tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 10 } else { wait })).await;
                continue;
            }
            let (body, cut) = wire::body(Self::judged(response).await?, ANSWER).await?;
            return if cut { Err("The answer of OSS is too large.".to_owned().into()) } else { Ok(body) };
        }
        Err("OSS did not answer.".to_owned().into())
    }

    pub async fn buckets(&self) -> Result<Vec<Place>, Refused> {
        let body = self.ask(Method::GET, None, "", &[("max-keys", "1000".into())], &[]).await?;
        parsed(&body, |document| rows(document, "Bucket", ["Name", "Location"]).into_iter().filter(|[name, region]| !name.is_empty() && !region.is_empty()).map(|[bucket, region]| Place { bucket, region }).collect())
    }

    /// Everything below `prefix`, or only its next level with `level`.
    pub async fn list(&self, place: &Place, prefix: &str, marker: &str, size: u16, level: bool) -> Result<Value, Refused> {
        let mut query = vec![("encoding-type", "url".to_owned()), ("max-keys", size.to_string()), ("prefix", prefix.to_owned())];
        if level {
            query.push(("delimiter", "/".into()));
        }
        if !marker.is_empty() {
            query.push(("marker", marker.to_owned()));
        }
        parsed(&self.ask(Method::GET, Some(place), "", &query, &[]).await?, listing)
    }

    pub async fn exists(&self, place: &Place, key: &str) -> Result<bool, Refused> {
        // The name itself comes first among those that start with it.
        let found = self.list(place, key, "", 1, false).await?;
        Ok(found["files"][0]["key"] == *key)
    }

    /// The access rule of a file, or of the bucket for an empty key.
    pub async fn acl(&self, place: &Place, key: &str) -> Result<String, Refused> {
        let body = self.ask(Method::GET, Some(place), key, &[("acl", String::new())], &[]).await?;
        parsed(&body, |document| rows(document, "AccessControlList", ["Grant"]).pop().map(|[grant]| ui::clean_line(&grant, 60)).unwrap_or_default())
    }

    pub async fn delete(&self, place: &Place, key: &str) -> Result<(), Refused> {
        self.ask(Method::DELETE, Some(place), key, &[], &[]).await.map(drop)
    }

    /// Copies within a bucket. Without `replace`, OSS refuses when `to` exists.
    pub async fn copy(&self, place: &Place, from: &str, to: &str, replace: bool) -> Result<(), Refused> {
        reachable(from)?;
        let headers = [("x-oss-copy-source", format!("/{}/{}", place.bucket, encode(from, true))), ("x-oss-forbid-overwrite", (!replace).to_string())];
        let body = self.ask(Method::PUT, Some(place), to, &[], &headers).await?;
        // A long copy can fail after the good status was sent.
        let done = parsed(&body, |document| document.root_element().has_tag_name("CopyObjectResult"))?;
        if done { Ok(()) } else { Err(refusal(200, &body)) }
    }

    /// Stores a body of known length. It is sent once.
    pub async fn put(&self, place: &Place, key: &str, kind: &str, body: Body, length: u64, replace: bool) -> Result<(), Refused> {
        let headers = [("content-type", kind.to_owned()), ("x-oss-forbid-overwrite", (!replace).to_string())];
        let request = self.request(Method::PUT, Some(place), key, &[], &headers)?.header("Content-Length", length).body(body);
        Self::judged(request.send().await.map_err(|error| crate::kit::unsure(lost(error)))?).await.map(drop)
    }

    /// The bytes of a file, to be read piece by piece. `most` asks for the beginning only.
    pub async fn get(&self, place: &Place, key: &str, most: Option<usize>) -> Result<Response, Refused> {
        let mut request = self.request(Method::GET, Some(place), key, &[], &[])?;
        if let Some(most) = most {
            request = request.header("Range", format!("bytes=0-{}", most.saturating_sub(1))).timeout(Duration::from_secs(30));
        }
        Self::judged(request.send().await.map_err(lost)?).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test case of Alibaba's own SDK: alibabacloud-oss-python-sdk-v2, `test_auth_header` and
    /// `test_auth_header_with_additional_headers`.
    #[test]
    fn signatures_match_the_official_sdk() {
        let of = |stamp: &str, more: &[(&str, &str)], additional: &str| {
            let query = query_text(&[("param1", "value1".into()), ("+param1", "value3".into()), ("|param1", "value4".into()), ("+param2", String::new()), ("|param2", String::new()), ("param2", String::new())]);
            let own = [("x-oss-head1", "value"), ("content-type", "text/plain"), ("x-oss-content-sha256", UNSIGNED), ("x-oss-date", stamp)];
            let headers = own.iter().chain(more).map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
            let place = Place { bucket: "bucket".into(), region: String::new() };
            sign("sk", "cn-hangzhou", stamp, &canonical("PUT", &Oss::resource(Some(&place), "1234+-/123/1.txt"), &query, &headers, additional))
        };
        assert_eq!(of("20231216T162057Z", &[], ""), "e21d18daa82167720f9b1047ae7e7f1ce7cb77a31e8203a7d5f4624fa0284afe");
        assert_eq!(of("20231216T172512Z", &[("abc", "value"), ("zabc", "value")], "abc;zabc"), "4a4183c187c07c8947db7620deb0a6b38d9fbdd34187b6dbaccb316fa251212f");
    }

    /// The worked example of the documentation. Its signature cannot be repeated, because the page
    /// does not tell the secret, but the hash of the request can.
    #[test]
    fn requests_are_written_as_in_the_documentation() {
        let headers = [
            ("content-disposition", "attachment"), ("content-length", "3"), ("content-md5", "ICy5YqxZB1uWSwcVLSNLcA=="), ("content-type", "text/plain"),
            ("x-oss-content-sha256", "UNSIGNED-PAYLOAD"), ("x-oss-date", "20250411T064124Z"),
        ];
        let headers = headers.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
        let text = canonical("PUT", "/examplebucket/exampleobject", "", &headers, "content-disposition;content-length");
        assert_eq!(hex(digest::digest(&digest::SHA256, text.as_bytes()).as_ref()), "c46d96390bdbc2d739ac9363293ae9d710b14e48081fcb22cd8ad54b63136eca");
    }

    fn oss(endpoint: Option<&str>, custom: bool) -> Oss {
        let own = Place { bucket: "box".into(), region: "oss-cn-hangzhou".into() };
        Oss { id: "id".into(), secret: "top-secret".into(), own, endpoint: endpoint.and_then(|url| Url::parse(url).ok()), custom }
    }

    #[test]
    fn hosts_follow_bucket_region_and_endpoint() {
        let (own, far) = (oss(None, false).own, Place { bucket: "far".into(), region: "oss-eu-central-1".into() });
        let of = |endpoint, custom| {
            let oss = oss(endpoint, custom);
            [oss.origin(None), oss.origin(Some(&own)), oss.origin(Some(&far))]
        };
        let far = "https://far.oss-eu-central-1.aliyuncs.com";
        assert_eq!(of(None, false), ["https://oss-cn-hangzhou.aliyuncs.com", "https://box.oss-cn-hangzhou.aliyuncs.com", far]);
        assert_eq!(of(Some("http://oss.example:8080/x"), false), ["http://oss.example:8080", "http://box.oss.example:8080", far]);
        assert_eq!(of(Some("https://cdn.example"), true), ["https://oss-cn-hangzhou.aliyuncs.com", "https://cdn.example", far]);
    }

    #[test]
    fn links_hold_a_signature_and_no_secret() {
        let (oss, at) = (oss(None, false), DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").unwrap().to_utc());
        let link = oss.signed(&oss.own, "Фото/a b+c.png", at).unwrap();
        assert!(link.starts_with("https://box.oss-cn-hangzhou.aliyuncs.com/%D0%A4%D0%BE%D1%82%D0%BE/a%20b%2Bc.png?x-oss-credential=id%2F20260102%2Fcn-hangzhou%2Foss%2Faliyun_v4_request&x-oss-date=20260102T030405Z&x-oss-expires=1800&x-oss-signature-version=OSS4-HMAC-SHA256&x-oss-signature="), "{link}");
        assert!(!link.contains("top-secret") && Url::parse(&link).is_ok());
        for bad in ["a/../b", "..", "./a", "/a", "a/."] {
            assert!(oss.public(&oss.own, bad).is_err() && oss.request(Method::GET, Some(&oss.own), bad, &[], &[]).is_err(), "{bad}");
        }
        assert!(oss.request(Method::GET, Some(&oss.own), "..a/b../\u{7}\n%2e%2e/?#&😀", &[], &[]).is_ok());
    }

    #[test]
    fn listings_are_read() {
        let xml = "<?xml version=\"1.0\"?><ListBucketResult><EncodingType>url</EncodingType><IsTruncated>true</IsTruncated><NextMarker>%D0%B1</NextMarker><Contents><Key>a%20b%2Bc%26d.txt</Key><Size>5</Size><LastModified>2026-01-01T00:00:00.000Z</LastModified></Contents><CommonPrefixes><Prefix>x%2F</Prefix></CommonPrefixes></ListBucketResult>";
        assert_eq!(parsed(xml.as_bytes(), listing).unwrap(), json!({"files": [{"key": "a b+c&d.txt", "size": 5, "time": "2026-01-01T00:00:00.000Z"}], "folders": ["x/"], "marker": "б"}));
        assert_eq!(parsed(b"<a/>", listing).unwrap(), json!({"files": [], "folders": [], "marker": null}));
        assert!(parsed(b"<!DOCTYPE a [<!ENTITY b \"c\">]><a>&b;</a>", listing).is_err() && parsed(b"\xff", listing).is_err());
        let no = refusal(403, "<Error><Code>AccessDenied</Code><Message>нет\u{1b}</Message></Error>".as_bytes());
        assert_eq!((no.code.as_str(), no.fault.settings), ("", true));
        assert_eq!(refusal(403, "<Error><Code>AccessDenied</Code><Message>нет</Message></Error>".as_bytes()).code, "AccessDenied");
        assert_eq!(refusal(503, b"busy").fault.title, "Service Trouble");
        assert_eq!(query_text(&[("prefix", "a/б".into()), ("acl", String::new())]), "acl&prefix=a%2F%D0%B1");
    }
}
