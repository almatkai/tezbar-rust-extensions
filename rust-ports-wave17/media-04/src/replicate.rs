//! Finds models on Replicate, runs them with their own inputs and shows what they made.
//!
//! Every run costs money: it is confirmed first and sent once. The token goes to the API only,
//! never to the servers where the files are.
mod input;
mod output;

use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://api.replicate.com/v1";
const SITE: &str = "https://replicate.com";
const SERVICE: &str = "Replicate";
/// Lists of models carry the schema of every model.
const LARGEST_ANSWER: usize = 32 * 1024 * 1024;
const LARGEST_UPLOAD: usize = 100 * 1024 * 1024;
const MOST_UPLOADS: usize = 10;
/// The collections that make up the list of the most run models, and come first in the menu.
const MAIN: [&str; 6] = ["text-to-image", "image-editing", "language-models", "text-to-video", "upscale-images", "audio-generation"];
const DAY: i64 = 24 * 60 * 60;
const RECENT: usize = 8;
const MOST_MODELS: usize = 400;
/// A view has room for a limited number of rows.
const MOST_PREDICTIONS: usize = 300;
/// How many running predictions of a list are asked about at once.
const POLLED: usize = 5;
const LOG_LINES: usize = 20;
const CHECK: &str = "Look at your predictions before you run it again.";

#[derive(Clone)]
struct Service {
    token: String,
    keep: bool,
}

// ---- The service ----

fn judge(reply: &Reply) -> Result<Value, Fault> {
    let reason = kit::show(&reply.json().unwrap_or_default()["detail"]);
    match reply.status {
        403 => Err(Fault::setup("Replicate Refused the Request", if reason.is_empty() { "Check the API token in the extension settings.".to_owned() } else { reason })),
        402 if !reason.is_empty() => Err(Fault::titled("No Credit Left", reason).page("Open Billing", "https://replicate.com/account/billing")),
        400 | 404..=428 if !reason.is_empty() => Err(Fault::titled("Replicate Reported a Problem", reason)),
        _ => kit::judge(reply, SERVICE),
    }
}

