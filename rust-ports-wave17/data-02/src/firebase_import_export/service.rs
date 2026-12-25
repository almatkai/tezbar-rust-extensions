//! Firestore over REST, signed in with the service account file of the project.
use super::{values, Documents};
use crate::kit::{self, array, text, Fault};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use ring::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{self, Body, Request}};

const TOKENS: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/datastore";
const API: &str = "https://firestore.googleapis.com/v1";
const PAGE: usize = 200;
const LIMIT: usize = 64 * 1024 * 1024;

pub struct Service {
    pub project: String,
    token: String,
}

fn setup(message: &str) -> Fault {
    Fault::titled("Check the Firebase Authentication File", message)
}

/// The private key of the account from its text form.
fn key(pem: &str) -> Option<RsaKeyPair> {
    let body = pem.split_once("PRIVATE KEY-----")?.1.split_once("-----END")?.0;
    let packed: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    RsaKeyPair::from_pkcs8(&STANDARD.decode(packed).ok()?).ok()
}

/// A signed statement of who asks, which Google exchanges for an access token.
fn assertion(account: &str, pair: &RsaKeyPair, now: i64) -> Result<String, String> {
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = json!({"iss": account, "scope": SCOPE, "aud": TOKENS, "iat": now, "exp": now.saturating_add(3600)});
    let said = format!("{}.{}", part(json!({"alg": "RS256", "typ": "JWT"})), part(claims));
    let mut signature = vec![0; pair.public_key().modulus_len()];
    pair.sign(&RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), said.as_bytes(), &mut signature).map_err(|_| "The sign-in could not be signed")?;
    Ok(format!("{said}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// Twenty letters and digits, like the IDs Firestore makes.
pub fn new_id() -> Result<String, String> {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789Aa";
    let mut raw = [0u8; 20];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random numbers")?;
    Ok(raw.iter().map(|byte| char::from(LETTERS[usize::from(byte % 64)])).collect())
}

/// Google explains a failure in `error.message`, in a list for some requests.
fn judge(reply: web::Reply) -> Result<Value, Fault> {
    if reply.ok() {
        return kit::judge(reply, "Firestore");
    }
    let answer = reply.json().unwrap_or(Value::Null);
    let error = if answer.is_array() { &answer[0]["error"] } else { &answer["error"] };
    let said = ui::clean_line(text(error, "message"), 300);
    match (reply.status, said.is_empty()) {
        (400..=428, false) => Err(Fault::titled("Firestore Refused", format!("Firestore said: {said}"))),
        _ => Err(kit::judge(reply, "Firestore").err().unwrap_or_else(|| "Firestore sent an unknown answer.".into())),
    }
}

fn encoded(path: &str) -> String {
    path.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/")
}

impl Service {
    /// The key stays in this function. Only the token, which ends after an hour, is kept.
    pub async fn sign_in(preferences: &Value) -> Result<Self, Fault> {
        let path = text(preferences, "firebaseAuth").trim();
        if path.is_empty() {
            return Err(setup("Create a private key under Project settings, Service accounts in the Firebase console, and choose the downloaded file in the extension settings."));
        }
        let about = tokio::fs::metadata(path).await.map_err(|_| setup("The file chosen in the extension settings no longer exists."))?;
        if !about.is_file() || about.len() > 64 * 1024 {
            return Err(setup("This is not a service account file."));
        }
        let raw = tokio::fs::read(path).await.map_err(|_| setup("The file cannot be read."))?;
        let account: Value = serde_json::from_slice(&raw).map_err(|_| setup("This is not a service account file."))?;
        let (project, mail) = (text(&account, "project_id"), text(&account, "client_email"));
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':');
        if project.is_empty() || !project.chars().all(plain) || mail.is_empty() {
            return Err(setup("This is not a service account file. Create a new private key in the Firebase console."));
        }
        let pair = key(text(&account, "private_key")).ok_or_else(|| setup("The private key in the file is damaged. Create a new one in the Firebase console."))?;
        let signed = assertion(mail, &pair, chrono::Utc::now().timestamp())?;
        let form = vec![("grant_type".to_owned(), "urn:ietf:params:oauth:grant-type:jwt-bearer".to_owned()), ("assertion".to_owned(), signed)];
        let reply = kit::read(|| Request::new(reqwest::Method::POST, TOKENS).body(Body::Form(form.clone()))).await?;
        if matches!(reply.status, 400 | 401 | 403) {
            return Err(setup("Google did not accept the key in the file. It may have been deleted, or the clock of this computer is wrong."));
        }
        let answer = kit::judge(reply, "The Google sign-in")?;
        let token = text(&answer, "access_token");
        if token.is_empty() {
            return Err(Fault::titled("Unreadable Answer", "The Google sign-in sent no access token. Try again later."));
        }
        Ok(Self { project: project.to_owned(), token: token.to_owned() })
    }

    /// The full name of a document or, for an empty path, of everything.
    pub fn name(&self, path: &str) -> String {
        let root = format!("projects/{}/databases/(default)/documents", self.project);
        if path.is_empty() { root } else { format!("{root}/{path}") }
    }

    fn url(&self, path: &str, rest: &str) -> String {
        let root = format!("{API}/{}", self.name(""));
        if path.is_empty() { format!("{root}{rest}") } else { format!("{root}/{}{rest}", encoded(path)) }
    }

    /// A request that changes nothing, although some of them are sent as a POST.
    async fn ask(&self, url: &str, body: Option<&Value>) -> Result<Value, Fault> {
        let request = || match body {
            Some(body) => Request::post(url, body.clone()),
            None => Request::get(url),
        };
        judge(kit::read(|| request().bearer(&self.token).limit(LIMIT).timeout(60)).await?)
    }

    /// The collections of a document, or those at the top.
    pub async fn collections(&self, document: &str) -> Result<Vec<String>, Fault> {
        let (mut found, mut next) = (vec![], String::new());
        for _ in 0..200 {
            let answer = self.ask(&self.url(document, ":listCollectionIds"), Some(&json!({"pageSize": 300, "pageToken": next}))).await?;
            found.extend(kit::strings(&answer["collectionIds"]));
            next = text(&answer, "nextPageToken").to_owned();
            if next.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    /// The first `limit` documents of a collection, ready for a backup.
    pub async fn documents(&self, collection: &str, limit: usize) -> Result<Documents, Fault> {
        let (mut found, mut next) = (Documents::new(), String::new());
        while found.len() < limit {
            let size = PAGE.min(limit - found.len()).to_string();
            let mut query = vec![("pageSize", size.as_str())];
            if !next.is_empty() {
                query.push(("pageToken", &next));
            }
            let answer = self.ask(&kit::address(&self.url(collection, ""), &query), None).await?;
            for document in array(&answer["documents"]) {
                if let Some((_, id)) = text(document, "name").rsplit_once('/') {
                    found.insert(id.to_owned(), Value::Object(values::decode_fields(&document["fields"])));
                }
            }
            next = text(&answer, "nextPageToken").to_owned();
            if next.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    /// How many of these documents are there already.
    pub async fn existing(&self, paths: impl Iterator<Item = &String>) -> Result<usize, Fault> {
        let names: Vec<String> = paths.map(|path| self.name(path)).collect();
        let mut count = 0;
        for part in names.chunks(PAGE) {
            // Only the names come back, not what the documents hold.
            let body = json!({"documents": part, "mask": {"fieldPaths": ["__name__"]}});
            let answer = self.ask(&self.url("", ":batchGet"), Some(&body)).await?;
            let Some(answers) = answer.as_array().filter(|answers| answers.iter().filter(|one| one["found"].is_object() || one["missing"].is_string()).count() == part.len()) else {
                return Err(Fault::titled("Unreadable Answer", "Firestore did not say which documents exist, so nothing was imported. Try again later."));
            };
            count += answers.iter().filter(|one| one["found"].is_object()).count();
        }
        Ok(count)
    }

    /// Writes documents, all of them or none. A document that exists is replaced.
    pub async fn commit(&self, mut writes: Vec<Value>) -> Result<(), Fault> {
        let root = format!("{}/", self.name(""));
        for write in &mut writes {
            refer(write, &root);
        }
        let request = Request::post(self.url("", ":commit"), json!({"writes": writes})).bearer(&self.token).timeout(60);
        judge(kit::write(request).await?).map(|_| ())
    }
}

/// Gives references the project they are imported into.
fn refer(value: &mut Value, root: &str) {
    match value {
        Value::Object(map) => {
            for (name, inner) in map {
                match inner.as_str().filter(|_| name == "referenceValue").and_then(|path| path.strip_prefix(values::PROJECT)) {
                    Some(path) => *inner = json!(format!("{root}{path}")),
                    None => refer(inner, root),
                }
            }
        }
        Value::Array(many) => many.iter_mut().for_each(|inner| refer(inner, root)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_addresses() {
        let service = Service { project: "demo".into(), token: String::new() };
        assert_eq!(service.name("a/б"), "projects/demo/databases/(default)/documents/a/б");
        assert_eq!(service.url("a/б в", ":x"), "https://firestore.googleapis.com/v1/projects/demo/databases/(default)/documents/a/%D0%B1%20%D0%B2:x");
        let id = new_id().unwrap();
        assert!(id.len() == 20 && id.bytes().all(|b| b.is_ascii_alphanumeric()));
    }

    #[test]
    fn references_get_the_new_project() {
        let mut write = json!({"fields": {"to": {"referenceValue": format!("{}a/b", values::PROJECT)}, "text": {"stringValue": format!("{}a", values::PROJECT)}, "referenceValue": {"stringValue": "x"}}});
        refer(&mut write, "root/");
        assert_eq!(write["fields"]["to"]["referenceValue"], "root/a/b");
        assert_eq!((write["fields"]["text"]["stringValue"].as_str().map(str::len), &write["fields"]["referenceValue"]["stringValue"]), (Some(values::PROJECT.len() + 1), &json!("x")));
    }

    #[test]
    fn damaged_keys_are_refused() {
        for bad in ["", "-----BEGIN PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----", "ключ"] {
            assert!(key(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn google_explains_failures() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(403, r#"[{"error":{"message":"Missing permissions"}}]"#)).unwrap_err().message, "Firestore said: Missing permissions");
        assert_eq!(judge(reply(503, r#"{"error":{"message":"x"}}"#)).unwrap_err().title, "Service Trouble");
    }
}
