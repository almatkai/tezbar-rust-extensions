//! Imageflow: runs the steps of a workflow file on pictures and other files.
use crate::{
    s3,
    shared::{self, blocking, change_top, int, line, list, push, show, top, Step},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SHRINK: &str = "https://api.tinify.com/shrink";
const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "webp", "avif", "apng"];
const LARGEST: usize = 200 * 1024 * 1024;
const MOST_FILES: usize = 200;

// ---- The workflow file ----

#[derive(Clone, Debug, PartialEq)]
struct Node {
    name: String,
    action: String,
    params: Value,
}

#[derive(Clone, Debug, Default)]
struct Config {
    /// In the order of the file. A workflow may be there without any steps.
    workflows: Vec<(String, Vec<Node>)>,
    services: Value,
}

fn parse(text: &str) -> Result<Config, String> {
    let unreadable = |error: serde_yaml::Error| format!("The workflow file is not valid YAML: {}", line(&error.to_string()));
    let file: serde_yaml::Value = serde_yaml::from_str(text).map_err(unreadable)?;
    let plain = |value: &serde_yaml::Value| serde_json::to_value(value).unwrap_or_default();
    let workflows = file.get("workflows").and_then(serde_yaml::Value::as_mapping).ok_or("The workflow file has no \"workflows\"")?;
    let mut config = Config { workflows: vec![], services: file.get("services").map(plain).unwrap_or_default() };
    for (name, steps) in workflows.iter().take(100) {
        let steps = plain(steps);
        let nodes = list(&steps)
            .iter()
            .take(50)
            .map(|step| {
                let action = show(&step["action"]);
                let name = Some(show(&step["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| action.clone());
                Node { name, action, params: step["params"].clone() }
            })
            .collect();
        config.workflows.push((show(&plain(name)), nodes));
    }
    Ok(config)
}

async fn config(payload: &Value) -> Result<Config, String> {
    let path = PathBuf::from(shared::preference(payload, "workflow"));
    if path.as_os_str().is_empty() {
        return Err("Choose your workflow file in the extension settings.".into());
    }
    blocking(move || {
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if kind != "yaml" && kind != "yml" {
            return Err("The workflow file in the settings has to end in .yaml or .yml".into());
        }
        let size = std::fs::metadata(&path).map_err(|_| "The workflow file from the settings does not exist")?.len();
        if size > 1024 * 1024 {
            return Err("The workflow file in the settings is too large".into());
        }
        parse(&std::fs::read_to_string(&path).map_err(|error| format!("Could not read the workflow file: {error}"))?)
    })
    .await
}

// ---- What goes from step to step ----

#[derive(Clone, Debug, PartialEq)]
enum Item {
    File(PathBuf),
    Link(String),
    Markdown(String),
}

impl Item {
    fn text(&self) -> String {
        match self {
            Self::File(path) => path.to_string_lossy().into_owned(),
            Self::Link(text) | Self::Markdown(text) => text.clone(),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn is_picture(path: &Path) -> bool {
    PICTURES.contains(&extension(path).as_str())
}

fn mime(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "apng" => "image/apng",
        "avif" => "image/avif",
        "jpg" | "jpeg" | "jfif" | "pjpeg" | "pjp" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => return None,
    })
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let info = std::fs::metadata(path).map_err(|_| format!("The file {} does not exist", file_name(path)))?;
    if !info.is_file() || info.len() > LARGEST as u64 {
        return Err(format!("{} is not a file, or is larger than 200 MB", file_name(path)));
    }
    std::fs::read(path).map_err(|error| format!("Could not read {}: {error}", file_name(path)))
}

/// The first name in `folder` that is free, starting with the wanted one.
fn free(folder: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
    let dot = if extension.is_empty() { String::new() } else { format!(".{extension}") };
    (0..1000)
        .map(|number| folder.join(if number == 0 { format!("{stem}{dot}") } else { format!("{stem}_{number}{dot}") }))
        .find(|path| path.symlink_metadata().is_err())
        .ok_or_else(|| "There are too many files with that name in the folder".into())
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Fills in `{uuid}`, `{timestamp}` and the dates. Dates may be written with MM or mm.
fn renamed(pattern: &str, now: chrono::DateTime<chrono::Local>) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let uuid = [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-");
    let (month, day) = (now.format("%Y-%m").to_string(), now.format("%Y-%m-%d").to_string());
    let values = [
        ("{uuid}", uuid),
        ("{timestamp}", now.timestamp_millis().to_string()),
        ("{yyyy}", now.format("%Y").to_string()),
        ("{yyyy_mm}", month.clone()),
        ("{yyyy_MM}", month),
        ("{yyyy_mm_dd}", day.clone()),
        ("{yyyy_MM_dd}", day),
    ];
    Ok(values.iter().fold(pattern.to_owned(), |text, (name, value)| text.replace(name, value)))
}

/// Moves a file to its new name in the same folder. A file that already has the name stays.
fn rename(path: &Path, pattern: &str) -> Result<PathBuf, String> {
    let folder = path.parent().ok_or("Invalid path")?;
    let name = shared::safe_stem(&renamed(pattern, chrono::Local::now())?);
    let kind = path.extension().unwrap_or_default().to_string_lossy().into_owned();
    if stem(path) == name {
        return Ok(path.to_owned());
    }
    let target = free(folder, &name, &kind)?;
    std::fs::rename(path, &target).map_err(|error| format!("Could not rename the file: {error}"))?;
    Ok(target)
}

/// Puts the result in the place of the original, which gets the extension of the result.
fn overwrite(result: &Path, original: &Path) -> Result<PathBuf, String> {
    if result == original {
        return Ok(original.to_owned());
    }
    let failed = |error: std::io::Error| format!("Could not replace the original: {error}");
    let folder = original.parent().ok_or("Invalid path")?;
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    std::io::Write::write_all(&mut temp, &read(result)?).map_err(failed)?;
    let kind = extension(result);
    if kind == extension(original) {
        temp.persist(original).map_err(|error| failed(error.error))?;
        return Ok(original.to_owned());
    }
    let placed = shared::place(temp.into_temp_path(), folder, &stem(original), &kind)?;
    std::fs::remove_file(original).map_err(|error| format!("The new file was saved, but the original could not be removed: {error}"))?;
    Ok(placed)
}

// ---- TinyPNG ----

fn tiny_key(services: &Value) -> Result<String, String> {
    let key = show(&services["tinypng"]["apiKey"]);
    if key.is_empty() || key.starts_with('<') || !key.is_ascii() {
        return Err("Set the apiKey of the tinypng service in the workflow file".into());
    }
    Ok(format!("Basic {}", STANDARD.encode(format!("api:{key}"))))
}

fn tiny_problem(reply: &web::Reply) -> String {
    let said = show(&reply.json().unwrap_or_default()["message"]);
    if said.is_empty() { format!("TinyPNG answered with HTTP {}", reply.status) } else { format!("TinyPNG: {said}") }
}

/// Sends a picture to TinyPNG and returns the address of the compressed one.
async fn shrink(path: &Path, key: &str) -> Result<String, String> {
    if !is_picture(path) {
        return Err(format!("{} is not a picture. Pictures end in {}.", file_name(path), PICTURES.join(", ")));
    }
    let source = path.to_owned();
    let bytes = blocking(move || read(&source)).await?;
    let kind = mime(&extension(path)).unwrap_or("application/octet-stream");
    let request = web::Request::new(reqwest::Method::POST, SHRINK).header("Authorization", key).body(web::Body::Bytes(bytes, kind.into())).timeout(300);
    let reply = request.send().await?;
    if !reply.ok() {
        return Err(tiny_problem(&reply));
    }
    let link = show(&reply.json()?["output"]["url"]);
    // The key goes with the next request, so it has to go to the same service.
    let safe = Url::parse(&link).is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("api.tinify.com"));
    if safe { Ok(link) } else { Err("TinyPNG sent an answer Tezbar could not read".into()) }
}

/// Downloads the compressed picture, changed as `options` say.
async fn result(link: &str, key: &str, options: Option<Value>, target: PathBuf) -> Result<Item, String> {
    let request = match options {
        Some(options) => web::Request::post(link, options),
        None => web::Request::get(link),
    };
    let reply = request.header("Authorization", key).limit(LARGEST).timeout(300).send().await?;
    if !reply.ok() {
        return Err(tiny_problem(&reply));
    }
    if reply.body.is_empty() {
        return Err("TinyPNG sent an empty picture".into());
    }
    blocking(move || {
        std::fs::write(&target, &reply.body).map_err(|error| format!("Could not save the result: {error}"))?;
        Ok(Item::File(target))
    })
    .await
}

// ---- Steps ----

/// What a run knows besides the steps.
struct Work {
    services: Value,
    /// Where results are kept until a step puts them somewhere else.
    folder: PathBuf,
}

impl Work {
    fn target(&self, original: &Path, extension: &str) -> Result<PathBuf, String> {
        free(&self.folder, &shared::safe_stem(&stem(original)), extension)
    }

    async fn step(&self, ctx: &ExtensionContext, node: &Node, input: Item, original: &mut PathBuf) -> Result<Item, String> {
        let param = |name: &str| show(&node.params[name]);
        let file = || match &input {
            Item::File(path) => Ok(path.clone()),
            other => Err(format!("This step needs a file, but the step before gave {}", line(&other.text()))),
        };
        match node.action.as_str() {
            "compress" => {
                let (path, key) = (file()?, tiny_key(&self.services)?);
                let link = shrink(&path, &key).await?;
                if param("output_type") == "url" {
                    return Ok(Item::Link(link));
                }
                result(&link, &key, None, self.target(&path, &extension(&path))?).await
            }
            "resize" => {
                let (path, key) = (file()?, tiny_key(&self.services)?);
                let mut options = json!({"method": param("type")});
                for side in ["width", "height"] {
                    if let Some(size) = int(&node.params[side]) {
                        options[side] = json!(size);
                    }
                }
                let link = shrink(&path, &key).await?;
                result(&link, &key, Some(json!({"resize": options})), self.target(&path, &extension(&path))?).await
            }
            "convert" => {
                let (path, key) = (file()?, tiny_key(&self.services)?);
                let format = param("format").trim_start_matches('.').to_lowercase();
                let kind = mime(&format).ok_or("Set the format of the convert step to avif, webp, jpeg or png")?;
                let link = shrink(&path, &key).await?;
                result(&link, &key, Some(json!({"convert": {"type": kind}})), self.target(original, &format)?).await
            }
            "overwrite" => {
                let (path, old) = (file()?, original.clone());
                let new = blocking(move || overwrite(&path, &old)).await?;
                original.clone_from(&new);
                Ok(Item::File(new))
            }
            "rename" => {
                let (path, pattern) = (file()?, param("to"));
                if pattern.is_empty() {
                    return Ok(input);
                }
                let was_original = path == *original;
                let new = blocking(move || rename(&path, &pattern)).await?;
                if was_original {
                    original.clone_from(&new);
                }
                Ok(Item::File(new))
            }
            "upload" => {
                let path = file()?;
                let service = &self.services["s3"];
                let server = s3::Server {
                    endpoint: show(&service["endpoint"]),
                    region: show(&service["region"]),
                    key_id: show(&service["access_key_id"]),
                    secret: show(&service["secret_access_key"]),
                };
                let key = [param("root").trim_matches('/').to_owned(), file_name(&path)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/");
                let kind = mime(&extension(&path)).unwrap_or("application/octet-stream");
                let source = path.clone();
                let bytes = blocking(move || read(&source)).await?;
                let bucket = param("bucket");
                s3::put(&server, &bucket, &key, kind, bytes).await?;
                let cdn = param("cdn");
                let base = if cdn.is_empty() { format!("https://{bucket}.s3.{}.amazonaws.com", server.region) } else { cdn.trim_end_matches('/').to_owned() };
                Ok(Item::Link(format!("{base}/{}", s3::encode(&key))))
            }
            "clipboard" => {
                let reply = match &input {
                    Item::File(path) => ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?,
                    other => sdk::copy(ctx, &other.text()).await?,
                };
                ui::checked(reply, "Tezbar could not write to the clipboard")?;
                Ok(input)
            }
            "tomarkdown" => Ok(Item::Markdown(match &input {
                Item::File(path) => format!("![{}]({})", file_name(path), s3::encode(&path.to_string_lossy().replace('\\', "/")).replacen("%3A", ":", 1)),
                Item::Link(link) => format!("![image]({link})"),
                Item::Markdown(_) => return Ok(input),
            })),
            other => Err(format!("There is no action called \"{}\"", line(other))),
        }
    }
}

// ---- Runs ----

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Waiting,
    Running,
    Done,
    Failed,
}

struct Progress {
    name: String,
    steps: Vec<(String, Status, String)>,
}

#[derive(Default)]
struct Run {
    files: Vec<Progress>,
    finished: bool,
    /// Grows with every change, to know whether the screen is up to date.
    changes: u64,
    last: Option<Item>,
}

type Shared = Arc<Mutex<Run>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runs() -> MutexGuard<'static, HashMap<u64, Shared>> {
    static RUNS: LazyLock<Mutex<HashMap<u64, Shared>>> = LazyLock::new(Mutex::default);
    lock(&RUNS)
}

/// Results of earlier days are of no use any more.
fn clean(folder: &Path) {
    let old = |entry: &std::fs::DirEntry| entry.metadata().and_then(|info| info.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(24 * 3600));
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten().filter(old) {
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

fn start(ctx: &ExtensionContext, config: &Config, nodes: Vec<Node>, files: Vec<PathBuf>) -> Result<u64, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let steps = || nodes.iter().map(|node| (node.name.clone(), Status::Waiting, String::new())).collect();
    let files_shown = files.iter().map(|file| Progress { name: file_name(file), steps: steps() }).collect();
    let run: Shared = Arc::new(Mutex::new(Run { files: files_shown, ..Run::default() }));
    let folder = ctx.paths.data_dir.join("results");
    let work = Work { services: config.services.clone(), folder: folder.join(format!("{}-{id}", chrono::Utc::now().timestamp_millis())) };
    let (context, shown) = (ctx.clone(), run.clone());
    ctx.spawn(async move {
        let update = |change: &dyn Fn(&mut Run)| {
            {
                let mut run = lock(&shown);
                change(&mut run);
                run.changes += 1;
            }
            let _ = context.invalidate();
        };
        let place = work.folder.clone();
        let ready = blocking(move || {
            clean(&folder);
            std::fs::create_dir_all(&place).map_err(|error| format!("Could not create a folder for the results: {error}"))
        })
        .await;
        'files: for (number, file) in files.iter().enumerate() {
            let (mut item, mut original) = (Item::File(file.clone()), file.clone());
            for (index, node) in nodes.iter().enumerate() {
                let set = |status: Status, text: &str| {
                    update(&|run: &mut Run| {
                        if let Some(step) = run.files.get_mut(number).and_then(|file| file.steps.get_mut(index)) {
                            (step.1, step.2) = (status, text.to_owned());
                        }
                    });
                };
                set(Status::Running, "");
                let outcome = match &ready {
                    Ok(()) => work.step(&context, node, item.clone(), &mut original).await,
                    Err(reason) => Err(reason.clone()),
                };
                match outcome {
                    Ok(output) => {
                        set(Status::Done, &output.text());
                        item = output;
                    }
                    Err(reason) => {
                        set(Status::Failed, &reason);
                        // What went wrong once would most likely go wrong for the other files too.
                        break 'files;
                    }
                }
            }
            let last = item.clone();
            update(&|run: &mut Run| run.last = Some(last.clone()));
        }
        update(&|run: &mut Run| run.finished = true);
    })?;
    runs().insert(id, run);
    Ok(id)
}

// ---- Input ----

async fn selected(ctx: &ExtensionContext) -> Vec<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
    let one = reply.as_str().map(PathBuf::from);
    let paths: Vec<PathBuf> = one.into_iter().chain(list(&reply).iter().filter_map(Value::as_str).map(PathBuf::from)).filter(|path| path.is_absolute()).take(MOST_FILES).collect();
    blocking(move || Ok(paths.into_iter().filter(|path| path.is_file()).collect())).await.unwrap_or_default()
}

/// The pictures selected in the file manager, or else the one on the clipboard.
async fn pictures(ctx: &ExtensionContext) -> Result<Vec<PathBuf>, String> {
    let found: Vec<PathBuf> = selected(ctx).await.into_iter().filter(|path| is_picture(path)).collect();
    if !found.is_empty() {
        return Ok(found);
    }
    let content = ctx.host("host.clipboard.read", json!({"format": "content"})).await.unwrap_or_default();
    if content["text"].as_str().is_some_and(|text| text.trim_start().starts_with("http")) {
        return Err("The clipboard holds a web address. Pictures from the web are not supported yet.".into());
    }
    let picture = if content["hasFiles"] == true { Value::Null } else { ctx.host("host.clipboard.read", json!({"format": "image"})).await.unwrap_or_default() };
    let Some(bytes) = picture["data"].as_str().and_then(|data| STANDARD.decode(data).ok()).filter(|bytes| !bytes.is_empty()) else {
        let folder = if cfg!(windows) { "Explorer" } else { "Finder" };
        return Err(format!("Select pictures in {folder}, or copy a picture. Supported are {}.", PICTURES.join(", ")));
    };
    let folder = ctx.paths.data_dir.join("results").join(format!("clipboard-{}", chrono::Utc::now().timestamp_millis()));
    blocking(move || {
        let path = folder.join("clipboard.png");
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, bytes)).map_err(|error| format!("Could not save the picture from the clipboard: {error}"))?;
        Ok(vec![path])
    })
    .await
}