/// "owner/name", when both parts are plain names.
fn model_id(model: &Value) -> Option<String> {
    let plain = |part: &str| !part.is_empty() && part.len() <= 200 && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !part.starts_with('.');
    let (owner, name) = (text(model, "owner"), text(model, "name"));
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// What is kept of a model in a list.
fn brief(model: &Value) -> Option<Value> {
    let id = model_id(model)?;
    let example = &model["default_example"];
    let image = output::items(&example["output"]).iter().find(|item| item["kind"] == "image").map(|item| kit::picture(&item["url"])).unwrap_or_default();
    let cover = kit::picture(&model["cover_image_url"]);
    let page = |name: &str| tezbar_port_kit::web::safe_link(text(model, name)).unwrap_or_default();
    Some(json!({
        "id": id, "about": kit::clip(&kit::plain(text(model, "description"), 4000), 600), "cover": cover, "image": if image.is_empty() { &cover } else { &image },
        "runs": kit::int(&model["run_count"]).unwrap_or(0), "prompt": kit::clip(&kit::plain(text(&example["input"], "prompt"), 8000), 1500).trim(),
        "links": [["Source", page("github_url")], ["Paper", page("paper_url")], ["License", page("license_url")]],
    }))
}

/// Models without repetitions.
fn briefs(models: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    models.iter().filter_map(brief).filter(|model| seen.insert(text(model, "id").to_owned())).take(MOST_MODELS).collect()
}

fn by_runs(models: &mut [Value]) {
    models.sort_by_key(|model| std::cmp::Reverse(kit::int(&model["runs"]).unwrap_or(0)));
}

fn finished(status: &str) -> bool {
    matches!(status, "succeeded" | "failed" | "canceled" | "aborted")
}

fn running(prediction: &Value) -> bool {
    !finished(text(prediction, "status"))
}

/// The end of a log. A progress bar rewrites its line with carriage returns.
fn tail(log: &str) -> String {
    let lines: Vec<&str> = log.split(['\r', '\n']).filter(|line| !line.trim().is_empty()).collect();
    let last = lines.iter().skip(lines.len().saturating_sub(LOG_LINES));
    last.map(|line| kit::clip(&kit::plain(line, 2000), 300)).collect::<Vec<_>>().join("\n")
}

/// What is kept of a prediction.
fn prediction(raw: &Value) -> Option<Value> {
    let id = Some(text(raw, "id")).filter(|id| !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let raw_items = output::items(&raw["output"]);
    Some(json!({
        "id": id, "model": kit::line(text(raw, "model")), "status": kit::show(&raw["status"]), "prompt": kit::plain(text(&raw["input"], "prompt"), 8000).trim(),
        "created": raw["created_at"], "error": kit::plain(raw["error"].as_str().unwrap_or_default(), 2000), "logs": tail(text(raw, "logs")),
        "seconds": raw["metrics"]["predict_time"], "items": raw_items, "raw": raw_items,
    }))
}

impl Service {
    fn new(payload: &Value) -> Self {
        Self { token: kit::key_from(payload, "token").unwrap_or_default(), keep: payload["preferences"]["saveImages"] != false }
    }

    fn token(&self) -> Result<&str, Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("API Token Missing", "Enter your Replicate API token in the extension settings.").page("Get a Token", "https://replicate.com/account/api-tokens"));
        }
        Ok(&self.token)
    }

    async fn get(&self, address: &str) -> Result<Value, Fault> {
        let token = self.token()?;
        judge(&kit::read(|| Request::get(address).bearer(token).limit(LARGEST_ANSWER).timeout(40)).await?)
    }

    async fn post(&self, path: &str, body: Body, seconds: u64) -> Result<Reply, Fault> {
        let request = Request::new(reqwest::Method::POST, format!("{API}{path}")).bearer(self.token()?).body(body);
        Ok(request.limit(LARGEST_ANSWER).timeout(seconds).send().await?)
    }

    // ---- Models ----

    async fn collection(&self, slug: &str) -> Result<Vec<Value>, Fault> {
        let found = self.get(&format!("{API}/collections/{}", sdk::encode_component(slug))).await?;
        let mut models = briefs(kit::array(&found["models"]));
        by_runs(&mut models);
        Ok(models)
    }

    /// The API sorts models by date only, so the most run ones come from the main collections.
    async fn most_run(&self) -> Result<(Vec<Value>, bool), Fault> {
        let parts = kit::fan_out(MAIN.to_vec(), MAIN.len(), |slug| {
            let service = self.clone();
            async move { service.collection(slug).await }
        });
        let (mut all, mut fault): (Vec<Value>, _) = (vec![], None);
        for part in parts.await {
            match part {
                Ok(models) => all.extend(models),
                Err(problem) => fault = Some(problem),
            }
        }
        match fault {
            Some(fault) if all.is_empty() => Err(fault),
            fault => {
                by_runs(&mut all);
                let mut seen = std::collections::BTreeSet::new();
                all.retain(|model| seen.insert(text(model, "id").to_owned()));
                all.truncate(MOST_MODELS);
                Ok((all, fault.is_none()))
            }
        }
    }

    async fn models(&self, ctx: &ExtensionContext, slug: &str) -> Result<Vec<Value>, Fault> {
        self.token()?;
        if let Some(known) = cached(ctx, slug).await {
            return Ok(known);
        }
        let (models, whole) = if slug.is_empty() { self.most_run().await? } else { (self.collection(slug).await?, true) };
        if whole {
            cache(ctx, slug, &models).await;
        }
        Ok(models)
    }

    /// The menu of collections, the main ones first.
    async fn collections(&self, ctx: &ExtensionContext) -> Vec<Value> {
        const NAME: &str = "/collections";
        if let Some(known) = cached(ctx, NAME).await {
            return known;
        }
        let Ok(found) = self.get(&format!("{API}/collections")).await else { return vec![] };
        let all = kit::array(&found["results"]).iter().take(300);
        let mut all: Vec<Value> = all.map(|one| json!({"slug": text(one, "slug"), "name": kit::line(text(one, "name"))})).filter(|one| one["slug"] != "" && one["name"] != "").collect();
        all.sort_by_key(|one| (MAIN.iter().position(|slug| one["slug"] == *slug).unwrap_or(MAIN.len()), text(one, "name").to_lowercase()));
        cache(ctx, NAME, &all).await;
        all
    }

    async fn load_models(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let store = sdk::read_store(ctx, "models").await.unwrap_or_default();
        kit::set(screen, "recent", kit::array(&store["recent"]).to_vec());
        let slug = text(&store, "collection").to_owned();
        kit::set(screen, "slug", slug.as_str());
        let query = text(screen, "query").trim().to_owned();
        if !query.is_empty() {
            let found = self.get(&kit::address(&format!("{API}/search"), &[("query", &query), ("limit", "20")])).await?;
            let models: Vec<Value> = kit::array(&found["models"]).iter().map(|one| one["model"].clone()).collect();
            kit::set(screen, "models", briefs(&models));
            return Ok(());
        }
        if !screen["collections"].is_array() {
            let all = self.collections(ctx).await;
            if !all.is_empty() {
                kit::set(screen, "collections", all);
            }
        }
        let models = self.models(ctx, &slug).await?;
        kit::set(screen, "models", models);
        Ok(())
    }

    // ---- The form ----

    async fn load_form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let model = screen["model"].clone();
        let id = text(&model, "id").to_owned();
        let full = self.get(&format!("{API}/models/{id}")).await?;
        kit::set(screen, "fields", input::fields(&full));
        kit::set(screen, "version", kit::show(&full["latest_version"]["id"]));
        kit::set(screen, "official", full["is_official"] == true);
        let last = sdk::read_store(ctx, "inputs").await.unwrap_or_default()[&id].clone();
        kit::set(screen, "last", last);
        let remembered = sdk::update_store(ctx, "models", move |store| {
            let mut recent = vec![model];
            recent.extend(kit::array(&store["recent"]).iter().filter(|one| one["id"] != id.as_str()).take(RECENT - 1).cloned());
            kit::set(store, "recent", recent);
            Ok(())
        });
        remembered.await?;
        Ok(())
    }

    /// Uploads one file and answers its address.
    async fn upload(&self, name: String, bytes: Vec<u8>) -> Result<String, Fault> {
        let trouble = |why: &str| Fault::titled("The Model Was Not Run", format!("Uploading {} failed. {why}", kit::line(&name)));
        let part = Part::bytes(bytes).file_name(name.clone()).mime_str(media(&name)).map_err(|_| trouble("Its name cannot be used."))?;
        let reply = self.post("/files", Body::Multipart(Form::new().part("content", part)), 180).await.map_err(|fault| trouble(&fault.message))?;
        let answer = judge(&reply).map_err(|fault| Fault { setup: fault.setup, ..trouble(&fault.message) })?;
        tezbar_port_kit::web::safe_link(text(&answer["urls"], "get")).ok_or_else(|| trouble("Replicate did not say where the file is."))
    }

    async fn run(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, fields) = (text(&screen["model"], "id").to_owned(), kit::array(&screen["fields"]).to_vec());
        let mut plan = input::plan(&fields, &payload["formValues"]);
        let errors: Vec<(&str, String)> = plan.errors.iter().map(|(name, error)| (name.as_str(), error.clone())).collect();
        let wrong = (!errors.is_empty()).then(|| kit::invalid(screen, payload, &errors));
        if wrong.is_none() {
            kit::typed(screen, payload);
        }
        // Keys for other services are not kept with the rest of the form.
        for field in fields.iter().filter(|field| field["kind"] == "secret") {
            if let Some(values) = screen["values"].as_object_mut() {
                values.remove(text(field, "name"));
            }
        }
        if let Some(fault) = wrong {
            return Err(fault);
        }
        let mut uploads = vec![];
        for (name, several, paths) in std::mem::take(&mut plan.files) {
            for path in paths {
                let title = files::name(&path);
                let bytes = kit::blocking(move || files::contents(&path, LARGEST_UPLOAD)).await.map_err(|error| Fault::titled("The Model Was Not Run", format!("{}: {error}", kit::line(&title))))?;
                uploads.push((name.clone(), several, title, bytes));
            }
        }
        if uploads.len() > MOST_UPLOADS {
            return Err(Fault::titled("Too Many Files", format!("At most {MOST_UPLOADS} files can be sent with one run.")));
        }
        let mut question = "Replicate charges your account for this run.".to_owned();
        if !uploads.is_empty() {
            let names: Vec<String> = uploads.iter().map(|(_, _, title, bytes)| format!("{} ({})", kit::line(title), kit::bytes(&json!(bytes.len())))).collect();
            question.push_str(&format!(" These files are uploaded to Replicate for it: {}.", names.join(", ")));
        }
        if !kit::confirm(ctx, &format!("Run {id}?"), &question, "Run Model").await? {
            return Ok(After::Redraw);
        }
        for (name, several, title, bytes) in uploads {
            let address = self.upload(title, bytes).await?;
            if several {
                let list = plan.input.entry(name).or_insert_with(|| json!([]));
                if let Some(list) = list.as_array_mut() {
                    list.push(json!(address));
                }
            } else {
                plan.input.insert(name, json!(address));
            }
        }
        let version = text(screen, "version").to_owned();
        // Official models can have a version too, but they run and are billed on their own address.
        let (path, body) = if version.is_empty() || screen["official"] == true { (format!("/models/{id}/predictions"), json!({"input": plan.input})) } else { ("/predictions".to_owned(), json!({"version": version, "input": plan.input})) };
        let reply = self.post(&path, Body::Json(body), 60).await.map_err(|fault| kit::unsure(&fault.message, CHECK))?;
        let begun = prediction(&judge(&reply)?).ok_or_else(|| Fault::titled("Unexpected Answer", format!("Replicate did not name the prediction. {CHECK}")))?;
        let last = Value::Object(plan.last);
        let remembered = sdk::update_store(ctx, "inputs", move |store| {
            kit::set(store, &id, last);
            Ok(())
        });
        // The run has begun, so its page has to open whether or not the form could be remembered.
        let forgotten = remembered.await.is_err();
        Ok(After::Push(json!({"screen": "prediction", "now": begun, "fresh": true, "forgotten": forgotten})))
    }

    // ---- Predictions ----

    async fn prediction(&self, id: &str) -> Result<Value, Fault> {
        prediction(&self.get(&format!("{API}/predictions/{id}")).await?).ok_or_else(|| kit::unreadable(SERVICE))
    }

    /// One page of predictions and the address of the next one.
    async fn page(&self, address: &str) -> Result<(Vec<Value>, String), Fault> {
        let found = self.get(address).await?;
        let rows = found["results"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        // The token goes along, so the next page has to be at the same place.
        let next = Some(text(&found, "next")).filter(|next| next.starts_with(&format!("{API}/predictions?")) && *next != address).unwrap_or_default();
        Ok((rows.iter().filter_map(prediction).collect(), next.to_owned()))
    }

    /// Finishes the page of one prediction: copies its files and makes its pictures.
    async fn settle(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let mut now = screen["now"].clone();
        let (id, raw, folder) = (text(&now, "id").to_owned(), kit::array(&now["raw"]).to_vec(), folder(ctx));
        if self.keep && now["status"] == "succeeded" {
            kit::set(screen, "failed", output::keep(&folder, &id, &raw).await);
        }
        let copies = kit::blocking(move || Ok(output::saved(&folder))).await.unwrap_or_default();
        let mut items = output::merged(&raw, copies.get(&id));
        output::looks(&mut items).await;
        kit::set(&mut now, "items", items);
        kit::set(screen, "now", now);
    }

    async fn load_prediction(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // The answer to a new run is the newest there is.
        if screen["fresh"] != true {
            let now = self.prediction(text(&screen["now"], "id")).await?;
            kit::set(screen, "now", now);
        }
        kit::set(screen, "fresh", false);
        self.settle(ctx, screen).await;
        Ok(())
    }

    async fn watch_prediction(&self, ctx: &ExtensionContext, screen: &mut Value) -> After {
        if !running(&screen["now"]) {
            return After::Stay;
        }
        // Without an answer the last known state stays; the next call asks again.
        let Ok(now) = self.prediction(text(&screen["now"], "id")).await else { return After::Stay };
        let same = ["status", "logs", "raw"].iter().all(|name| now[*name] == screen["now"][*name]);
        if same {
            return After::Stay;
        }
        kit::set(screen, "now", now);
        self.settle(ctx, screen).await;
        After::Redraw
    }

    async fn watch_list(&self, ctx: &ExtensionContext, screen: &Value) -> After {
        let mut rows = kit::shelved(screen).to_vec();
        let ids: Vec<String> = rows.iter().filter(|row| running(row)).take(POLLED).map(|row| text(row, "id").to_owned()).collect();
        let found = kit::fan_out(ids, POLLED, |id| {
            let service = self.clone();
            async move { service.prediction(&id).await.ok() }
        });
        let mut changed = false;
        for now in found.await.into_iter().flatten() {
            if let Some(row) = rows.iter_mut().find(|row| row["id"] == now["id"] && row["status"] != now["status"]) {
                *row = now;
                changed = true;
            }
        }
        if !changed {
            return After::Stay;
        }
        kit::shelve(screen, dressed(ctx, rows).await);
        After::Redraw
    }

    async fn load_list(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (rows, next) = self.page(&format!("{API}/predictions")).await?;
        kit::set(screen, "seen", json!([next]));
        kit::set(screen, "next", next);
        kit::shelve(screen, dressed(ctx, rows).await);
        Ok(())
    }

    // ---- Files ----

    /// A file of a prediction on this computer; it is loaded into `folder` when it is not there.
    async fn on_disk(&self, item: &Value, folder: &Path) -> Result<PathBuf, Fault> {
        let known = text(item, "path");
        if !known.is_empty() {
            return Ok(known.into());
        }
        Ok(output::store(folder, text(item, "stem"), text(item, "url")).await?)
    }

    async fn copy_file(&self, ctx: &ExtensionContext, item: &Value) -> Result<After, Fault> {
        // One file at a time stays here for the clipboard.
        let folder = ctx.paths.data_dir.join("copied");
        if text(item, "path").is_empty() {
            let old = folder.clone();
            let cleared = kit::blocking(move || if old.is_dir() { std::fs::remove_dir_all(&old).map_err(|_| "The last copied file is still in use".into()) } else { Ok(()) });
            cleared.await?;
        }
        let path = self.on_disk(item, &folder).await?;
        let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [path.to_string_lossy()]})).await?;
        ui::checked(reply, "Tezbar could not copy the file")?;
        Ok(After::Said("Copied to the Clipboard".into(), String::new()))
    }

    async fn save_file(&self, item: &Value) -> Result<After, Fault> {
        let known = PathBuf::from(text(item, "path"));
        let place = if known.as_os_str().is_empty() {
            self.on_disk(item, &files::downloads()).await?
        } else {
            let stem = files::safe_stem(text(item, "stem"));
            let ending = known.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "bin".into());
            kit::blocking(move || files::save(&files::downloads(), &stem, &ending, &std::fs::read(&known).map_err(|_| "The saved copy could not be read")?)).await?
        };
        Ok(After::Said("Saved to Downloads".into(), files::name(&place)))
    }
}

