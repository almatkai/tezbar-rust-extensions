//! Signed requests to the App Store Connect API.
use crate::kit::{self, array, id, text, Fault};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use reqwest::Method;
use ring::{rand::SystemRandom, signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING}};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const HOST: &str = "https://api.appstoreconnect.apple.com/";
const SERVICE: &str = "App Store Connect";
pub const KEYS_PAGE: &str = "https://appstoreconnect.apple.com/access/integrations/api";
/// Apple refuses tokens that live longer than 20 minutes.
const LIFE: i64 = 15 * 60;

/// The private key inside the text of a `.p8` file.
fn private_key(pem: &str) -> Option<EcdsaKeyPair> {
    let body: String = pem.split("-----BEGIN PRIVATE KEY-----").nth(1)?.split("-----END PRIVATE KEY-----").next()?.split_whitespace().collect();
    let der = STANDARD.decode(body).ok()?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new()).ok()
}

/// A token for one key: `key` is the Key ID, `issuer` is empty for the key of a single person.
fn sign(pem: &str, key: &str, issuer: &str, now: i64) -> Option<String> {
    let pair = private_key(pem)?;
    let mut claims = json!({"iat": now, "exp": now + LIFE, "aud": "appstoreconnect-v1"});
    if issuer.is_empty() {
        claims["sub"] = json!("user");
    } else {
        claims["iss"] = json!(issuer);
    }
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let message = format!("{}.{}", part(json!({"alg": "ES256", "kid": key, "typ": "JWT"})), part(claims));
    let signature = pair.sign(&SystemRandom::new(), message.as_bytes()).ok()?;
    Some(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[derive(Clone)]
pub struct Apple {
    token: String,
}

/// The records of an answer and the ones that came with them.
#[derive(Default)]
pub struct Found {
    pub data: Vec<Value>,
    included: HashMap<(String, String), Value>,
}

impl Found {
    fn add(&mut self, answer: &Value) {
        match &answer["data"] {
            Value::Array(rows) => self.data.extend(rows.iter().cloned()),
            Value::Null => {}
            one => self.data.push(one.clone()),
        }
        for one in array(&answer["included"]) {
            self.included.insert((text(one, "type").to_owned(), id(&one["id"])), one.clone());
        }
    }

    /// The records a relationship of `row` names.
    pub fn of<'a>(&'a self, row: &'a Value, relation: &str) -> Vec<&'a Value> {
        let data = &row["relationships"][relation]["data"];
        let named: Vec<&Value> = if data.is_object() { vec![data] } else { array(data).iter().collect() };
        named.into_iter().filter_map(|one| self.included.get(&(text(one, "type").to_owned(), id(&one["id"])))).collect()
    }
}

pub fn attribute<'a>(row: &'a Value, name: &str) -> &'a str {
    text(&row["attributes"], name)
}

/// `{"data": {"type": …, "id": …}}`
pub fn one(kind: &str, id: &str) -> Value {
    json!({"data": {"type": kind, "id": id}})
}

pub fn many(kind: &str, ids: &[String]) -> Value {
    json!({"data": ids.iter().map(|id| json!({"type": kind, "id": id})).collect::<Vec<_>>()})
}

impl Apple {
    pub fn new(key: &Value) -> Result<Self, Fault> {
        sign(text(key, "pem"), text(key, "key"), text(key, "issuer"), chrono::Utc::now().timestamp())
            .map(|token| Self { token })
            .ok_or_else(|| Fault::titled("Unusable Key", "The private key could not be read. Download it from App Store Connect and choose the .p8 file."))
    }

    fn request(&self, method: Method, url: String) -> Request {
        Request::new(method, url).bearer(&self.token).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(30)
    }

