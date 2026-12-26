//! Requests to MusicBrainz and the services it points to, and the copies kept on this computer.
use crate::kit::{self, address, array, text, Fault};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

pub const SITE: &str = "https://musicbrainz.org";
const NAME: &str = "MusicBrainz";
/// MusicBrainz asks programs to say what they are.
const AGENT: &str = concat!("Tezbar-MusicBrainz/", env!("CARGO_PKG_VERSION"));
/// It allows one request a second.
const GAP: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 150 } else { 1100 });
const FRESH: i64 = 3_600_000;
const KEPT: usize = 200;

/// Waits for the next free second. Requests queue up here, whoever makes them.
async fn turn() {
    static LAST: Mutex<Option<Instant>> = Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some(rest) = last.and_then(|last| GAP.checked_sub(last.elapsed())) {
        tokio::time::sleep(rest).await;
    }
    *last = Some(Instant::now());
}

async fn ask(url: &str) -> Result<web::Reply, Fault> {
    for last in [false, true] {
        turn().await;
        let reply = web::Request::get(url).header("User-Agent", AGENT).header("Accept", "application/json").limit(8 * 1024 * 1024).timeout(20).send().await?;
        if last || !matches!(reply.status, 429 | 503) {
            return Ok(reply);
        }
        tokio::time::sleep(GAP).await;
    }
    Err("MusicBrainz did not answer".into())
}

async fn json(url: &str) -> Result<Value, Fault> {
    let reply = ask(url).await?;
    if reply.status == 503 {
        return Err(Fault::titled("MusicBrainz Is Busy", "It answers only a limited number of requests. Wait a moment, then try again."));
    }
    kit::judge(reply, NAME)
}

pub async fn search(kind: &str, query: &str) -> Result<Vec<Value>, Fault> {
    let found = json(&address(&format!("{SITE}/ws/2/{kind}"), &[("query", query), ("limit", "25"), ("fmt", "json"), ("dismax", "true")])).await?;
    Ok(array(&found[format!("{kind}s")]).to_vec())
}

pub async fn lookup(kind: &str, id: &str) -> Result<Value, Fault> {
    let parts = match kind {
        "artist" => "aliases+tags+genres+url-rels",
        "release" => "artists+labels+recordings+release-groups+tags+url-rels",
        "recording" => "artists+releases+isrcs+tags+url-rels+work-rels",
        "release-group" => "artists+genres+releases+tags+url-rels",
        "label" => "aliases+genres+tags+url-rels",
        _ => "aliases+tags+url-rels+artist-rels+recording-rels",
    };
    let found = json(&format!("{SITE}/ws/2/{kind}/{id}?fmt=json&inc={parts}")).await?;
    if found.is_object() { Ok(found) } else { Err(Fault::titled("Unreadable Answer", "MusicBrainz sent something else than an entry. Try again later.")) }
}

pub async fn discography(artist: &str) -> Result<Vec<Value>, Fault> {
    let url = address(&format!("{SITE}/ws/2/release-group"), &[("artist", artist), ("type", "album|ep|single"), ("fmt", "json"), ("limit", "100")]);
    Ok(array(&json(&url).await?["release-groups"]).to_vec())
}

/// The address of the front cover, if there is one. The archive answers with a redirect to it.
pub async fn cover(kind: &str, id: &str) -> Result<Option<String>, Fault> {
    let url = format!("https://coverartarchive.org/{kind}/{id}/front-500");
    let reply = web::Request::new(reqwest::Method::HEAD, &url).header("User-Agent", AGENT).send().await?;
    match reply.status {
        200..=399 => Ok(Some(url)),
        404 => Ok(None),
        _ => Err("The Cover Art Archive did not answer".into()),
    }
}

/// The first paragraph of the English Wikipedia and the address of the page.
pub async fn summary(entity: &Value) -> Result<Option<(String, String)>, Fault> {
    let link = array(&entity["relations"]).iter().find(|link| link["type"] == "wikidata").map(|link| text(&link["url"], "resource"));
    let id = link.and_then(|link| link.rsplit('/').next()).unwrap_or_default();
    if !id.strip_prefix('Q').is_some_and(|number| (1..=15).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())) {
        return Ok(None);
    }
    let get = |url: String| web::Request::get(url).header("User-Agent", AGENT);
    let pages = address("https://www.wikidata.org/w/api.php", &[("action", "wbgetentities"), ("ids", id), ("props", "sitelinks"), ("format", "json")]);
    let pages = kit::judge(get(pages).send().await?, "Wikidata")?;
    let title = text(&pages["entities"][id]["sitelinks"]["enwiki"], "title");
    if title.is_empty() {
        return Ok(None);
    }
    let title = sdk::encode_component(title);
    let page = kit::judge(get(format!("https://en.wikipedia.org/api/rest_v1/page/summary/{title}")).send().await?, "Wikipedia")?;
    let extract = ui::bounded(text(&page, "extract"), 10_000);
    Ok((!extract.is_empty()).then(|| (extract, format!("https://en.wikipedia.org/wiki/{title}"))))
}

/// A page that was made before. `None` when there is none.
pub struct Saved {
    pub card: Value,
    pub fresh: bool,
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("musicbrainz-pages")
}

/// `kind` and `id` were checked before: they have only letters, digits and dashes.
pub async fn saved(ctx: &ExtensionContext, kind: &str, id: &str) -> Option<Saved> {
    let bytes = tokio::fs::read(folder(ctx).join(format!("{kind}_{id}.json"))).await.ok()?;
    let mut file: Value = serde_json::from_slice(&bytes).ok()?;
    let age = kit::now().checked_sub(file["at"].as_i64()?)?;
    Some(Saved { fresh: (0..FRESH).contains(&age), card: file["card"].take() }).filter(|saved| saved.card.is_object())
}

/// A copy that cannot be written costs only another request later.
pub async fn save(ctx: &ExtensionContext, kind: &str, id: &str, card: &Value, complete: bool) {
    let (folder, name) = (folder(ctx), format!("{kind}_{id}.json"));
    let file = json!({"at": if complete { kit::now() } else { 0 }, "card": card}).to_string();
    let write = move || {
        std::fs::create_dir_all(&folder).ok()?;
        // Written beside it first, so that a crash leaves no half file.
        let new = tempfile::NamedTempFile::new_in(&folder).ok()?;
        std::fs::write(new.path(), file).ok()?;
        new.persist(folder.join(name)).ok()?;
        let files = std::fs::read_dir(&folder).ok()?.flatten();
        let mut files: Vec<_> = files.filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path()))).collect();
        files.sort();
        for (_, old) in files.iter().rev().skip(KEPT) {
            let _ = std::fs::remove_file(old);
        }
        Some(())
    };
    let _ = tokio::task::spawn_blocking(write).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_keep_their_distance() {
        turn().await;
        let began = Instant::now();
        tokio::join!(turn(), turn());
        assert!(began.elapsed() >= GAP * 2 - Duration::from_millis(20), "{:?}", began.elapsed());
    }
}