// ---- What is kept between calls ----

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("generations")
}

fn fresh(entry: &Value) -> bool {
    kit::int(&entry["at"]).is_some_and(|at| (0..DAY).contains(&(chrono::Utc::now().timestamp() - at)))
}

async fn cached(ctx: &ExtensionContext, name: &str) -> Option<Vec<Value>> {
    let store = sdk::read_store(ctx, "cache").await.ok()?;
    let entry = &store[format!("list:{name}")];
    fresh(entry).then(|| kit::array(&entry["rows"]).to_vec())
}

async fn cache(ctx: &ExtensionContext, name: &str, rows: &[Value]) {
    let (name, entry) = (format!("list:{name}"), json!({"at": chrono::Utc::now().timestamp(), "rows": rows}));
    let written = sdk::update_store(ctx, "cache", move |store| {
        if let Some(all) = store.as_object_mut() {
            all.retain(|_, entry| fresh(entry));
            all.insert(name, entry);
        }
        Ok(())
    });
    // Without the cache the list is asked for again the next time, nothing else.
    let _ = written.await;
}

/// Adds the saved copies and small pictures to the rows of a list.
async fn dressed(ctx: &ExtensionContext, mut rows: Vec<Value>) -> Vec<Value> {
    let folder = folder(ctx);
    let plain = rows.clone();
    let work = kit::blocking(move || {
        let copies = output::saved(&folder);
        for row in &mut rows {
            let items = output::merged(kit::array(&row["raw"]), copies.get(text(row, "id")));
            kit::set(row, "items", items);
        }
        output::thumbnails(&mut rows);
        Ok(rows)
    });
    work.await.unwrap_or(plain)
}

