//! Signature Version 4 of Amazon, as S3 and the storages compatible with it want it.
//! Documentation: https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-authenticating-requests.html
use chrono::{DateTime, Utc};
use ring::{digest, hmac};

/// The hash of a request without a body.
pub const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const METHOD: &str = "AWS4-HMAC-SHA256";

pub struct Key<'a> {
    pub id: &'a str,
    pub secret: &'a str,
    pub region: &'a str,
}

/// A request as it is signed. The path is encoded already, the names of the headers are lower case.
pub struct Call<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    /// The SHA-256 of the body.
    pub body: &'a str,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Everything but the characters that mean only themselves is encoded, more than browsers do.
pub fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(byte)),
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn joined(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query.iter().map(|(name, value)| (encode(name, false), encode(value, false))).collect();
    pairs.sort();
    pairs.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("&")
}

impl Key<'_> {
    fn scope(&self, at: DateTime<Utc>) -> String {
        format!("{}/{}/s3/aws4_request", at.format("%Y%m%d"), self.region)
    }

    /// The names of the signed headers and the signature.
    fn signature(&self, call: &Call, at: DateTime<Utc>) -> (String, String) {
        let mut headers: Vec<(&str, &str)> = call.headers.iter().map(|(name, value)| (name.as_str(), value.trim())).collect();
        headers.push(("host", call.host));
        headers.sort_unstable();
        let names = headers.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(";");
        let lines: String = headers.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
        let request = format!("{}\n{}\n{}\n{lines}\n{names}\n{}", call.method, call.path, joined(&call.query), call.body);
        let request = hex(digest::digest(&digest::SHA256, request.as_bytes()).as_ref());
        let text = format!("{METHOD}\n{}\n{}\n{request}", at.format("%Y%m%dT%H%M%SZ"), self.scope(at));
        let mut key = format!("AWS4{}", self.secret).into_bytes();
        let date = at.format("%Y%m%d").to_string();
        for part in [date.as_str(), self.region, "s3", "aws4_request", &text] {
            key = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), part.as_bytes()).as_ref().to_vec();
        }
        (names, hex(&key))
    }

    /// The headers of the call together with those that sign it. The host is added by the client.
    pub fn sign(&self, mut call: Call, at: DateTime<Utc>) -> Vec<(String, String)> {
        call.headers.push(("x-amz-content-sha256".into(), call.body.into()));
        call.headers.push(("x-amz-date".into(), at.format("%Y%m%dT%H%M%SZ").to_string()));
        let (names, signature) = self.signature(&call, at);
        let mut headers = call.headers;
        headers.push(("authorization".into(), format!("{METHOD} Credential={}/{}, SignedHeaders={names}, Signature={signature}", self.id, self.scope(at))));
        headers
    }

    /// The query that lets everybody with the link read a file for some time.
    pub fn link(&self, host: &str, path: &str, extra: &[(&str, &str)], seconds: u64, at: DateTime<Utc>) -> String {
        let mut query: Vec<(String, String)> = extra.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect();
        query.extend([
            ("X-Amz-Algorithm".into(), METHOD.into()),
            ("X-Amz-Credential".into(), format!("{}/{}", self.id, self.scope(at))),
            ("X-Amz-Date".into(), at.format("%Y%m%dT%H%M%SZ").to_string()),
            ("X-Amz-Expires".into(), seconds.to_string()),
            ("X-Amz-SignedHeaders".into(), "host".into()),
        ]);
        let call = Call { method: "GET", host, path, query, headers: vec![], body: "UNSIGNED-PAYLOAD" };
        let (_, signature) = self.signature(&call, at);
        format!("{}&X-Amz-Signature={signature}", joined(&call.query))
    }
}

/// The examples Amazon publishes for S3, with its example key.
#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Key = Key { id: "AKIAIOSFODNN7EXAMPLE", secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", region: "us-east-1" };
    const HOST: &str = "examplebucket.s3.amazonaws.com";

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z").unwrap().to_utc()
    }

    fn signed(method: &str, path: &str, query: &[(&str, &str)], headers: &[(&str, &str)], body: &str) -> String {
        let pairs = |list: &[(&str, &str)]| list.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        KEY.sign(Call { method, host: HOST, path, query: pairs(query), headers: pairs(headers), body }, at()).pop().unwrap().1
    }

    #[test]
    fn requests_are_signed_like_the_examples() {
        let start = "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=";
        assert_eq!(
            signed("GET", "/test.txt", &[], &[("range", "bytes=0-9")], EMPTY),
            format!("{start}host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41")
        );
        let body = hex(digest::digest(&digest::SHA256, b"Welcome to Amazon S3.").as_ref());
        assert_eq!(body, "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072");
        assert_eq!(
            signed("PUT", &format!("/{}", encode("test$file.text", true)), &[], &[("date", "Fri, 24 May 2013 00:00:00 GMT"), ("x-amz-storage-class", "REDUCED_REDUNDANCY")], &body),
            format!("{start}date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class, Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd")
        );
        for (query, signature) in [
            (&[("lifecycle", "")][..], "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"),
            (&[("prefix", "J"), ("max-keys", "2")], "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"),
        ] {
            assert_eq!(signed("GET", "/", query, &[], EMPTY), format!("{start}host;x-amz-content-sha256;x-amz-date, Signature={signature}"));
        }
    }

    #[test]
    fn links_are_signed_like_the_example() {
        assert_eq!(
            KEY.link(HOST, "/test.txt", &[], 86400, at()),
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z\
             &X-Amz-Expires=86400&X-Amz-SignedHeaders=host&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    #[test]
    fn names_are_encoded_completely() {
        assert_eq!(encode("a b/ü!(1)*'~.png", true), "a%20b/%C3%BC%21%281%29%2A%27~.png");
        assert_eq!(encode("a/b", false), "a%2Fb");
    }
}
