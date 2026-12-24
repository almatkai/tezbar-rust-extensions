//! The NodebookMD app: a small web server on this computer that serves the Houdini docs.
use super::ranking::{Hit, Page};
use crate::shared;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web::Request;
use tokio::task::JoinSet;

const FIRST_PORT: u16 = 48800;
const PORTS: u16 = 10;
/// How long the title list is reused.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// Previews that are not ready by then are left out until the next search.
const PATIENCE: Duration = Duration::from_millis(1500);
const PAGE_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct Memory {
    address: Option<String>,
    pages: Option<(Instant, Arc<Vec<Page>>)>,
    /// Markdown and icons by their address. `None` is an icon the server does not have.
    files: BTreeMap<String, Option<Arc<str>>>,
}

fn memory() -> MutexGuard<'static, Memory> {
    static MEMORY: Mutex<Memory> = Mutex::new(Memory { address: None, pages: None, files: BTreeMap::new() });
    MEMORY.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Forgets the server, for example after it stopped answering.
pub fn forget() {
    *memory() = Memory::default();
}

fn get(url: String) -> Request {
    Request::get(url).allow_http().timeout(8)
}

async fn answers(address: &str) -> bool {
    let probe = get(format!("{address}/api/index_status")).limit(64 * 1024).send();
    matches!(tokio::time::timeout(Duration::from_millis(400), probe).await, Ok(Ok(reply)) if reply.ok())
}

/// The app takes the first free port from 48800 up.
async fn running() -> Option<String> {
    for port in FIRST_PORT..FIRST_PORT + PORTS {
        let address = format!("http://127.0.0.1:{port}");
        if answers(&address).await {
            return Some(address);
        }
    }
    None
}

#[cfg(windows)]
fn program() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("NodebookMD").join("nodebookmd.exe");
    path.is_file().then_some(path)
}

/// Tests never start the real app.
#[cfg(not(windows))]
fn program() -> Option<PathBuf> {
    let home = dirs::home_dir().map(|home| home.join("Applications"));
    let folders = [Some(PathBuf::from("/Applications")), home];
    let found = folders.into_iter().flatten().map(|folder| folder.join("NodebookMD.app")).find(|path| path.is_dir());
    found.filter(|_| !cfg!(feature = "fixture-network"))
}

#[cfg(windows)]
async fn start(program: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::detached::start(&program, &[]))
        .await
        .map_err(|_| "NodebookMD could not be started")?
        .map_err(|reason| format!("NodebookMD could not be started: {reason}"))
}

/// `open -g` keeps the app in the background and does not make it a child of this process.
#[cfg(not(windows))]
async fn start(program: PathBuf) -> Result<(), String> {
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"));
    command.arg("-g").arg("-a").arg(program).stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(10), command.output()).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        _ => Err("NodebookMD could not be started".into()),
    }
}

/// The address of the server. Starts the app when it is installed but not running.
async fn address() -> Result<String, String> {
    if let Some(known) = memory().address.clone() {
        return Ok(known);
    }
    let mut found = running().await;
    if found.is_none() {
        let program = program().ok_or("NodebookMD is not running and was not found on this computer. Install it from nodebook.md, start it once and try again.")?;
        start(program).await?;
        let begun = Instant::now();
        while found.is_none() && begun.elapsed() < Duration::from_secs(12) {
            tokio::time::sleep(Duration::from_millis(300)).await;
            found = running().await;
        }
    }
    let address = found.ok_or("NodebookMD was started but does not answer yet. Try again in a moment.")?;
    memory().address = Some(address.clone());
    Ok(address)
}

fn hits(value: &serde_json::Value) -> impl Iterator<Item = Hit> + '_ {
    shared::list(value).iter().filter_map(Hit::read)
}

/// Every page of the docs, prepared for matching.
pub async fn pages() -> Result<Arc<Vec<Page>>, String> {
    if let Some((at, pages)) = memory().pages.clone() {
        if at.elapsed() < KEEP {
            return Ok(pages);
        }
    }
    let address = address().await?;
    let list = get(format!("{address}/api/titles")).limit(32 * 1024 * 1024).json().await.map_err(|reason| {
        forget();
        format!("NodebookMD did not list its pages. {reason}")
    })?;
    let pages = tokio::task::spawn_blocking(move || Arc::new(hits(&list).map(Page::new).collect::<Vec<_>>()))
        .await
        .map_err(|_| "The page list could not be read")?;
    if pages.is_empty() {
        return Err("NodebookMD has no pages yet. Let it finish reading the Houdini docs and try again.".into());
    }
    memory().pages = Some((Instant::now(), pages.clone()));
    Ok(pages)
}

/// Pages that contain the words in their text.
pub async fn search(words: &str, limit: usize) -> Result<Vec<Hit>, String> {
    let address = address().await?;
    let url = format!("{address}/api/search?query={}&limit={limit}", sdk::encode_component(words));
    Ok(hits(&get(url).json().await?).collect())
}

fn encoded(path: &str) -> String {
    path.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/")
}

/// The address of a page inside the app and on the SideFX website.
pub fn links(path: &str) -> (String, String) {
    let path = encoded(path);
    (format!("nodebookmd://docs/houdini/{path}"), format!("https://www.sidefx.com/docs/houdini/{path}.html"))
}

pub async fn markdown(path: &str) -> Result<Arc<str>, String> {
    let url = format!("{}/{}.md", address().await?, encoded(path));
    if let Some(Some(text)) = memory().files.get(&url) {
        return Ok(text.clone());
    }
    let reply = get(url.clone()).limit(PAGE_LIMIT).send().await?;
    if !reply.ok() {
        return Err(format!("NodebookMD answered with HTTP {}", reply.status));
    }
    let text: Arc<str> = reply.text().into();
    keep(url, Some(text.clone()));
    Ok(text)
}

/// An icon as a data address, because views show no files from a local server.
async fn icon(name: &str) -> Option<Arc<str>> {
    let mime = match name.rsplit('.').next()? {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => return None,
    };
    if name.split('/').any(|part| part == "..") {
        return None;
    }
    let url = format!("{}/hicon/{}", address().await.ok()?, encoded(name));
    if let Some(known) = memory().files.get(&url) {
        return known.clone();
    }
    let reply = get(url.clone()).limit(40 * 1024).send().await.ok()?;
    let data = reply.ok().then(|| format!("data:{mime};base64,{}", STANDARD.encode(&reply.body)).into());
    if data.is_some() || reply.status == 404 {
        keep(url, data.clone());
    }
    data
}

fn keep(url: String, file: Option<Arc<str>>) {
    let mut memory = memory();
    if memory.files.len() > 400 {
        memory.files.clear();
    }
    memory.files.insert(url, file);
}

pub struct Preview {
    pub text: Option<Result<Arc<str>, String>>,
    pub icon: Option<Arc<str>>,
}

/// Text and icon for each page, read at the same time.
pub async fn previews(hits: &[Hit]) -> Vec<Preview> {
    let mut jobs = JoinSet::new();
    for (index, hit) in hits.iter().enumerate() {
        let (path, name) = (hit.path.clone(), hit.icon.clone());
        jobs.spawn(async move { (index, tokio::join!(markdown(&path), icon(&name))) });
    }
    let mut previews: Vec<Preview> = hits.iter().map(|_| Preview { text: None, icon: None }).collect();
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while let Ok(Some(done)) = tokio::time::timeout_at(deadline, jobs.join_next()).await {
        if let Ok((index, (text, icon))) = done {
            previews[index] = Preview { text: Some(text), icon };
        }
    }
    previews
}