fn media(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

// ---- Texts ----

fn runs(count: i64) -> String {
    match count {
        ..=0 => String::new(),
        1..=999 => format!("{count} runs"),
        1_000..=999_999 => format!("{}K runs", (count + 500) / 1000),
        _ => format!("{:.1}M runs", count as f64 / 1_000_000.0),
    }
}

/// Text in a block of its own, whatever backticks it holds.
fn fenced(raw: &str) -> String {
    let longest = raw.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{raw}\n{fence}")
}

fn state_of(prediction: &Value) -> String {
    let error = text(prediction, "error");
    match text(prediction, "status") {
        "starting" => "Waiting for the model to start…".into(),
        "processing" => "Running…".into(),
        "canceled" | "aborted" => "This prediction was canceled.".into(),
        "failed" if !error.is_empty() => kit::quoted(error),
        "failed" => "This prediction failed.".into(),
        "succeeded" => "The output is no longer there. Replicate deletes it about an hour after a run, and this one was not saved on this computer.".into(),
        _ => "In progress…".into(),
    }
}

fn color(status: &str) -> &'static str {
    match status {
        "starting" => "#d9a514",
        "succeeded" => "#2f9e5b",
        "failed" => "#d64545",
        "canceled" | "aborted" => "#8a8a8a",
        _ => "#3b82f6",
    }
}

