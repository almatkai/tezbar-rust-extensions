//! Poly Haven HDRIs: search the catalogue, keep favourites and download environment maps.
use crate::shared;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use tokio::{io::AsyncWriteExt, sync::Notify};
use url::Url;

const API: &str = "https://api.polyhaven.com";
const STORE: &str = "library";
const PAGE: usize = 100;
/// The largest files on the site are about 1 GB.
const LARGEST: u64 = 4 * 1024 * 1024 * 1024;
const FILTERS: &[(&str, &str)] = &[("all", "All HDRIs"), ("favorites", "Favorites"), ("downloaded", "Downloaded")];

// ---------------------------------------------------------------- data

fn plain_id(id: &str) -> bool {
    (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// The catalogue reduced to what the grid shows, most downloaded first.
fn catalogue(data: &Value) -> Vec<Value> {
    let mut found: Vec<(u64, Value)> = data
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| plain_id(id))
        .map(|(id, raw)| {
            let name = ui::clean_line(ui::text(raw, "name"), 120);
            let authors: Vec<&str> = raw["authors"].as_object().into_iter().flatten().map(|(name, _)| name.as_str()).collect();
            let words: Vec<&str> = ["tags", "categories"].iter().flat_map(|key| shared::list(&raw[key])).filter_map(Value::as_str).collect();
            let row = json!({
                "id": id,
                "name": if name.is_empty() { id.clone() } else { name },
                "authors": ui::clean_line(&authors.join(", "), 200),
                "words": ui::clean_line(&words.join(" "), 600).to_lowercase(),
                "image": web::safe_link(ui::text(raw, "thumbnail_url")).filter(|link| link.starts_with("https://")),
            });
            (raw["download_count"].as_u64().unwrap_or_default(), row)
        })
        .collect();
    found.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    found.into_iter().map(|(_, row)| row).collect()
}

async fn assets(ctx: &ExtensionContext, force: bool) -> Result<shared::Cached, String> {
    shared::cached(ctx, "hdris", 6 * 3600, force, async {
        let data = web::Request::get(format!("{API}/assets?t=hdris")).limit(16 * 1024 * 1024).timeout(18).json().await?;
        let rows = catalogue(&data);
        if rows.is_empty() { Err("Poly Haven answered in a new format".into()) } else { Ok(json!(rows)) }
    })
    .await
}

/// `{label, format, size, url}` for every download of an asset, smallest resolution first.
fn files(data: &Value) -> Vec<Value> {
    let mut found = vec![];
    for (resolution, formats) in data["hdri"].as_object().into_iter().flatten() {
        let width: u64 = resolution.trim_end_matches('k').parse().unwrap_or(u64::MAX);
        for (format, file) in formats.as_object().into_iter().flatten().filter(|(format, _)| matches!(format.as_str(), "exr" | "hdr")) {
            found.push((width, resolution.as_str(), format.as_str(), file));
        }
    }
    found.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    if data["tonemapped"].is_object() {
        found.push((0, "Tonemapped", "jpg", &data["tonemapped"]));
    }
    found
        .into_iter()
        .filter(|(_, label, ..)| plain_id(label))
        .filter_map(|(_, label, format, file)| {
            let link = Url::parse(ui::text(file, "url")).ok()?;
            let ours = link.host_str().is_some_and(|host| host.ends_with(".polyhaven.org") || host.ends_with(".polyhaven.com"));
            (link.scheme() == "https" && ours)
                .then(|| json!({"label": label, "format": format, "size": file["size"].as_u64(), "url": link.as_str()}))
        })
        .collect()
}

async fn asset_files(id: &str) -> Result<Vec<Value>, String> {
    if !plain_id(id) {
        return Err("Unknown HDRI".into());
    }
    let found = files(&web::Request::get(format!("{API}/files/{id}")).json().await?);
    if found.is_empty() { Err("Poly Haven lists no files for this HDRI".into()) } else { Ok(found) }
}

fn matching<'a>(rows: &'a [Value], query: &str, filter: &str, saved: &Value) -> Vec<&'a Value> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let kept = |id: &Value| match filter {
        "favorites" => shared::list(&saved["favorites"]).contains(id),
        "downloaded" => id.as_str().is_some_and(|id| saved["downloaded"].get(id).is_some()),
        _ => true,
    };
    rows.iter()
        .filter(|row| {
            let name = ui::text(row, "name").to_lowercase();
            kept(&row["id"]) && words.iter().all(|word| name.contains(word) || ui::text(row, "words").contains(word))
        })
        .collect()
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

