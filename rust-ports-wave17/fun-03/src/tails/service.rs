//! The documented `/v1` interface of a Tails server: look up a link, prepare files, fetch them.
use crate::{files, kit::{self, text, Fault}};
use reqwest::{redirect, Client, Method, StatusCode};
use serde_json::{json, Value};
use std::{io::Write, path::{Path, PathBuf}, sync::OnceLock, time::Duration};
use tezbar_port_kit::web::{Body, Reply, Request};
use tokio::time::Instant;
use url::Url;

pub const HOME: &str = "https://tails.surf";
/// How long the server may hold a question about files that are not ready yet.
const WAIT: u64 = 20;
/// The most files one request may name.
const BATCH: usize = 20;

pub struct Service {
    pub home: String,
    key: String,
    /// The user's own server without encryption.
    plain: bool,
}

/// What a download brought.
#[derive(Default)]
pub struct Saved {
    pub paths: Vec<PathBuf>,
    pub failed: usize,
    /// Why the first missing file is missing.
    pub why: String,
}

impl Service {
    pub fn new(key: &str, instance: &str) -> Result<Self, Fault> {
        let instance = if instance.trim().is_empty() { HOME } else { instance.trim().trim_end_matches('/') };
        let address = Url::parse(instance).ok().filter(|url| matches!(url.scheme(), "https" | "http") && url.has_host() && url.query().is_none());
        let Some(address) = address else {
            return Err(Fault::setup("Check the Server Address", "The address of the Tails server in the extension settings is not a web address."));
        };
        if key.trim().is_empty() {
            let message = "Tails answers only with a key of your own. Create one in the Tails dashboard and enter it in the extension settings.";
            return Err(Fault::setup("API Key Needed", message).page("Open Tails Dashboard", instance));
        }
        Ok(Self { home: instance.to_owned(), key: key.trim().to_owned(), plain: address.scheme() == "http" })
    }

    fn request(&self, method: Method, path: &str) -> Request {
        // Redirects are not followed, so the key stays with this server.
        let request = Request::new(method, format!("{}{path}", self.home)).bearer(&self.key).timeout(WAIT + 25);
        if self.plain { request.allow_http() } else { request }
    }

    fn answer(&self, reply: Reply) -> Result<Value, Fault> {
        let value = reply.json().unwrap_or_default();
        if !reply.ok() {
            return Err(self.refusal(reply.status, &value["error"]));
        }
        if value.is_object() { Ok(value) } else { Err(Fault::setup("Unexpected Answer", "This does not look like a Tails server. Check its address in the extension settings.")) }
    }

    fn refusal(&self, status: u16, error: &Value) -> Fault {
        let said = kit::clip(&kit::line(text(error, "message")), 300);
        let or = |usual: &str| if said.is_empty() { usual.to_owned() } else { said.clone() };
        match (text(error, "code"), status) {
            ("unauthorized", _) | ("", 401) => Fault::setup("Authentication Failed", "Tails did not accept the API key. Check it in the extension settings."),
            ("insufficient_credits" | "credit_cap_exceeded", _) | ("", 402) => {
                Fault::titled("Out of Credits", or("Your credits are used up.")).page("Open Tails Dashboard", &self.home)
            }
            ("rate_limited", _) | ("", 429) => match error["retry_after_seconds"].as_u64() {
                Some(seconds) => Fault::titled("Too Many Requests", format!("Try again in {}.", kit::count(seconds as usize, "second"))),
                None => Fault::titled("Too Many Requests", "Try again in a moment."),
            },
            ("file_expired", _) | (_, 410) => Fault::titled("Lookup Expired", "Refresh the list and try again."),
            ("unsupported_url" | "not_found" | "content_restricted" | "selection_unavailable", _) => {
                Fault::titled("Nothing to Download", or("Tails cannot read this link, or there is nothing to download there."))
            }
            ("", 404) => Fault::setup("Unexpected Answer", "This does not look like a Tails server. Check its address in the extension settings."),
            _ => Fault::titled("Tails Reported a Problem", or(&format!("The server answered with HTTP {status}. Try again later."))),
        }
    }