/// The page of a prediction.
fn page_of(now: &Value) -> String {
    let logs = if running(now) || now["status"] == "failed" { text(now, "logs") } else { "" };
    let mut parts: Vec<String> = vec![];
    for item in kit::array(&now["items"]) {
        let (kind, look) = (text(item, "kind"), text(item, "look"));
        let link = tezbar_port_kit::web::safe_link(text(item, "url")).unwrap_or_default().replace('(', "%28").replace(')', "%29");
        parts.push(match kind {
            "text" => fenced(&kit::clip(text(item, "text"), 60_000)),
            "image" if !look.is_empty() => format!("![Image]({look})"),
            "image" if link.starts_with("https://") => format!("![Image]({link})"),
            "video" | "audio" if !link.is_empty() => format!("[Play {kind}]({link})"),
            _ if !link.is_empty() => format!("[Open file]({link})"),
            _ => format!("{} saved as {}", output::noun(kind), ui::escape_markdown(&files::name(Path::new(text(item, "path"))))),
        });
    }
    if parts.is_empty() || now["status"] == "failed" {
        parts.insert(0, state_of(now));
    }
    if !logs.is_empty() {
        parts.push(fenced(logs));
    }
    parts.join("\n\n")
}

// ---- Screens ----

fn root(view: &mut View) -> (String, Value) {
    let mut rows = vec![];
    let models = view.action("Run a Model", "push", json!({"screen": "models", "search": kit::REMOTE}));
    rows.push(kit::row("models", "Run a Model", "", "raycast-star", &[], vec![models]));
    let predictions = view.action("View Predictions", "push", json!({"screen": "predictions"}));
    rows.push(kit::row("predictions", "View Predictions", "", "raycast-clock", &[], vec![predictions]));
    for (title, url) in [("Explore Models", format!("{SITE}/explore")), ("Dashboard", SITE.to_owned()), ("Docs", format!("{SITE}/docs"))] {
        let open = view.action("Open in Browser", "open", url);
        rows.push(kit::row(title, title, "", "raycast-globe", &["↗"], vec![open]));
    }
    ("Replicate".into(), ui::node("List", json!({"searchBarPlaceholder": "Search"}), rows))
}