// ---------------------------------------------------------------- downloads

struct Job {
    asset: String,
    title: String,
    total: AtomicU64,
    done: AtomicU64,
    cancel: Notify,
    outcome: Mutex<Option<Result<PathBuf, String>>>,
}

impl Job {
    fn outcome(&self) -> Option<Result<PathBuf, String>> {
        self.outcome.lock().map_or(None, |outcome| outcome.clone())
    }
}

/// The download of each open session; it ends with the session.
fn jobs() -> &'static Mutex<HashMap<String, Arc<Job>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default)
}

fn job(payload: &Value) -> Option<Arc<Job>> {
    jobs().lock().ok()?.get(ui::text(payload, "sessionId")).cloned()
}

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(3))
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(30))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref().ok_or_else(|| "Could not start the HTTP client".into())
}

#[cfg(feature = "fixture-network")]
fn route(url: &str) -> Result<String, String> {
    Ok(match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) => url.replacen("https://", &format!("{origin}/"), 1),
        Err(_) => url.to_owned(),
    })
}

#[cfg(not(feature = "fixture-network"))]
fn route(url: &str) -> Result<String, String> {
    Ok(url.to_owned())
}

/// Streams the file next to its final place, so that a stopped download leaves nothing behind.
async fn fetch(job: &Job, url: &str, folder: &Path, stem: &str, format: &str) -> Result<PathBuf, String> {
    let refused = |_| "Could not reach Poly Haven. Check your connection.".to_owned();
    let mut response = client()?.get(route(url)?).send().await.map_err(refused)?;
    if !response.status().is_success() {
        return Err(format!("Poly Haven refused the download (HTTP {})", response.status().as_u16()));
    }
    let expected = response.content_length();
    if let Some(size) = expected {
        job.total.store(size, Ordering::Relaxed);
    }
    let unwritable = |error: std::io::Error| format!("Could not save the file: {error}");
    let temp = NamedTempFile::new_in(folder).map_err(unwritable)?;
    let mut file = tokio::fs::File::from_std(temp.reopen().map_err(unwritable)?);
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped during the download")? {
        written += chunk.len() as u64;
        if written > LARGEST {
            return Err("The file is too large".into());
        }
        file.write_all(&chunk).await.map_err(unwritable)?;
        job.done.store(written, Ordering::Relaxed);
    }
    file.flush().await.map_err(unwritable)?;
    drop(file);
    if written == 0 || expected.is_some_and(|size| size != written) {
        return Err("The download was incomplete. Try again.".into());
    }
    let (folder, stem, format) = (folder.to_owned(), stem.to_owned(), format.to_owned());
    shared::blocking(move || shared::place(temp.into_temp_path(), &folder, &stem, &format)).await
}

/// Starts a download in the background and shows its progress.
async fn begin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, asset: &Value, file: &Value) -> CoreResult {
    if job(payload).is_some_and(|job| job.outcome().is_none()) {
        return Err("Another download is running. Wait for it or cancel it first.".into());
    }
    let preference = ui::text(&payload["preferences"], "downloadDirectory").to_owned();
    let folder = shared::blocking(move || shared::save_folder(&preference)).await?;
    let (id, name) = (ui::text(asset, "id").to_owned(), ui::text(asset, "name"));
    let (label, format, url) = (ui::text(file, "label"), ui::text(file, "format").to_owned(), ui::text(file, "url").to_owned());
    let stem = format!("{}_{}", shared::safe_stem(name), label.to_lowercase());
    let job = Arc::new(Job {
        asset: id.clone(),
        title: format!("{name} {label} {}", format.to_uppercase()),
        total: AtomicU64::new(file["size"].as_u64().unwrap_or_default()),
        done: AtomicU64::new(0),
        cancel: Notify::new(),
        outcome: Mutex::new(None),
    });
    jobs().lock().map_err(|_| "The download could not start")?.insert(ui::text(payload, "sessionId").to_owned(), job.clone());
    let (own, work) = (ctx.clone(), job.clone());
    ctx.spawn(async move {
        let redraw = async {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = own.invalidate();
            }
        };
        let result = tokio::select! {
            result = fetch(&work, &url, &folder, &stem, &format) => result,
            () = work.cancel.notified() => Err("You cancelled the download.".into()),
            () = redraw => Err("The download stopped".into()),
        };
        if let Ok(path) = &result {
            let text = path.to_string_lossy().into_owned();
            let saved = text.clone();
            let _ = sdk::update_store(&own, STORE, move |store| {
                store["downloaded"][id] = json!(saved);
                Ok(())
            })
            .await;
            let _ = sdk::copy(&own, &text).await;
        }
        if let Ok(mut outcome) = work.outcome.lock() {
            *outcome = Some(result);
        }
        let _ = own.invalidate();
    })?;
    state["screen"] = json!("download");
    Ok(progress(&job, state))
}