    /// Looks up a link. It can cost a credit, so it is never repeated without the user.
    pub async fn look_up(&self, url: &str) -> Result<Value, Fault> {
        let request = self.request(Method::POST, "/v1/extract").body(Body::Json(json!({"url": url}))).timeout(60);
        Ok(media(&self.answer(request.send().await.map_err(lost)?)?))
    }

    /// The credits that can still be spent.
    pub async fn credits(&self) -> Result<u64, Fault> {
        let account = self.answer(self.request(Method::GET, "/v1/account").send().await.map_err(lost)?)?;
        account["credits"]["available"].as_u64().ok_or_else(|| Fault::titled("Unexpected Answer", "Tails did not send a balance."))
    }

    /// Has the server prepare files and waits for them. Returns what it made.
    async fn prepare(&self, mut wish: Value, until: Instant) -> Result<Vec<Value>, Fault> {
        kit::set(&mut wish, "wait_seconds", WAIT);
        let once = kit::unique();
        let order = || self.request(Method::POST, "/v1/downloads").header("Idempotency-Key", once.as_str()).body(Body::Json(wish.clone()));
        // With the same key a second try after a lost connection does not order twice.
        let reply = match order().send().await {
            Ok(reply) => reply,
            Err(_) => order().send().await.map_err(lost)?,
        };
        let mut job = self.answer(reply)?;
        let mut missed = 0;
        loop {
            match text(&job, "status") {
                "succeeded" => return Ok(kit::array(&job["outputs"]).to_vec()),
                "failed" => return Err(self.refusal(200, &job["error"])),
                "canceled" => return Err(Fault::titled("Download Stopped", "The download was cancelled on the server.")),
                _ => {}
            }
            let id = text(&job, "id").to_owned();
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err(Fault::titled("Unexpected Answer", "Tails did not say where the download is."));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            if Instant::now() >= until {
                return Err(Fault::titled("Download Not Finished", "The server needed more than the five minutes a command may take. Try a smaller version."));
            }
            let asked = self.request(Method::GET, &format!("/v1/downloads/{id}?wait_seconds={WAIT}")).send().await;
            match asked {
                Ok(reply) if reply.status < 500 => {
                    missed = 0;
                    job = self.answer(reply)?;
                }
                _ if missed < 3 => missed += 1,
                Ok(reply) => return Err(self.refusal(reply.status, &reply.json().unwrap_or_default()["error"])),
                Err(error) => return Err(lost(error)),
            }
        }
    }

    /// The files for a choice the user made; `{}` stands for everything.
    pub async fn outputs(&self, media: &Value, choice: &Value, until: Instant) -> Result<Vec<Value>, Fault> {
        let mut all = vec![];
        for wish in wishes(media, choice) {
            all.extend(self.prepare(wish, until).await?);
        }
        all.retain(|output| output["available"] != false && !text(output, "download_url").is_empty());
        if all.is_empty() { Err(Fault::titled("Nothing to Download", "Tails has no file for this choice.")) } else { Ok(all) }
    }

    /// Fetches files one after the other. A file that fails does not stop the others.
    pub async fn save(&self, outputs: &[Value], folder: &Path, until: Instant) -> Saved {
        let mut saved = Saved::default();
        for output in outputs {
            let done = tokio::time::timeout_at(until, self.fetch(output, folder)).await;
            match done.unwrap_or_else(|_| Err("The download needed more than the five minutes a command may take.".into())) {
                Ok(path) => saved.paths.push(path),
                Err(why) => {
                    saved.failed += 1;
                    if saved.why.is_empty() {
                        saved.why = why;
                    }
                }
            }
        }
        saved
    }