fn model_row(model: &Value, view: &mut View) -> Value {
    let (id, cover, prompt) = (text(model, "id"), text(model, "cover"), text(model, "prompt"));
    let mut actions = vec![
        view.action("Configure Inputs", "push", json!({"screen": "form", "model": model})),
        view.action("Open on Replicate", "open", format!("{SITE}/{id}")),
        kit::copy(view, "Copy Model Name", id, "Copied the name"),
    ];
    if !prompt.is_empty() {
        actions.push(kit::copy(view, "Copy Example Prompt", prompt, "Copied the prompt"));
    }
    let icon = if cover.is_empty() { "raycast-circle" } else { cover };
    let mut row = kit::row(id, id, "", icon, &[&runs(kit::int(&model["runs"]).unwrap_or(0))], actions);
    let mut parts = vec![];
    if !text(model, "image").is_empty() {
        parts.push(format!("![Example]({})", text(model, "image")));
    }
    parts.push(format!("**{}**", ui::escape_markdown(id)));
    parts.push(kit::quoted(text(model, "about")));
    if !prompt.is_empty() {
        parts.push(format!("**Example prompt:** {}", kit::quoted(prompt)));
    }
    let links: Vec<String> = kit::array(&model["links"]).iter().filter_map(|link| Some((link[0].as_str()?, link[1].as_str().filter(|url| !url.is_empty())?))).map(|(title, url)| format!("[{title}]({})", url.replace('(', "%28").replace(')', "%29"))).collect();
    parts.push(links.join("  ·  "));
    parts.retain(|part| !part.is_empty());
    kit::aside(&mut row, &parts.join("\n\n"), vec![]);
    row
}

fn models(screen: &Value, frame: Value, view: &mut View) -> (String, Value) {
    let searching = !text(screen, "query").trim().is_empty();
    let recent = if searching { &[] } else { kit::array(&screen["recent"]) };
    let shown: Vec<&Value> = kit::array(&screen["models"]).iter().filter(|model| !recent.iter().any(|one| one["id"] == model["id"])).collect();
    let mut sections = vec![];
    if !recent.is_empty() {
        let rows = recent.iter().map(|model| model_row(model, view)).collect();
        sections.push(ui::section("Recent", rows));
    }
    let chosen = kit::array(&screen["collections"]).iter().find(|one| one["slug"] == screen["slug"]).map_or("Most Run", |one| text(one, "name"));
    if !shown.is_empty() {
        let rows = shown.into_iter().map(|model| model_row(model, view)).collect();
        sections.push(ui::section(if searching { "Results" } else { chosen }, rows));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No Models Found", "Try other words or another collection.", &[]));
    }
    let mut frame = frame;
    kit::set(&mut frame, "isShowingDetail", true);
    ("Run a Model".into(), ui::node("List", frame, sections))
}

fn form(screen: &Value, view: &mut View) -> (String, Value) {
    let id = text(&screen["model"], "id");
    let actions = vec![view.submit("Run Model", "run", Value::Null), view.action("Open on Replicate", "open", format!("{SITE}/{id}"))];
    let mut fields: Vec<Value> = kit::array(&screen["fields"]).iter().flat_map(|field| input::draw(field, screen)).collect();
    if fields.is_empty() {
        fields.push(kit::describe("Inputs", "This model has no inputs."));
    }
    (id.to_owned(), kit::form(fields, actions))
}

/// What can be done with a prediction, in the list and on its page.
fn actions(now: &Value, view: &mut View) -> Vec<String> {
    let id = text(now, "id");
    let items = kit::array(&now["items"]);
    let mut ids = vec![];
    if let Some((index, file)) = items.iter().filter(|item| item["kind"] != "text").enumerate().next() {
        let (kind, path, url) = (text(file, "kind"), text(file, "path"), text(file, "url"));
        let noun = output::noun(kind);
        let data = json!({"kind": kind, "path": path, "url": url, "stem": format!("{id}-{index}")});
        if !path.is_empty() {
            ids.push(view.action(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, "reveal", path));
        }
        ids.push(view.action(&format!("Copy {noun}"), "copy-file", data.clone()));
        ids.push(view.action(&format!("Save {noun}"), "save-file", data));
        // Another kind of file could be a program, so it is only shown in its folder.
        if !path.is_empty() && kind != "file" {
            ids.push(view.action(&format!("Open {noun}"), "open-file", path));
        } else if path.is_empty() && !url.starts_with("data:") {
            ids.push(view.action(&format!("Open {noun}"), "open", url));
        }
    }
    if let Some(item) = items.iter().find(|item| item["kind"] == "text") {
        ids.push(kit::copy(view, "Copy Output", text(item, "text"), "Copied the output"));
    }
    ids.push(view.action("Open on Replicate", "open", format!("{SITE}/p/{id}")));
    if !text(now, "prompt").is_empty() {
        ids.push(kit::copy(view, "Copy Prompt", text(now, "prompt"), "Copied the prompt"));
    }
    if running(now) {
        ids.push(view.action("Cancel Prediction", "cancel", id));
    }
    ids.push(kit::refresh(view));
    ids
}