fn progress(job: &Job, state: &mut Value) -> Value {
    let mut view = View::default();
    let title = ui::escape_markdown(&job.title);
    let mut ids = vec![];
    let text = match job.outcome() {
        None => {
            let (done, total) = (job.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
            ids.push(view.action("Cancel Download", "cancel", Value::Null));
            let share = match done.saturating_mul(100).checked_div(total) {
                Some(percent) => format!("{}% of {}", percent.min(100), megabytes(total)),
                None => megabytes(done),
            };
            format!("# Downloading {title}\n\n{share}\n\nThe download stops if you close this command.")
        }
        Some(Ok(path)) => {
            let path = path.to_string_lossy();
            ids.push(view.action("Show in Folder", "reveal", path.as_ref()));
            ids.push(view.action("Copy Path", "copy", path.as_ref()));
            format!("# Downloaded {title}\n\nThe path is on your clipboard:\n\n{}", ui::escape_markdown(&path))
        }
        Some(Err(reason)) => {
            ids.push(view.action("Try Again", "options", json!({"id": job.asset})));
            format!("# The download did not finish\n\n{title}\n\n{}", ui::escape_markdown(&reason))
        }
    };
    ids.push(view.action("Back to Library", "back", Value::Null));
    let back = view.callback("back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": text, "actionIds": ids, "backActionId": back}), vec![]);
    shared::finish(view, state, "HDRI Download", root)
}

// ---------------------------------------------------------------- screens

fn preferred(payload: &Value) -> (String, String) {
    let one = |key: &str, known: &[&str], usual: &str| {
        let value = ui::text(&payload["preferences"], key);
        if known.contains(&value) { value.to_owned() } else { usual.to_owned() }
    };
    (one("defaultResolution", &["1k", "2k", "4k", "8k"], "4k"), one("defaultFormat", &["exr", "hdr", "jpg"], "exr"))
}

fn tile(view: &mut View, row: &Value, saved: &Value, quick: &str) -> Value {
    let id = ui::text(row, "id");
    let favorite = shared::list(&saved["favorites"]).contains(&row["id"]);
    let path = saved["downloaded"][id].as_str();
    let mut ids = vec![view.action("Download Options", "options", json!({"id": id}))];
    ids.push(view.action(&format!("Quick Download ({quick})"), "quick", json!({"id": id})));
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        ids.push(view.action("Copy Local Path", "copy", path));
        ids.push(view.action("Show in Folder", "reveal", path));
    }
    ids.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", id));
    ids.push(view.action("View on Poly Haven", "open", format!("https://polyhaven.com/a/{id}")));
    let marks = [favorite.then_some("★"), path.map(|_| "✓")].into_iter().flatten().collect::<String>();
    ui::node(
        "Grid.Item",
        json!({
            "id": id,
            "title": format!("{} {marks}", ui::text(row, "name")).trim(),
            "subtitle": row["authors"],
            "content": row["image"],
            "actionIds": ids,
        }),
        vec![],
    )
}

