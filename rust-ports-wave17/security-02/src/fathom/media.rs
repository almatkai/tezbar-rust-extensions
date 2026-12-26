//! The file of a recording. Fathom prepares it first, then gives an address that works for a day.
//! A job runs beside its page; the page looks at it whenever it is drawn.
use super::{api, export};
use crate::kit::{text, Fault};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web;
use tokio::io::AsyncWriteExt;
use url::Url;

const PATIENCE: Duration = Duration::from_secs(5 * 60);
const FIRST_WAIT: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 60 } else { 1000 });
const LONGEST_WAIT: Duration = Duration::from_secs(5);
const REDRAW: Duration = Duration::from_millis(500);
const BIGGEST: u64 = 20 * 1024 * 1024 * 1024;

#[derive(Clone)]
pub enum Stage {
    Preparing,
    Loading(u64, Option<u64>),
    /// The address is ready. It lets anyone fetch the recording, so it is only copied.
    Link(String),
    Saved(PathBuf),
    Failed(Fault),
    Stopped,
}

#[derive(Clone)]
pub struct Job {
    pub stage: Stage,
    began: Instant,
    pub version: u64,
}

impl Job {
    pub fn seconds(&self) -> u64 {
        self.began.elapsed().as_secs()
    }

    pub fn running(&self) -> bool {
        matches!(self.stage, Stage::Preparing | Stage::Loading(..))
    }
}

fn jobs() -> MutexGuard<'static, BTreeMap<u64, Job>> {
    static ALL: Mutex<BTreeMap<u64, Job>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn look(id: u64) -> Option<Job> {
    jobs().get(&id).cloned()
}

/// Moves a job on. False when it was stopped meanwhile.
fn step(id: u64, stage: Stage) -> bool {
    match jobs().get_mut(&id) {
        Some(job) if job.running() => {
            job.stage = stage;
            job.version += 1;
            true
        }
        _ => false,
    }
}

pub fn stop(id: u64) {
    step(id, Stage::Stopped);
}

pub struct Order {
    pub key: String,
    pub recording: String,
    /// The name of the file without its ending.
    pub stem: String,
    /// Where to save it. Without a folder only the address is wanted.
    pub folder: Option<PathBuf>,
    pub notify: bool,
}

pub fn start(ctx: &ExtensionContext, order: Order) -> Result<u64, String> {
    let id = {
        let mut all = jobs();
        let id = all.last_key_value().map_or(1, |(id, _)| id + 1);
        let old: Vec<u64> = all.iter().filter(|(_, job)| !job.running()).map(|(id, _)| *id).collect();
        for id in old.iter().take(old.len().saturating_sub(20)) {
            all.remove(id);
        }
        all.insert(id, Job { stage: Stage::Preparing, began: Instant::now(), version: 1 });
        id
    };
    let task = ctx.clone();
    let spawned = ctx.spawn(async move {
        let done = work(&task, id, &order).await;
        let saved = match &done {
            Ok(Stage::Saved(path)) => path.file_name().map(|name| name.to_string_lossy().into_owned()),
            _ => None,
        };
        let moved = step(id, done.unwrap_or_else(Stage::Failed));
        let _ = task.invalidate();
        if let Some(name) = saved.filter(|_| moved && order.notify) {
            let _ = task.host("host.notifications.show", json!({"id": format!("fathom-{id}"), "title": "Download Finished", "body": name})).await;
        }
    });
    if spawned.is_err() {
        jobs().remove(&id);
    }
    spawned.map(|()| id)
}

struct Media {
    url: String,
    kind: String,
    sound: bool,
    size: Option<u64>,
}

fn media(answer: &Value) -> Option<Media> {
    let (found, sound) = [("video", false), ("audio", true)].into_iter().map(|(name, sound)| (&answer[name], sound)).find(|(found, _)| found["url"].is_string())?;
    let url = web::safe_link(text(found, "url")).filter(|url| url.starts_with("https://"))?;
    Some(Media { url, kind: text(found, "content_type").to_owned(), sound, size: found["file_size_bytes"].as_u64() })
}

/// The ending of the file by what the service calls it.
fn ending(kind: &str, sound: bool) -> String {
    let kind = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let known = match kind.as_str() {
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" | "audio/aac" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/webm" => "weba",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "video/x-matroska" => "mkv",
        _ if sound => "m4a",
        _ => "mp4",
    };
    known.to_owned()
}