fn detail(screen: &Value, view: &mut View) -> (String, Value) {
    let now = &screen["now"];
    let label = |title: &str, value: &str| kit::label("Detail", title, value);
    let id = text(now, "id");
    let copied = kit::array(&now["items"]).iter().any(|item| item["path"].is_string());
    let saved = match kit::int(&screen["failed"]).unwrap_or(0) {
        0 if copied => "On this computer".to_owned(),
        0 => String::new(),
        failed => format!("{} could not be saved", kit::count(usize::try_from(failed).unwrap_or(0), "file")),
    };
    let rows = vec![
        label("Prompt", text(now, "prompt")),
        label("Model", text(now, "model")),
        label("Status", text(now, "status")),
        label("Created", &kit::moment(&now["created"]).map(kit::when).unwrap_or_default()),
        label("Saved", &saved),
        label("Ran for", &kit::number(&now["seconds"]).filter(|s| *s > 0.0).map(|s| format!("{s:.1} s")).unwrap_or_default()),
        label("Note", if screen["forgotten"] == true { "The inputs could not be remembered for the next time." } else { "" }),
        kit::link("Detail", "Prediction", id, &format!("{SITE}/p/{id}")),
    ];
    let actions = actions(now, view);
    let title = Some(text(now, "model")).filter(|title| !title.is_empty()).unwrap_or("Prediction");
    (title.to_owned(), kit::detail(&page_of(now), rows, actions))
}

fn prediction_row(now: &Value, view: &mut View) -> Value {
    let (id, model, prompt, status) = (text(now, "id"), text(now, "model"), text(now, "prompt"), text(now, "status"));
    // The page asks for the prediction again, so only its name goes along.
    let mut ids = vec![view.action("View Prediction", "push", json!({"screen": "prediction", "now": {"id": id}}))];
    ids.extend(actions(now, view));
    let title = [prompt, model, id].into_iter().find(|title| !title.is_empty()).unwrap_or_default();
    let image = kit::array(&now["items"]).iter().find(|item| item["kind"] == "image");
    let address = image.map(|item| kit::picture(&item["url"])).unwrap_or_default();
    let icon = [text(now, "icon"), &address, "raycast-circle"].into_iter().find(|icon| !icon.is_empty()).unwrap_or_default();
    let mut row = kit::row(id, &kit::clip(title, 200), "", icon, &[], ids);
    row["props"]["accessories"] = json!([{"tag": {"value": status, "color": color(status)}}]);
    row["props"]["keywords"] = json!([model, status]);
    let look = Some(text(now, "look")).filter(|look| !look.is_empty()).unwrap_or(&address);
    let words = kit::array(&now["items"]).iter().find(|item| item["kind"] == "text").map(|item| fenced(&kit::clip(text(item, "text"), 600)));
    let shown = match (look, words) {
        ("", Some(words)) => words,
        ("", None) if kit::array(&now["items"]).is_empty() => state_of(now),
        ("", None) => "This output has no preview.".into(),
        (look, _) => format!("![Output]({look})"),
    };
    kit::aside(&mut row, &shown, vec![]);
    row
}

fn predictions(screen: &Value, view: &mut View) -> (String, Value) {
    let rows = kit::shelved(screen);
    let more = !text(screen, "next").is_empty() && rows.len() < MOST_PREDICTIONS;
    let body: Vec<Value> = if rows.is_empty() {
        let explore = view.action("Explore Models", "open", format!("{SITE}/explore"));
        let again = kit::refresh(view);
        vec![ui::empty("List.EmptyView", "No Predictions Found", "Run a model first. Replicate deletes outputs about an hour after a run, so only those saved on this computer stay.", &[explore, again])]
    } else {
        rows.iter().take(MOST_PREDICTIONS).map(|row| prediction_row(row, view)).collect()
    };
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search your prompts", "pagination": {"hasMore": more, "pageSize": 100}});
    ("Predictions".into(), ui::node("List", props, body))
}