async fn grid(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    state["screen"] = json!("grid");
    let found = assets(ctx, force).await;
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let filter = match ui::text(&saved, "filter") {
        "" => "all",
        other => other,
    };
    let mut view = View::default();
    let filters = view.dropdown("Filter", filter, "filter", FILTERS.iter().copied());
    let (resolution, format) = preferred(payload);
    let quick = if format == "jpg" { "JPG".to_owned() } else { format!("{resolution} {}", format.to_uppercase()) };
    let mut more = false;
    let mut note = None;
    let rows = match found {
        Err(reason) => vec![shared::nothing(&mut view, true, "Could not load the library", &reason, vec![])],
        Ok(all) => {
            let matches = matching(shared::list(&all.data), ui::text(state, "query"), filter, &saved);
            let shown = state["shown"].as_u64().unwrap_or(PAGE as u64) as usize;
            more = matches.len() > shown;
            let mut rows: Vec<Value> = matches.iter().take(shown).map(|row| tile(&mut view, row, &saved, &quick)).collect();
            if rows.is_empty() {
                rows.push(shared::nothing(&mut view, true, "No HDRIs found", "Try another word or filter.", vec![]));
            } else if let Some(running) = job(payload).filter(|job| job.outcome().is_none()) {
                let id = view.action(&format!("Show Download of {}", running.title), "download", Value::Null);
                rows.iter_mut().filter_map(|row| row["props"]["actionIds"].as_array_mut()).for_each(|ids| ids.push(json!(id)));
            }
            note = all.note;
            rows
        }
    };
    let root = ui::node(
        "Grid",
        json!({
            "searchBarPlaceholder": "Search HDRIs by name or tag",
            "__hasServerSearch": true,
            "filtering": false,
            "searchBarAccessory": filters,
            "pagination": {"pageSize": PAGE, "hasMore": more},
        }),
        rows,
    );
    Ok(shared::finish(view, state, note.as_deref().unwrap_or("HDRI Library"), root))
}

fn options(state: &mut Value, asset: &Value, found: Result<Vec<Value>, String>) -> Value {
    state["screen"] = json!("options");
    state["asset"] = asset.clone();
    let mut view = View::default();
    let back = view.callback("back", Value::Null);
    let rows = match found {
        Err(reason) => vec![shared::nothing(&mut view, false, "Could not load the download options", &reason, vec![])],
        Ok(files) => files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let ids = vec![
                    view.action("Download", "download-file", file.clone()),
                    view.action("Copy URL", "copy", ui::text(file, "url")),
                ];
                let title = format!("{} {}", ui::text(file, "label"), ui::text(file, "format").to_uppercase());
                ui::list_item(&format!("file-{index}"), &title, &file["size"].as_u64().map(megabytes).unwrap_or_default(), None, ids)
            })
            .collect(),
    };
    let title = format!("Download {}", ui::text(asset, "name"));
    shared::finish(view, state, &title, ui::node("List", json!({"backActionId": back, "searchBarPlaceholder": "Filter files"}), rows))
}

async fn asset(ctx: &ExtensionContext, id: &str) -> Result<Value, String> {
    let all = assets(ctx, false).await?.data;
    let found = shared::list(&all).iter().find(|row| row["id"] == id);
    found.map(|row| json!({"id": row["id"], "name": row["name"]})).ok_or_else(|| "That HDRI is no longer listed".into())
}