    /// The address is signed and lives for an hour; the key is not sent along.
    async fn fetch(&self, output: &Value, folder: &Path) -> Result<PathBuf, String> {
        let size = output["size_bytes"].as_u64().ok_or("Tails did not say how large the file is.")?;
        let url = Url::parse(text(output, "download_url")).ok().filter(|url| url.scheme() == "https" || (self.plain && url.scheme() == "http"));
        let url = route(url.ok_or("Tails sent an address that is not secure.")?);
        let mut response = client(self.plain)?.get(url).send().await.map_err(|_| "Could not reach the server with the file.")?;
        if response.status() != StatusCode::OK {
            return Err(format!("The server with the file answered with HTTP {}.", response.status().as_u16()));
        }
        let place = folder.to_owned();
        let mut file = kit::blocking(move || files::started(&place)).await?;
        let mut got = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped during the download.")? {
            got += chunk.len() as u64;
            if got > size {
                return Err("The file is larger than Tails announced.".into());
            }
            file.write_all(&chunk).map_err(|error| format!("Could not save the file: {error}"))?;
        }
        if got != size {
            return Err("The file arrived incomplete.".into());
        }
        let (name, place) = (files::safe_name(&kit::line(text(output, "filename"))), folder.to_owned());
        kit::blocking(move || {
            let (stem, ending) = files::split(&name);
            files::settle(file, &place, |n| if n == 0 { name.clone() } else { format!("{stem}_{n}{ending}") })
        })
        .await
    }
}

fn lost(error: String) -> Fault {
    Fault::titled("No Connection to Tails", error)
}