/// What a workflow does that cannot be taken back, in words. Empty when there is nothing.
fn consequences(nodes: &[Node], services: &Value) -> String {
    let mut out = vec![];
    let does = |action: &str| nodes.iter().position(|node| node.action == action);
    if does("overwrite").is_some() {
        out.push("The original files are replaced.".to_owned());
    }
    let first_new = nodes.iter().position(|node| matches!(node.action.as_str(), "resize" | "compress" | "convert"));
    if does("rename").is_some_and(|at| first_new.is_none_or(|new| at < new)) {
        out.push("The original files are renamed.".into());
    }
    if let Some(node) = does("upload").and_then(|at| nodes.get(at)) {
        let host = Url::parse(&show(&services["s3"]["endpoint"])).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| "Amazon S3".into());
        out.push(format!("The results are uploaded to \"{}\" on {host}.", show(&node.params["bucket"])));
    }
    out.join(" ")
}

// ---- Screens ----

fn message(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Try Again", "refresh", Value::Null)];
    if reason.contains("workflow") || reason.contains("settings") {
        actions.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let root = shared::detail(&format!("## {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(reason)), vec![], &actions);
    shared::finish(state, view, "Imageflow", root)
}

impl Run {
    fn failed(&self) -> bool {
        self.files.iter().flat_map(|file| &file.steps).any(|step| step.1 == Status::Failed)
    }
}

/// Whether a run is over and did not work, or is not known any more.
fn failed(id: u64) -> bool {
    let run = runs().get(&id).cloned();
    run.is_none_or(|run| {
        let run = lock(&run);
        run.finished && run.failed()
    })
}

fn report(run: &Run) -> String {
    let head = match (run.finished, run.failed()) {
        (_, true) => "## A step failed 🚨",
        (true, false) => "## All steps are done 🎉",
        (false, false) => "## Working on it …",
    };
    let mut lines = vec![head.to_owned()];
    for file in &run.files {
        lines.push(format!("\n### {}\n", ui::escape_markdown(&line(&file.name))));
        for (name, status, text) in &file.steps {
            let sign = match status {
                Status::Waiting => "☑️",
                Status::Running => "⏳",
                Status::Done => "✅",
                Status::Failed => "🚨",
            };
            lines.push(format!("- {sign} {}", ui::escape_markdown(name)));
            if !text.is_empty() {
                lines.push(format!("  - {}", ui::escape_markdown(&ui::clean_line(text, 1000))));
            }
        }
    }
    lines.join("\n")
}

fn draw_run(state: &mut Value, id: u64) -> Value {
    let Some(run) = runs().get(&id).cloned() else {
        return message(state, "This run is over", "Start the workflow again to see its steps.");
    };
    let run = lock(&run);
    let mut view = ui::View::default();
    let mut actions = vec![];
    if run.finished && run.failed() {
        actions.push(view.action("Try Again", "refresh", Value::Null));
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    if let Some(item) = run.last.as_ref().filter(|_| run.finished) {
        actions.push(view.action("Copy Result", "copy", item.text()));
        if let Item::File(path) = item {
            actions.push(view.action("Show in Folder", "reveal", json!(path)));
        }
    }
    change_top(state, &json!({"drawn": run.changes}));
    shared::finish(state, view, "Imageflow", shared::detail(&report(&run), vec![], &actions))
}

/// Asks where that is needed, starts the workflow and shows how it goes.
async fn launch(ctx: &ExtensionContext, state: &mut Value, config: &Config, name: &str, files: Vec<PathBuf>) -> CoreResult {
    let title = "The workflow did not start";
    let Some((_, nodes)) = config.workflows.iter().find(|(known, _)| known == name) else {
        return Ok(message(state, title, &format!("The workflow file has no workflow called \"{name}\".")));
    };
    if nodes.is_empty() {
        return Ok(message(state, title, &format!("The workflow \"{name}\" has no steps yet.")));
    }
    let consequences = consequences(nodes, &config.services);
    if !consequences.is_empty() {
        let question = format!("Run \"{name}\" on {}?", shared::count(files.len(), "file"));
        if !shared::confirm(ctx, &question, &consequences, "Run").await? {
            return Ok(message(state, title, "It was cancelled, and nothing was changed."));
        }
    }
    let id = start(ctx, config, nodes.clone(), files)?;
    change_top(state, &json!({"run": id}));
    // Short workflows are over before the first drawing.
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if runs().get(&id).is_none_or(|run| lock(run).finished) {
            break;
        }
    }
    Ok(draw_run(state, id))
}

fn draw_choice(state: &mut Value, config: &Config, file: &Path) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = config
        .workflows
        .iter()
        .enumerate()
        .map(|(index, (name, nodes))| {
            let run = view.action("Run Workflow", "run", json!({"workflow": name, "file": file}));
            shared::row(&index.to_string(), name, "", "", &[shared::count(nodes.len(), "step")], &[run, refresh.clone()])
        })
        .collect();
    if rows.is_empty() {
        return message(state, "No workflows", "The workflow file has no workflows yet.");
    }
    let heading = format!("Run on {}", line(&file_name(file)));
    shared::finish(state, view, "Process with Specific Workflow", ui::node("List", json!({"searchBarPlaceholder": "Search workflows"}), vec![ui::section(&heading, rows)]))
}

async fn begin(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let config = match config(payload).await {
        Ok(config) => config,
        Err(reason) => return Ok(message(state, "The workflow file could not be used", &reason)),
    };
    let files = if command == "process-image" { pictures(ctx).await } else { Ok(selected(ctx).await) };
    let files = match files {
        Ok(files) if files.is_empty() => {
            let folder = if cfg!(windows) { "Explorer" } else { "Finder" };
            return Ok(message(state, "No files found", &format!("Select a file in {folder} and try again.")));
        }
        Ok(files) => files,
        Err(reason) => return Ok(message(state, "No pictures found", &reason)),
    };
    match command {
        "process-image" => launch(ctx, state, &config, "default", files).await,
        "process-file" => launch(ctx, state, &config, "file", files).await,
        _ => Ok(draw_choice(state, &config, files.first().map(PathBuf::as_path).unwrap_or(Path::new("")))),
    }
}

/// Runs the workflow that was picked from the list.
async fn run_chosen(ctx: &ExtensionContext, payload: &Value, state: &mut Value, picked: &Value) -> CoreResult {
    match config(payload).await {
        Ok(config) => launch(ctx, state, &config, ui::text(picked, "workflow"), vec![PathBuf::from(ui::text(picked, "file"))]).await,
        Err(reason) => Ok(message(state, "The workflow file could not be used", &reason)),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let shown = top(state);
    let run = shown["run"].as_u64();
    if op == "extension:refresh-session" {
        let changes = run.and_then(|id| runs().get(&id).cloned()).map(|run| lock(&run).changes);
        return Ok(match (run, changes) {
            (Some(id), Some(changes)) if shown["drawn"] != changes => draw_run(state, id),
            _ => sdk::unchanged(),
        });
    }
    if op == "extension:dispose-session" {
        for screen in list(&state["nav"]) {
            screen["run"].as_u64().and_then(|id| runs().remove(&id));
        }
        return Ok(sdk::unchanged());
    }
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => Ok(reply),
        // Showing a workflow again must not run it again: only opening the command and Try Again
        // may start one.
        Step::Show { fresh } => match top(state)["run"].as_u64() {
            Some(id) if op != "extension:run-command" && !(fresh && failed(id)) => Ok(draw_run(state, id)),
            None if op != "extension:run-command" && !fresh && command != "process-all" => Ok(sdk::unchanged()),
            old => {
                if let Some(id) = old {
                    runs().remove(&id);
                }
                let screen = top(state);
                change_top(state, &json!({"run": null}));
                if screen["workflow"].is_string() {
                    run_chosen(ctx, payload, state, &screen).await
                } else {
                    begin(ctx, command, payload, state).await
                }
            }
        },
        Step::Verb(verb, data) if verb == "reveal" => {
            shared::reveal(ctx, Path::new(data.as_str().unwrap_or_default())).await?;
            Ok(sdk::unchanged())
        }
        Step::Verb(_, data) => {
            push(state, data.clone());
            run_chosen(ctx, payload, state, &data).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn node(action: &str) -> Node {
        Node { name: action.into(), action: action.into(), params: json!({"bucket": "pics"}) }
    }

    #[test]
    fn a_workflow_file_is_read_in_its_order() {
        let config = parse("workflows:\n  zeta:\n    - name: Größe\n      action: resize\n      params: {type: cover, width: 1200}\n    - action: clipboard\n  alpha:\nservices:\n  s3: {region: auto}\n").unwrap();
        assert_eq!(config.workflows.iter().map(|(name, nodes)| (name.as_str(), nodes.len())).collect::<Vec<_>>(), [("zeta", 2), ("alpha", 0)]);
        assert_eq!(config.workflows[0].1[0], Node { name: "Größe".into(), action: "resize".into(), params: json!({"type": "cover", "width": 1200}) });
        assert_eq!((config.workflows[0].1[1].name.as_str(), &config.services["s3"]["region"]), ("clipboard", &json!("auto")));
        for bad in ["", "a: b", "workflows: 3", "workflows: [", "\t"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(parse("workflows: {a: text, b: [1, null]}").unwrap().workflows[1].1.len(), 2);
    }

    #[test]
    fn names_are_filled_in() {
        let now = chrono::Local.with_ymd_and_hms(2026, 3, 9, 12, 0, 0).unwrap();
        assert_eq!(renamed("{yyyy}/{yyyy_mm}/{yyyy_MM_dd} {other} ж", now).unwrap(), "2026/2026-03/2026-03-09 {other} ж");
        let (one, two) = (renamed("{uuid}", now).unwrap(), renamed("{uuid}", now).unwrap());
        assert!(one != two && one.len() == 36 && one.as_bytes()[14] == b'4', "{one}");
    }

    #[test]
    fn files_are_never_lost() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let (one, two) = (file("one.png", "1"), file("two.png", "2"));
        let first = rename(&one, "фото").unwrap();
        let second = rename(&two, "фото").unwrap();
        assert_eq!((file_name(&first), file_name(&second)), ("фото.png".into(), "фото_1.png".into()));
        assert_eq!(rename(&first, "фото").unwrap(), first);
        assert_eq!(rename(&first, "../up").unwrap().parent(), Some(dir.path()));

        let (original, other) = (file("a.png", "old"), file("a.webp", "other"));
        let results = tempfile::tempdir().unwrap();
        let new = |kind: &str| {
            let path = results.path().join(format!("x.{kind}"));
            std::fs::write(&path, "new").unwrap();
            path
        };
        assert_eq!(overwrite(&new("png"), &original).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "new");
        let placed = overwrite(&new("webp"), &original).unwrap();
        assert_eq!((file_name(&placed), original.exists()), ("a_1.webp".into(), false));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
    }

    #[test]
    fn what_cannot_be_undone_is_named() {
        let services = json!({"s3": {"endpoint": "https://id.r2.cloudflarestorage.com"}});
        assert_eq!(consequences(&[node("resize"), node("rename"), node("clipboard")], &services), "");
        assert_eq!(consequences(&[node("rename"), node("upload")], &services), "The original files are renamed. The results are uploaded to \"pics\" on id.r2.cloudflarestorage.com.");
        assert!(consequences(&[node("convert"), node("overwrite")], &json!(null)).contains("replaced"));
    }

    #[test]
    fn a_report_names_every_step() {
        let steps = vec![("Resize".into(), Status::Done, "C:\\a_b.png".into()), ("Send*".into(), Status::Failed, "No".into())];
        let run = Run { files: vec![Progress { name: "ф.png".into(), steps }], finished: true, ..Run::default() };
        let text = report(&run);
        assert!(text.starts_with("## A step failed") && text.contains("- ✅ Resize\n  - C:\\\\a\\_b\\.png\n- 🚨 Send\\*\n  - No"), "{text}");
    }

    #[test]
    fn the_sample_key_is_not_sent() {
        assert!(tiny_key(&json!({"tinypng": {"apiKey": "<YOUR_KEY>"}})).is_err() && tiny_key(&json!(null)).is_err());
        assert_eq!(tiny_key(&json!({"tinypng": {"apiKey": "k"}})).unwrap(), "Basic YXBpOms=");
    }
}