    async fn fetch(&self, url: &str) -> Result<Value, Fault> {
        judge(kit::read(|| self.request(Method::GET, url.to_owned())).await?)
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Found, Fault> {
        let mut found = Found::default();
        found.add(&self.fetch(&url(path, query)).await?);
        Ok(found)
    }

    /// All pages of a list.
    pub async fn all(&self, path: &str, query: &[(&str, &str)]) -> Result<Found, Fault> {
        let mut found = Found::default();
        let mut next = url(path, query);
        for _ in 0..50 {
            let answer = self.fetch(&next).await?;
            found.add(&answer);
            // The token must not go to another host.
            match text(&answer["links"], "next") {
                page if page.starts_with(HOST) && page != next => next = page.to_owned(),
                _ => break,
            }
        }
        Ok(found)
    }

    pub async fn send(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        judge(kit::write(self.request(method, url(path, &[])).body(Body::Json(body))).await?)
    }

    pub async fn delete(&self, path: &str) -> Result<Value, Fault> {
        judge(kit::write(self.request(Method::DELETE, url(path, &[]))).await?)
    }
}

fn url(path: &str, query: &[(&str, &str)]) -> String {
    let base = format!("{HOST}v1{path}");
    if query.is_empty() { base } else { kit::address(&base, query) }
}

fn judge(reply: Reply) -> Result<Value, Fault> {
    let status = reply.status;
    let said = if reply.ok() {
        String::new()
    } else {
        let error = reply.json().map(|body| body["errors"][0].clone()).unwrap_or_default();
        let detail = text(&error, "detail");
        ui::clean_line(if detail.is_empty() { text(&error, "title") } else { detail }, 600)
    };
    kit::judge(reply, SERVICE).map_err(|mut fault| {
        match status {
            401 => {
                fault.title = "Key Not Accepted".into();
                fault.message = "App Store Connect did not accept the API key. It may have been revoked. Choose or add another key. A wrong clock on this computer has the same effect.".into();
                fault.screen = Some(Box::new(("Manage API Keys".into(), kit::listing("keys", json!({})))));
                fault.link = Some(("Open API Keys on the Web".into(), KEYS_PAGE.into()));
            }
            403 => {
                fault.message = format!("The API key may not do this. Its role in App Store Connect decides what it can see and change. {said}").trim().to_owned();
                fault.screen = Some(Box::new(("Manage API Keys".into(), kit::listing("keys", json!({})))));
            }
            429 | 500..=599 => {}
            _ if !said.is_empty() => fault.message = said,
            _ => {}
        }
        fault
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{KeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};

    #[test]
    fn tokens_are_signed_with_the_key() {
        // A key made for this test and forgotten after it.
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(document.as_ref()));
        for (issuer, field, value) in [("iss-1", "iss", "iss-1"), ("", "sub", "user")] {
            let token = sign(&pem, "KEY123", issuer, 1000).unwrap();
            let parts: Vec<&str> = token.split('.').collect();
            let read = |part: &str| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
            assert_eq!(read(parts[0]), json!({"alg": "ES256", "kid": "KEY123", "typ": "JWT"}));
            let claims = read(parts[1]);
            assert_eq!((&claims[field], &claims["exp"], &claims["aud"]), (&json!(value), &json!(1900), &json!("appstoreconnect-v1")));
            assert_eq!(claims.as_object().unwrap().len(), 4);
            let public = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, private_key(&pem).unwrap().public_key().as_ref().to_vec());
            public.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
        }
        for bad in ["", "hello", "-----BEGIN PRIVATE KEY-----\n!!\n-----END PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----\nAAAA"] {
            assert!(sign(bad, "K", "", 1).is_none(), "{bad}");
        }
    }

    #[test]
    fn related_records_are_found() {
        let mut found = Found::default();
        found.add(&json!({"data": [{"id": "1", "relationships": {"app": {"data": {"type": "apps", "id": "7"}}, "all": {"data": [{"type": "apps", "id": "7"}, {"type": "apps", "id": "8"}]}}}],
            "included": [{"type": "apps", "id": "7", "attributes": {"name": "Магазин"}}]}));
        let row = &found.data[0];
        assert_eq!((found.of(row, "app").len(), found.of(row, "all").len(), found.of(row, "none").len()), (1, 1, 0));
        assert_eq!(attribute(found.of(row, "app")[0], "name"), "Магазин");
    }

    #[test]
    fn errors_use_the_words_of_apple() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        let fault = |status, body| judge(reply(status, body)).unwrap_err();
        assert_eq!(fault(409, json!({"errors": [{"title": "T", "detail": "The build is expired."}]})).message, "The build is expired.");
        assert_eq!(fault(422, json!({"errors": [{"title": "Bad Entity"}]})).message, "Bad Entity");
        assert!(fault(401, json!({})).screen.is_some() && fault(500, json!([])).message.contains("HTTP 500"));
    }
}