fn client(plain: bool) -> Result<&'static Client, String> {
    static CLIENTS: [OnceLock<Option<Client>>; 2] = [const { OnceLock::new() }; 2];
    let made = CLIENTS[usize::from(plain)].get_or_init(|| {
        Client::builder()
            .redirect(redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            // Silence for this long means that the connection is gone.
            .read_timeout(Duration::from_secs(30))
            .https_only(!plain && !cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref().ok_or_else(|| "Could not start the HTTP client.".into())
}

/// Test builds talk to the server of the test only.
fn route(real: Url) -> Url {
    #[cfg(feature = "fixture-network")]
    if let Some(mut routed) = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").ok().and_then(|origin| Url::parse(&origin).ok()) {
        routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
        routed.set_query(real.query());
        return routed;
    }
    real
}

/// What the rest of the extension needs from an answer about a post or a music track.
fn media(answer: &Value) -> Value {
    let track = answer["kind"] == "track";
    let first = |choices: &[&Value]| choices.iter().filter_map(|v| v.as_str()).map(kit::line).find(|v| !v.is_empty()).unwrap_or_default();
    let content = &answer["content"];
    let author = &answer["author"];
    let handle = Value::from(author["username"].as_str().map(|name| format!("@{}", name.trim_start_matches('@'))));
    let item = |from: &Value, kind: &str| {
        let variants = kit::array(&from["variants"]).iter().filter(|v| v["availability"] != "unavailable" && v["variant_id"].is_string());
        let picture = [kit::picture(&from["thumbnail"]["url"]), kit::picture(&answer["thumbnail"]["url"])].into_iter().find(|p| !p.is_empty());
        json!({
            "id": from["id"], "type": kind, "duration": from["duration_seconds"], "width": from["width"], "height": from["height"],
            "silent": from["has_audio"] == false, "picture": picture,
            "variants": variants.take(60).map(|v| json!({
                "id": v["variant_id"], "quality": v["quality"], "container": v["container"], "bytes": v["estimated_bytes"], "fps": v["fps"],
                "preview": v["expected_content"] == "preview",
            })).collect::<Vec<_>>(),
        })
    };
    let items: Vec<Value> = if track {
        vec![item(answer, "audio")]
    } else {
        kit::array(&answer["media"]).iter().take(100).filter(|m| m["id"].is_string()).map(|m| item(m, text(m, "type"))).collect()
    };
    json!({
        "extract": answer["extract_id"],
        "track": track,
        "platform": first(&[&answer["platform"]]),
        "url": first(&[&answer["url"]]),
        "title": kit::clip(&first(&[&answer["title"], &content["headline"], &content["text"]]), 160),
        "author": first(&[&answer["artist"], &author["name"], &handle]),
        "album": first(&[&answer["album"]]),
        "posted": answer["posted_at"],
        "cost": answer["credits_charged"],
        "items": items,
    })
}

/// The requests for a choice: one version, one item in its best version, or everything.
fn wishes(media: &Value, choice: &Value) -> Vec<Value> {
    let extract = &media["extract"];
    if choice["variant"].is_string() {
        return vec![json!({"extract_id": extract, "variant_id": choice["variant"]})];
    }
    if media["track"] == true {
        return vec![json!({"extract_id": extract})];
    }
    if choice["item"].is_string() {
        return vec![json!({"extract_id": extract, "item_id": choice["item"], "quality": "best"})];
    }
    let mut ids: Vec<&Value> = vec![];
    for item in kit::array(&media["items"]) {
        if !ids.contains(&&item["id"]) {
            ids.push(&item["id"]);
        }
    }
    ids.chunks(BATCH).map(|some| json!({"extract_id": extract, "item_ids": some, "quality": "best"})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_needs_an_address_and_a_key() {
        let service = Service::new(" key ", "").unwrap();
        assert_eq!((service.home.as_str(), service.key.as_str(), service.plain), (HOME, "key", false));
        let own = Service::new("k", "http://tails.example:8080/").unwrap();
        assert_eq!((own.home.as_str(), own.plain), ("http://tails.example:8080", true));
        for bad in ["tails", "file:///srv/x", "https://a.example/?x=1"] {
            assert!(Service::new("k", bad).err().unwrap().setup, "{bad}");
        }
        assert_eq!(Service::new("", "").err().unwrap().page.unwrap().1, HOME);
    }

    #[test]
    fn answers_become_one_form() {
        let post = media(&json!({"kind": "post", "extract_id": "ext_1", "author": {"name": null, "username": "анна"}, "content": {"headline": null, "text": "Привет\n🎬"},
            "media": [{"id": "a", "type": "video", "variants": [{"variant_id": "var_1", "quality": "720p"}, 7]}, {"type": "image"}, null]}));
        assert_eq!((text(&post, "author"), text(&post, "title")), ("@анна", "Привет 🎬"));
        assert_eq!((kit::array(&post["items"]).len(), &post["items"][0]["variants"][0]["id"]), (1, &json!("var_1")));
        assert_eq!(kit::array(&post["items"][0]["variants"]).len(), 1);
        let track = media(&json!({"kind": "track", "title": "Song", "artist": "Band", "variants": [
            {"variant_id": "var_1", "availability": "unavailable"}, {"variant_id": "var_2", "availability": "ready", "expected_content": "preview"}]}));
        assert_eq!((text(&track, "author"), &track["items"][0]["variants"][0]["preview"]), ("Band", &json!(true)));
        for odd in [json!(null), json!([]), json!({"media": {"a": 1}, "author": "x", "content": 5})] {
            assert_eq!(media(&odd)["items"], json!([]));
        }
    }

    #[test]
    fn a_choice_names_exactly_what_is_wanted() {
        let items: Vec<Value> = (0..45).map(|n| json!({"id": format!("i{}", n % 41)})).collect();
        let post = json!({"extract": "ext_1", "track": false, "items": items});
        let all = wishes(&post, &json!({}));
        assert_eq!(all.iter().map(|w| kit::array(&w["item_ids"]).len()).collect::<Vec<_>>(), [20, 20, 1]);
        assert_eq!(wishes(&post, &json!({"variant": "var_1"})), [json!({"extract_id": "ext_1", "variant_id": "var_1"})]);
        assert_eq!(wishes(&post, &json!({"item": "i1"})), [json!({"extract_id": "ext_1", "item_id": "i1", "quality": "best"})]);
        assert_eq!(wishes(&json!({"extract": "ext_1", "track": true, "items": [{}]}), &json!({})), [json!({"extract_id": "ext_1"})]);
    }

    #[test]
    fn refusals_say_what_to_do() {
        let service = Service::new("secret-key", "").unwrap();
        let title = |status, code: &str| service.refusal(status, &json!({"code": code, "message": "Why"})).title;
        assert_eq!(title(401, ""), "Authentication Failed");
        assert_eq!(title(402, "insufficient_credits"), "Out of Credits");
        assert_eq!(title(410, "file_expired"), "Lookup Expired");
        assert_eq!(title(422, "unsupported_url"), "Nothing to Download");
        assert_eq!(title(500, "internal_error"), "Tails Reported a Problem");
        assert_eq!(service.refusal(429, &json!({"code": "rate_limited", "retry_after_seconds": 1})).message, "Try again in 1 second.");
        assert!(service.refusal(404, &Value::Null).setup);
    }
}