fn failure(reason: &str) -> Fault {
    let message = match reason {
        "generation_timeout" => "Fathom took too long to prepare this recording. Try again later.",
        "generation_failed" => "Fathom could not prepare this recording. Try again later.",
        _ => "Fathom did not prepare this recording and gave no reason.",
    };
    Fault::titled("Recording Not Prepared", message)
}

async fn work(ctx: &ExtensionContext, id: u64, order: &Order) -> Result<Stage, Fault> {
    let mut answer = api::prepare(&order.key, &order.recording).await?;
    let (began, mut wait) = (Instant::now(), FIRST_WAIT);
    loop {
        match text(&answer, "status") {
            "completed" => break,
            "failed" => return Err(failure(text(&answer, "failure_reason"))),
            "expired" => return Err(Fault::titled("Link Expired", "Ask for the recording again.")),
            "processing" => {}
            _ => return Err(Fault::titled("Unreadable Answer", "Fathom did not say how far the recording is.")),
        }
        let job = text(&answer, "download_id").to_owned();
        if !api::is_id(&job) {
            return Err(Fault::titled("Unreadable Answer", "Fathom did not name the download."));
        }
        if began.elapsed() > PATIENCE {
            return Err(Fault::titled("Still Preparing", "Fathom needs longer than five minutes for this recording. Try again later."));
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 3 / 2).min(LONGEST_WAIT);
        if !step(id, Stage::Preparing) {
            return Ok(Stage::Stopped);
        }
        let _ = ctx.invalidate();
        answer = api::prepared(&order.key, &order.recording, &job).await?;
    }
    let media = media(&answer).ok_or_else(|| Fault::titled("Nothing to Download", "This recording has no audio or video to download."))?;
    match &order.folder {
        None => Ok(Stage::Link(media.url)),
        Some(folder) => save(ctx, id, folder, &order.stem, &media).await,
    }
}

/// The unfinished file. It goes away unless the download ends well.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn save(ctx: &ExtensionContext, id: u64, folder: &Path, stem: &str, media: &Media) -> Result<Stage, Fault> {
    let broken = |message: &str| Fault::titled("Download Failed", message);
    let mut response = get(&media.url).await.map_err(|why| broken(&why))?;
    if response.status().as_u16() != 200 {
        return Err(broken(&format!("The server with the recording answered with HTTP {}. Try again.", response.status().as_u16())));
    }
    // Asked before reading: afterwards it tells only what is still to come.
    let announced = response.content_length();
    let total = announced.or(media.size);
    if total.is_some_and(|total| total > BIGGEST) {
        return Err(broken("The recording is larger than 20 GB."));
    }
    let ending = ending(&media.kind, media.sound);
    let (part, file) = export::create(folder, stem, &format!("{ending}.part")).map_err(|why| broken(&why))?;
    // The file is closed before `part` removes it: what is declared last goes first.
    let part = Part(part);
    let mut file = tokio::fs::File::from_std(file);
    let (mut done, mut drawn) = (0u64, None::<Instant>);
    while let Some(bytes) = response.chunk().await.map_err(|_| broken("The connection dropped. Try again."))? {
        done += bytes.len() as u64;
        if done > BIGGEST {
            return Err(broken("The recording is larger than 20 GB."));
        }
        file.write_all(&bytes).await.map_err(|_| broken("The file could not be written. Is there enough space?"))?;
        if drawn.is_none_or(|at| at.elapsed() > REDRAW) {
            drawn = Some(Instant::now());
            if !step(id, Stage::Loading(done, total)) {
                return Ok(Stage::Stopped);
            }
            let _ = ctx.invalidate();
        }
    }
    if announced.is_some_and(|total| total != done) || done == 0 {
        return Err(broken("The recording did not arrive completely. Try again."));
    }
    file.flush().await.map_err(|_| broken("The file could not be written. Is there enough space?"))?;
    file.sync_all().await.map_err(|_| broken("The file could not be written. Is there enough space?"))?;
    drop(file);
    let (path, own) = export::create(folder, stem, &ending).map_err(|why| broken(&why))?;
    drop(own);
    // This replaces only the empty file made one line above.
    if std::fs::rename(&part.0, &path).is_err() {
        let _ = std::fs::remove_file(&path);
        return Err(broken("The finished file could not be given its name."));
    }
    Ok(Stage::Saved(path))
}