async fn quick(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> CoreResult {
    let asset = asset(ctx, id).await?;
    let files = asset_files(id).await?;
    let (resolution, format) = preferred(payload);
    // The site offers its JPG only once, already tone mapped.
    let file = files.iter().find(|file| file["format"] == format.as_str() && (format == "jpg" || file["label"] == resolution.as_str()));
    let wanted = if format == "jpg" { "JPG".to_owned() } else { format!("{resolution} {}", format.to_uppercase()) };
    let file = file.ok_or_else(|| format!("This HDRI has no {wanted} file. Choose Download Options to see what it has."))?;
    begin(ctx, payload, state, &asset, file).await
}

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    match (ui::text(state, "screen"), job(payload)) {
        ("download", Some(job)) => Ok(progress(&job, state)),
        ("options", _) => {
            let asset = state["asset"].clone();
            let found = asset_files(ui::text(&asset, "id")).await;
            Ok(options(state, &asset, found))
        }
        _ => grid(ctx, payload, state, force).await,
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "options" => {
            let id = ui::text(&data, "id");
            let asset = asset(ctx, id).await?;
            let found = asset_files(id).await;
            Ok(options(state, &asset, found))
        }
        "quick" => quick(ctx, payload, state, ui::text(&data, "id")).await,
        "download-file" => {
            let asset = state["asset"].clone();
            begin(ctx, payload, state, &asset, &data).await
        }
        "download" => {
            state["screen"] = json!("download");
            draw(ctx, payload, state, false).await
        }
        "cancel" => {
            if let Some(job) = job(payload) {
                job.cancel.notify_one();
            }
            Ok(sdk::unchanged())
        }
        "favorite" => {
            sdk::update_store(ctx, STORE, move |store| {
                let mut all = shared::list(&store["favorites"]).to_vec();
                let before = all.len();
                all.retain(|id| *id != data);
                if all.len() == before {
                    all.push(data);
                }
                store["favorites"] = json!(all);
                Ok(())
            })
            .await?;
            grid(ctx, payload, state, false).await
        }
        "filter" => {
            let wanted = ui::text(&payload["formValues"], "value").to_owned();
            if FILTERS.iter().any(|(value, _)| *value == wanted) {
                sdk::update_store(ctx, STORE, move |store| {
                    store["filter"] = json!(wanted);
                    Ok(())
                })
                .await?;
            }
            state["shown"] = json!(PAGE);
            grid(ctx, payload, state, false).await
        }
        "back" => grid(ctx, payload, state, false).await,
        other => draw(ctx, payload, state, other == "refresh").await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ui::bounded(ui::text(payload, "searchText"), 200)});
            grid(ctx, payload, state, false).await
        }
        "extension:search-text-changed" if state["screen"] == "grid" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(PAGE);
            grid(ctx, payload, state, false).await
        }
        "extension:load-more" if state["screen"] == "grid" => {
            state["shown"] = json!(state["shown"].as_u64().unwrap_or(PAGE as u64) + PAGE as u64);
            grid(ctx, payload, state, false).await
        }
        // Progress of a running download; other screens have nothing new.
        "extension:refresh-session" if state["screen"] == "download" => draw(ctx, payload, state, false).await,
        "extension:dispose-session" => {
            if let Ok(mut jobs) = jobs().lock() {
                jobs.remove(ui::text(payload, "sessionId"));
            }
            Ok(sdk::unchanged())
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_is_reduced_and_sorted() {
        let rows = catalogue(&json!({
            "low": {"name": "Low", "authors": {"Ann": "All", "Ян": "x"}, "tags": ["Sunset"], "categories": ["sky"], "download_count": 1},
            "high_1": {"name": "", "download_count": 9, "thumbnail_url": "http://x.y/a.png"},
            "../bad": {"name": "Bad"},
        }));
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["name"], &rows[0]["image"]), (&json!("high_1"), &Value::Null));
        assert_eq!((&rows[1]["authors"], &rows[1]["words"]), (&json!("Ann, Ян"), &json!("sunset sky")));
        assert!(catalogue(&json!([])).is_empty());
        let saved = json!({"favorites": ["low"], "downloaded": {"high_1": ""}});
        let found = |query: &str, filter: &str| matching(&rows, query, filter, &saved).len();
        assert_eq!((found("", "all"), found("SUN low", "all"), found("", "favorites"), found("low", "downloaded")), (2, 1, 1, 0));
        assert_eq!(found("закат 🌅", "all"), 0);
    }

    #[test]
    fn files_are_sorted_and_come_only_from_poly_haven() {
        let link = |name: &str| format!("https://dl.polyhaven.org/{name}");
        let rows = files(&json!({
            "hdri": {
                "16k": {"exr": {"url": link("16.exr"), "size": 9}},
                "2k": {"hdr": {"url": link("2.hdr")}, "exr": {"url": link("2.exr"), "size": 2}, "blend": {"url": link("x")}},
                "4k": {"exr": {"url": "https://evil.example/4.exr"}, "hdr": {"url": "http://dl.polyhaven.org/4.hdr"}},
            },
            "tonemapped": {"url": link("t.jpg"), "size": 5},
        }));
        let names: Vec<String> = rows.iter().map(|r| format!("{} {}", ui::text(r, "label"), ui::text(r, "format"))).collect();
        assert_eq!(names, ["2k exr", "2k hdr", "16k exr", "Tonemapped jpg"]);
        assert!(files(&json!({"hdri": null})).is_empty() && files(&Value::Null).is_empty());
    }

    #[test]
    fn unknown_preferences_fall_back() {
        assert_eq!(preferred(&json!({})), ("4k".into(), "exr".into()));
        assert_eq!(preferred(&json!({"preferences": {"defaultResolution": "8k", "defaultFormat": "jpg"}})), ("8k".into(), "jpg".into()));
    }
}