impl App for Service {
    fn home(&self) -> Value {
        json!({"screen": "root"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "screen") {
            "models" => self.load_models(ctx, screen).await,
            "form" => self.load_form(ctx, screen).await,
            "prediction" => self.load_prediction(ctx, screen).await,
            "predictions" => self.load_list(ctx, screen).await,
            _ => Ok(()),
        }
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let next = text(screen, "next").to_owned();
        let mut rows = kit::shelved(screen).to_vec();
        if next.is_empty() || rows.len() >= MOST_PREDICTIONS {
            return Ok(());
        }
        let (page, following) = self.page(&next).await?;
        let known: std::collections::BTreeSet<String> = rows.iter().map(|row| text(row, "id").to_owned()).collect();
        rows.extend(page.into_iter().filter(|row| !known.contains(text(row, "id"))));
        // An address that comes again would make the list endless.
        let mut seen = kit::array(&screen["seen"]).to_vec();
        let following = if seen.iter().any(|one| *one == following) { String::new() } else { following };
        seen.push(json!(following));
        kit::set(screen, "seen", seen);
        kit::set(screen, "next", following);
        kit::shelve(screen, dressed(ctx, rows).await);
        Ok(())
    }

    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        if screen["fault"].is_object() {
            return Ok(After::Stay);
        }
        Ok(match text(screen, "screen") {
            "prediction" => self.watch_prediction(ctx, screen).await,
            "predictions" => self.watch_list(ctx, screen).await,
            _ => After::Stay,
        })
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let mut props = kit::searched(screen, "Search Replicate models");
        let all = kit::array(&screen["collections"]).iter().map(|one| (text(one, "slug"), text(one, "name")));
        let menu = view.dropdown("Collection", text(screen, "slug"), "collection", std::iter::once(("", "Most Run")).chain(all));
        kit::set(&mut props, "searchBarAccessory", menu);
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "screen") {
            "models" => {
                let frame = self.frame(screen, view);
                models(screen, frame, view)
            }
            "form" => form(screen, view),
            "prediction" => detail(screen, view),
            "predictions" => predictions(screen, view),
            _ => root(view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let path = data.as_str().unwrap_or_default();
        match verb {
            "collection" => {
                let slug = text(&payload["formValues"], "value").to_owned();
                kit::remember(ctx, "models", "collection", json!(slug)).await?;
                Ok(After::Reload)
            }
            "run" => self.run(ctx, payload, screen).await,
            "cancel" => {
                let reply = self.post(&format!("/predictions/{path}/cancel"), Body::Empty, 30).await.map_err(|fault| kit::unsure(&fault.message, "Refresh to see whether it still runs."))?;
                judge(&reply)?;
                Ok(After::Changed("Prediction Canceled".into(), String::new()))
            }
            "copy-file" => self.copy_file(ctx, &data).await,
            "save-file" => self.save_file(&data).await,
            "open-file" => {
                ui::checked(sdk::open(ctx, path).await?, "No program could open this file")?;
                Ok(After::Stay)
            }
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Service::new(payload), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_kept_short() {
        let model = json!({"owner": "acme", "name": "paint-1.5", "run_count": 1_250_000, "cover_image_url": "https://a.b/c.png", "github_url": "javascript:x", "paper_url": "https://a.b/p",
            "default_example": {"input": {"prompt": " a cat "}, "output": ["https://a.b/out.webp"]}, "latest_version": {"openapi_schema": {}}});
        let kept = brief(&model).unwrap();
        assert_eq!((text(&kept, "id"), text(&kept, "image"), text(&kept, "prompt")), ("acme/paint-1.5", "https://a.b/out.webp", "a cat"));
        assert_eq!((kept["links"][0][1].as_str(), kept["links"][1][1].as_str()), (Some(""), Some("https://a.b/p")));
        assert_eq!(briefs(&[model.clone(), model, json!(null), json!({"owner": "..", "name": "x"}), json!({"owner": "a/b", "name": "x"})]).len(), 1);
        assert_eq!([runs(0), runs(12), runs(1_499), runs(2_340_000)], ["", "12 runs", "1K runs", "2.3M runs"]);
    }

    #[test]
    fn predictions_are_kept_short() {
        let log: String = (0..50).map(|n| format!("{n}%|#|\r")).collect();
        let now = prediction(&json!({"id": "abc1", "status": "processing", "logs": log, "input": {"prompt": 5}, "error": null})).unwrap();
        assert_eq!((text(&now, "logs").lines().count(), text(&now, "logs").lines().last()), (LOG_LINES, Some("49%|#|")));
        assert!(running(&now) && page_of(&now).starts_with("Running…\n\n```\n30%"));
        for bad in [json!(null), json!({"id": "../x"}), json!({"id": ""})] {
            assert_eq!(prediction(&bad), None);
        }
        assert!(!["succeeded", "failed", "canceled", "aborted"].iter().any(|status| running(&json!({"status": status}))));
    }

    #[test]
    fn texts_stay_in_their_block() {
        assert_eq!(fenced("a"), "```\na\n```");
        assert!(fenced("x\n````\n# y").starts_with("`````\n"));
    }

    #[test]
    fn odd_data_can_be_drawn() {
        let service = Service { token: String::new(), keep: true };
        for name in ["root", "models", "form", "prediction", "predictions", ""] {
            for odd in [json!(null), json!([1, null, "x"]), json!({"a": []}), json!("text")] {
                let screen = json!({"screen": name, "session": "odd", "models": odd, "recent": odd, "collections": odd, "fields": odd, "now": odd, "last": odd, "model": odd});
                service.draw(&screen, &mut View::default());
            }
        }
    }
}