/// The address belongs to a file server, so it gets no key, and redirects are followed.
async fn get(url: &str) -> Result<reqwest::Response, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("The download could not be started")?;
    let url = Url::parse(url).map_err(|_| "The address of the recording is not valid")?;
    client.get(route(url)).send().await.map_err(|_| "The server with the recording could not be reached".into())
}

/// Tests only: the same rerouting as `web::Request`.
#[cfg(feature = "fixture-network")]
fn route(url: Url) -> Url {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").unwrap_or_default();
    match Url::parse(&origin) {
        Ok(mut routed) if routed.scheme() == "http" && routed.host_str() == Some("127.0.0.1") => {
            routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
            routed.set_query(url.query());
            routed
        }
        _ => url,
    }
}

#[cfg(not(feature = "fixture-network"))]
fn route(url: Url) -> Url {
    url
}

/// "12 MB", "1.5 GB"
pub fn size(bytes: u64) -> String {
    let mega = bytes as f64 / 1_000_000.0;
    if mega >= 1000.0 { format!("{:.1} GB", mega / 1000.0) } else { format!("{mega:.0} MB") }
}

/// Whether the desktop app is installed that opens `fathom://` links.
#[cfg(feature = "fixture-network")]
pub async fn desktop_app() -> bool {
    std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").is_some_and(|tools| PathBuf::from(tools).join("fathom-app").is_file())
}

#[cfg(all(not(feature = "fixture-network"), not(windows)))]
pub async fn desktop_app() -> bool {
    let own = dirs::home_dir().map(|home| home.join("Applications/Fathom.app"));
    Path::new("/Applications/Fathom.app").is_dir() || own.is_some_and(|app| app.is_dir())
}

/// Windows knows the app by the kind of link it has registered.
#[cfg(all(not(feature = "fixture-network"), windows))]
pub async fn desktop_app() -> bool {
    use std::process::Stdio;
    let Some(root) = std::env::var_os("SystemRoot") else { return false };
    let mut query = tokio::process::Command::new(PathBuf::from(root).join("System32").join("reg.exe"));
    query.args(["query", r"HKCR\fathom", "/v", "URL Protocol"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    query.kill_on_drop(true).creation_flags(0x0800_0000);
    let done = tokio::time::timeout(Duration::from_secs(3), query.status()).await;
    matches!(done, Ok(Ok(status)) if status.success())
}

/// The link of the desktop app for a meeting. It names the call, not the recording.
pub fn desktop_link(url: &str) -> Option<String> {
    let after = url.split_once("/calls/")?.1;
    let call: String = after.chars().take_while(char::is_ascii_digit).take(30).collect();
    (!call.is_empty()).then(|| format!("fathom://open-window/desktop_app/pages/calls/{call}/details?fathomName=calls&roundedCorners=true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_name_the_file() {
        let found = media(&json!({"video": null, "audio": {"url": "https://cdn.example/a?sig=1", "content_type": "audio/mpeg; x", "file_size_bytes": 5}})).unwrap();
        assert_eq!((ending(&found.kind, found.sound).as_str(), found.size), ("mp3", Some(5)));
        assert!(media(&json!({"video": {"url": "http://cdn.example/a"}})).is_none() && media(&json!({})).is_none());
        assert_eq!((ending("../x", false), ending("", true)), ("mp4".into(), "m4a".into()));
        assert_eq!((size(12_400_000), size(1_500_000_000)), ("12 MB".into(), "1.5 GB".into()));
    }

    #[test]
    fn desktop_links_need_a_call() {
        assert_eq!(desktop_link("https://fathom.video/calls/42?x=1").unwrap(), "fathom://open-window/desktop_app/pages/calls/42/details?fathomName=calls&roundedCorners=true");
        assert!(desktop_link("https://fathom.video/calls/x").is_none() && desktop_link("https://fathom.video/share/42").is_none());
    }

    #[test]
    fn a_stopped_job_stays_stopped() {
        let id = 9_000_000;
        jobs().insert(id, Job { stage: Stage::Preparing, began: Instant::now(), version: 1 });
        assert!(step(id, Stage::Loading(1, None)));
        stop(id);
        assert!(!step(id, Stage::Loading(2, None)) && matches!(look(id).unwrap().stage, Stage::Stopped));
        jobs().remove(&id);
    }
}
