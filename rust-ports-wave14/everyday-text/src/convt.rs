//! Convt: converts files with the Convt app installed on this computer.
mod cli;

use crate::shared;
use cli::{Event, Inspection, Options};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::watch;

const DOWNLOAD: &str = "https://convt.app/download";
const HELP: &str = "https://github.com/opencoredev/convt#engines";
const BREW: &str = "brew tap opencoredev/convt https://github.com/opencoredev/convt && brew install --cask convt";
const OPTIONS: [&str; 5] = ["folder", "quality", "maxSize", "pages", "dpi"];

enum Status {
    Waiting,
    Running(Option<u8>),
    Done(Vec<String>),
    Failed(String),
    Cancelled,
}

struct Job {
    files: Vec<String>,
    target: String,
    status: Mutex<Vec<Status>>,
    stop: watch::Sender<bool>,
}

impl Job {
    fn status(&self) -> MutexGuard<'_, Vec<Status>> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finished(&self) -> bool {
        !self.status().iter().any(|s| matches!(s, Status::Waiting | Status::Running(_)))
    }

    /// Whether the view has to change.
    fn report(&self, index: usize, event: Event) -> bool {
        let mut all = self.status();
        let Some(slot) = all.get_mut(index) else { return false };
        let next = match event {
            Event::Started => Status::Running(None),
            Event::Progress(percent) => {
                if matches!(slot, Status::Running(old) if *old == percent) {
                    return false;
                }
                Status::Running(percent)
            }
            Event::Done(outputs) => Status::Done(outputs),
            Event::Failed(reason) => Status::Failed(reason),
            Event::Cancelled => Status::Cancelled,
        };
        *slot = next;
        true
    }
}

/// The conversion of each open command. The session's task scope owns the work itself.
fn jobs() -> MutexGuard<'static, HashMap<String, Arc<Job>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

async fn work(ctx: ExtensionContext, job: Arc<Job>, program: PathBuf, arguments: Vec<String>) {
    let report = |index, event| {
        if job.report(index, event) {
            let _ = ctx.invalidate();
        }
    };
    let ending = cli::convert(&program, &arguments, job.stop.subscribe(), report).await;
    for status in job.status().iter_mut().filter(|s| matches!(s, Status::Waiting | Status::Running(_))) {
        *status = match &ending {
            Ok(None) => Status::Cancelled,
            Ok(Some(reason)) | Err(reason) => Status::Failed(reason.clone()),
        };
    }
    let _ = ctx.invalidate();
}

fn name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_owned(), |name| name.to_string_lossy().into_owned())
}

fn job_view(state: &mut Value, job: &Job) -> Value {
    let finished = job.finished();
    let status = job.status();
    let mut view = ui::View::default();
    let main = if finished {
        view.action("Convert More", "form", Value::Null)
    } else {
        view.action("Cancel Conversion", "cancel", Value::Null)
    };
    let outputs: Vec<&str> = status
        .iter()
        .flat_map(|s| if let Status::Done(outputs) = s { outputs.as_slice() } else { &[] })
        .map(String::as_str)
        .collect();
    let (mut done, mut rest) = (vec![], vec![]);
    for (index, (file, status)) in job.files.iter().zip(status.iter()).enumerate() {
        let id = format!("file-{index}");
        let (text, accessory) = match status {
            Status::Done(paths) => {
                for (part, path) in paths.iter().enumerate() {
                    let folder = Path::new(path).parent().unwrap_or(Path::new("")).to_string_lossy();
                    let mut ids = vec![
                        view.action("Show in Folder", "reveal", path.as_str()),
                        view.action("Open File", "open", path.as_str()),
                        view.action("Copy File", "copy-file", path.as_str()),
                        view.action("Copy Path", "copy", path.as_str()),
                    ];
                    if outputs.len() > 1 {
                        ids.push(view.action("Copy All Paths", "copy-all", Value::Null));
                    }
                    ids.push(main.clone());
                    let from = format!("from {}", name(file));
                    done.push(ui::list_item(&format!("{id}-{part}"), &name(path), &folder, Some(&from), ids));
                }
                continue;
            }
            Status::Failed(reason) => {
                let ids = vec![
                    view.action("Show Error", "error", index as u64),
                    view.action("Copy Error", "copy", reason.as_str()),
                    main.clone(),
                    view.action("Convt Help", "link", HELP),
                ];
                rest.push(ui::list_item(&id, &name(file), &ui::clean_line(reason, 300), Some("Failed"), ids));
                continue;
            }
            Status::Waiting => ("Waiting", String::new()),
            Status::Running(percent) => ("Converting", percent.map(|p| format!("{p}%")).unwrap_or_default()),
            Status::Cancelled => ("Cancelled", String::new()),
        };
        rest.push(ui::list_item(&id, &name(file), text, Some(&accessory), vec![main.clone()]));
    }
    let title = format!("{} to {}", if finished { "Not Converted" } else { "Converting" }, job.target.to_uppercase());
    let children = [("Converted", done), (title.as_str(), rest)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| ui::section(title, rows))
        .collect();
    drop(status);
    let mut props = json!({"isLoading": !finished, "searchBarPlaceholder": "Filter files"});
    if finished {
        props["backActionId"] = json!(view.callback("form", Value::Null));
    }
    view.finish(state, "Convert Files", ui::node("List", props, children))
}

fn error_view(state: &mut Value, job: &Job, index: usize) -> Option<Value> {
    let reason = match job.status().get(index)? {
        Status::Failed(reason) => reason.clone(),
        _ => return None,
    };
    let mut view = ui::View::default();
    let ids = [
        view.action("Copy Error", "copy", reason.as_str()),
        view.action("Back to Results", "results", Value::Null),
        view.action("Convt Help", "link", HELP),
    ];
    let back = view.callback("results", Value::Null);
    let text = format!("# {} was not converted\n\n{}", ui::escape_markdown(&name(job.files.get(index)?)), ui::escape_markdown(&reason));
    let root = ui::node("Detail", json!({"markdown": text, "actionIds": ids, "backActionId": back}), vec![]);
    Some(view.finish(state, "Conversion Error", root))
}

fn missing(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let mut ids = vec![
        view.action("Download Convt", "link", DOWNLOAD),
        view.action("Check Again", "form", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let mut text = format!(
        "# Convt is needed\n\n{}\n\nThis extension converts files with the Convt app, on this computer. Install the app, which includes its command-line program, and choose Check Again.\n\nIf it is installed in another place, set **Convt CLI Path** in the settings of this extension.\n\nConvt itself needs a trial or a licence.",
        ui::escape_markdown(reason)
    );
    if cfg!(target_os = "macos") {
        text.push_str(&format!("\n\nHomebrew can install it too:\n\n```\n{BREW}\n```"));
        ids.push(view.action("Copy Install Command", "copy", BREW));
    }
    view.finish(state, "Convert Files", ui::node("Detail", json!({"markdown": text, "actionIds": ids}), vec![]))
}

/// Checks the chosen files and finds out what they can become.
async fn choose(program: &Path, files: Vec<String>, state: &mut Value) {
    let mut chosen: Vec<String> = vec![];
    for file in files {
        if !chosen.contains(&file) {
            chosen.push(file);
        }
    }
    state["files"] = json!(chosen);
    (state["inspection"], state["problem"]) = (Value::Null, Value::Null);
    if chosen.is_empty() {
        return;
    }
    let checked = async {
        check(&chosen).await?;
        let found = cli::inspect(program, &chosen).await?;
        if found.unknown {
            return Err("Convt does not know every file type here".to_owned());
        }
        if found.targets.is_empty() {
            return Err("These files have no output format in common. Convt may also need another engine for them.".into());
        }
        Ok(found)
    };
    match checked.await {
        Ok(found) => {
            if !found.targets.iter().any(|format| state["target"] == format.id.as_str()) {
                state["target"] = json!(found.suggested.first().unwrap_or(&found.targets[0].id));
            }
            state["inspection"] = json!(found);
        }
        Err(reason) => state["problem"] = json!(ui::clean_line(&reason, 500)),
    }
}

async fn check(files: &[String]) -> Result<(), String> {
    if files.is_empty() {
        return Err("Choose at least one file".into());
    }
    // Windows limits a command line to 32,767 characters.
    if files.iter().map(|file| file.encode_utf16().count() + 3).sum::<usize>() > 28_000 {
        return Err("These are too many files for one conversion. Choose fewer.".into());
    }
    for file in files {
        if !Path::new(file).is_absolute() || !tokio::fs::metadata(file).await.is_ok_and(|info| info.is_file()) {
            return Err(format!("{} is not a file or can no longer be found", name(file)));
        }
    }
    Ok(())
}

/// Which options fit the chosen files and format: quality, size, pages, DPI.
fn offered(state: &Value, inspection: &Inspection) -> [bool; 4] {
    let target = inspection.targets.iter().find(|format| state["target"] == format.id.as_str());
    let category = target.map(|format| format.category.to_lowercase()).unwrap_or_default();
    let files = shared::strings(&state["files"]);
    let has = |kind: &str| files.iter().any(|file| cli::extension(file) == kind);
    let image = category == "image";
    [image || category == "video", image, image && has("pdf"), image && (has("pdf") || has("svg"))]
}

fn inspection(state: &Value) -> Inspection {
    serde_json::from_value(state["inspection"].clone()).unwrap_or_default()
}

fn targets(state: &Value, inspection: &Inspection) -> Vec<Value> {
    if inspection.targets.is_empty() {
        let title = if state["files"].as_array().is_none_or(Vec::is_empty) { "Choose files first" } else { "None available" };
        return shared::options("Form.Dropdown.Item", [("", title)].into_iter());
    }
    let mut groups: Vec<(String, Vec<&cli::Format>)> = vec![("Suggested".into(), vec![])];
    for id in &inspection.suggested {
        groups[0].1.extend(inspection.targets.iter().find(|format| format.id == *id));
    }
    for format in inspection.targets.iter().filter(|format| !inspection.suggested.contains(&format.id)) {
        let mut letters = format.category.chars();
        let category = letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default();
        match groups.last_mut() {
            Some((title, formats)) if *title == category => formats.push(format),
            _ => groups.push((category, vec![format])),
        }
    }
    let section = |(title, formats): (String, Vec<&cli::Format>)| {
        let items = formats.into_iter().map(|format| {
            let ending = format.extensions.first().unwrap_or(&format.id);
            ui::node("Form.Dropdown.Item", json!({"value": format.id, "title": format!("{} (.{ending})", format.name)}), vec![])
        });
        ui::node("Form.Dropdown.Section", json!({"title": title}), items.collect())
    };
    groups.into_iter().filter(|(_, formats)| !formats.is_empty()).map(section).collect()
}

fn form(state: &mut Value) -> Value {
    let found = inspection(state);
    let mut view = ui::View::default();
    let mut ids = vec![view.submit("Convert Files", "convert", Value::Null)];
    ids.push(view.action(if cfg!(target_os = "macos") { "Use Finder Selection" } else { "Use File Explorer Selection" }, "selection", Value::Null));
    ids.push(view.action("Open Settings", "settings", Value::Null));
    ids.push(view.action("Convt Help", "link", HELP));
    let mut files = json!({
        "id": "files", "title": "Files", "value": state["files"], "allowMultipleSelection": true,
        "actionId": view.callback("files", Value::Null),
    });
    if let Some(problem) = state["problem"].as_str() {
        files["error"] = json!(problem);
    }
    let mut children = vec![
        shared::description("", "Files are converted on this computer. The originals stay, and new files never replace old ones."),
        ui::node("Form.FilePicker", files, vec![]),
    ];
    if !found.kinds.is_empty() {
        let kinds: Vec<_> = found.kinds.iter().map(|(kind, count)| format!("{kind}: {}", shared::plural(*count, "file"))).collect();
        children.push(shared::description("Detected Types", &kinds.join(", ")));
    }
    let changed = view.callback("target", Value::Null);
    let target = if found.targets.is_empty() { json!("") } else { state["target"].clone() };
    children.push(ui::node(
        "Form.Dropdown",
        json!({"id": "target", "title": "Output Format", "value": target, "actionId": changed}),
        targets(state, &found),
    ));
    let mut option = |id: &str, title: &str, placeholder: &str| {
        children.push(shared::field("Form.TextField", id, title, ui::text(&state["options"], id), placeholder));
    };
    // The app's file picker cannot choose folders, so the folder is typed.
    option("folder", "Output Folder", "Next to each original file");
    let [quality, size, pages, dpi] = offered(state, &found);
    if quality {
        option("quality", "Quality", "1 to 100, for formats that lose detail");
    }
    if size {
        option("maxSize", "Longest Edge in Pixels", "Original size");
    }
    if pages {
        option("pages", "PDF Pages", "All, or for example 2, 1-3 or 4-");
    }
    if dpi {
        option("dpi", "DPI", "18 to 1200");
    }
    view.finish(state, "Convert Files", ui::node("Form", json!({"actionIds": ids}), children))
}

/// Reads the options that the form shows for these files and this format.
fn options(state: &Value) -> Result<Options, String> {
    let [quality, size, pages, dpi] = offered(state, &inspection(state));
    let text = |id: &str| ui::text(&state["options"], id).trim();
    let number = |shown: bool, id: &str, title: &str, least: u32, most: u32| {
        if !shown || text(id).is_empty() {
            return Ok(None);
        }
        let value = text(id).parse().ok().filter(|n| (least..=most).contains(n));
        value.map(Some).ok_or_else(|| format!("{title} has to be a whole number from {least} to {most}"))
    };
    let folder = Some(text("folder")).filter(|folder| !folder.is_empty()).map(cli::expand_home);
    if folder.as_ref().is_some_and(|folder| !folder.is_absolute() || !folder.is_dir()) {
        return Err("The output folder has to be the full path of an existing folder".into());
    }
    let pages = Some(text("pages")).filter(|text| pages && !text.is_empty()).map(str::to_owned);
    if pages.as_ref().is_some_and(|pages| !cli::page_range(pages)) {
        return Err("Write PDF pages as one page or a range, like 2, 1-3 or 4-".into());
    }
    Ok(Options {
        folder,
        quality: number(quality, "quality", "Quality", 1, 100)?,
        max_size: number(size, "maxSize", "The longest edge", 1, u32::MAX)?,
        pages,
        dpi: number(dpi, "dpi", "DPI", 18, 1200)?,
    })
}

async fn begin(ctx: &ExtensionContext, session: &str, program: PathBuf, state: &mut Value) -> CoreResult {
    let files = shared::strings(&state["files"]);
    check(&files).await?;
    let target = ui::text(state, "target").to_owned();
    if !inspection(state).targets.iter().any(|format| format.id == target) {
        return Err("Choose an output format".into());
    }
    let arguments = cli::arguments(&target, &options(state)?, &files);
    let job = Arc::new(Job {
        status: Mutex::new(files.iter().map(|_| Status::Waiting).collect()),
        stop: watch::channel(false).0,
        files,
        target,
    });
    ctx.spawn(work(ctx.clone(), job.clone(), program, arguments))?;
    jobs().insert(session.to_owned(), job.clone());
    Ok(job_view(state, &job))
}

/// Files selected in File Explorer or Finder.
async fn selected(ctx: &ExtensionContext) -> Vec<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files"})).await.unwrap_or_default();
    shared::strings(&reply).into_iter().filter(|path| Path::new(path).is_file()).collect()
}

async fn find(payload: &Value) -> Result<PathBuf, String> {
    let configured = ui::text(&payload["preferences"], "binaryPath").to_owned();
    tokio::task::spawn_blocking(move || cli::find(&configured)).await.map_err(|_| "The search for Convt failed")?
}

/// Actions on results and links, which need no Convt.
async fn simple(ctx: &ExtensionContext, verb: &str, target: &str) -> Option<CoreResult> {
    Some(match verb {
        "open" => shared::open_path(ctx, target).await,
        "reveal" => shared::reveal(ctx, target).await,
        "copy" => ui::copy_text(ctx, target, "Copied").await,
        "copy-file" => match ctx.host("host.clipboard.writeFiles", json!({"paths": [target]})).await {
            Ok(reply) => ui::checked(reply, "Tezbar could not copy the file").map(|_| ui::hud("File copied")),
            Err(reason) => Err(reason),
        },
        "link" => ui::open_url(ctx, target).await,
        "settings" => shared::open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let session = ui::text(payload, "sessionId").to_owned();
    let job = jobs().get(&session).cloned();
    let mut route = None;
    match op {
        "extension:run-command" => *state = json!({"files": [], "target": "", "options": {}}),
        "extension:refresh-session" => {
            return Ok(job.map_or_else(sdk::unchanged, |job| job_view(state, &job)));
        }
        "extension:dispose-session" => {
            jobs().remove(&session);
            return Ok(sdk::unchanged());
        }
        "extension:invoke-action" => route = ui::route(state, payload),
        _ => return Ok(sdk::unchanged()),
    }
    let (verb, data) = route.unwrap_or_default();
    if let Some(reply) = simple(ctx, &verb, data.as_str().unwrap_or_default()).await {
        return reply;
    }
    if let Some(job) = job {
        match verb.as_str() {
            "cancel" => drop(job.stop.send_replace(true)),
            "copy-all" => {
                let status = job.status().iter().flat_map(|s| if let Status::Done(outputs) = s { outputs.clone() } else { vec![] }).collect::<Vec<_>>();
                return ui::copy_text(ctx, &status.join("\n"), "Paths copied").await;
            }
            "error" => {
                if let Some(view) = data.as_u64().and_then(|index| error_view(state, &job, index as usize)) {
                    return Ok(view);
                }
            }
            "form" if job.finished() => {
                jobs().remove(&session);
                choose(&find(payload).await?, vec![], state).await;
                return Ok(form(state));
            }
            _ => {}
        }
        return Ok(job_view(state, &job));
    }
    let program = match find(payload).await {
        Ok(program) => program,
        Err(reason) => return Ok(missing(state, &reason)),
    };
    let values = &payload["formValues"];
    match verb.as_str() {
        "" if op == "extension:run-command" => {
            let files = selected(ctx).await;
            choose(&program, files, state).await;
        }
        "files" => choose(&program, shared::strings(&values["value"]), state).await,
        "selection" => {
            let files = selected(ctx).await;
            if files.is_empty() {
                return Err("No files are selected".into());
            }
            choose(&program, files, state).await;
        }
        "target" => state["target"] = json!(ui::text(values, "value")),
        "convert" => {
            for id in OPTIONS {
                if let Some(text) = values[id].as_str() {
                    state["options"][id] = json!(text);
                }
            }
            return begin(ctx, &session, program, state).await;
        }
        _ => {}
    }
    Ok(form(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(target: &str, options: Value) -> Value {
        let format = |id: &str, category: &str| json!({"id": id, "name": id, "category": category, "extensions": [id]});
        json!({
            "files": ["/a/b.PDF"], "target": target, "options": options,
            "inspection": {"kinds": {}, "unknown": false, "suggested": [], "targets": [format("png", "image"), format("txt", "document")]},
        })
    }

    #[test]
    fn options_are_checked_only_where_they_are_shown() {
        let all = json!({"quality": "80", "maxSize": " 1024 ", "pages": "1-3", "dpi": "300"});
        let ready = options(&state("png", all.clone())).unwrap();
        assert_eq!((ready.quality, ready.max_size, ready.dpi, ready.pages.as_deref()), (Some(80), Some(1024), Some(300), Some("1-3")));
        let none = options(&state("txt", all)).unwrap();
        assert!(none.quality.is_none() && none.pages.is_none() && none.dpi.is_none());
        for wrong in [
            json!({"quality": "0"}),
            json!({"quality": "8.5"}),
            json!({"maxSize": "-1"}),
            json!({"pages": "3-1"}),
            json!({"dpi": "5000"}),
            json!({"folder": "pictures"}),
            json!({"folder": "~/нет такой 👋"}),
        ] {
            assert!(options(&state("png", wrong.clone())).is_err(), "{wrong}");
        }
    }

    #[test]
    fn late_events_for_unknown_files_are_ignored() {
        let job = Job { files: vec!["a".into()], target: "png".into(), status: Mutex::new(vec![Status::Waiting]), stop: watch::channel(false).0 };
        assert!(!job.report(7, Event::Started));
        assert!(job.report(0, Event::Progress(Some(5))));
        assert!(!job.report(0, Event::Progress(Some(5))));
        assert!(!job.finished());
        assert!(job.report(0, Event::Cancelled));
        assert!(job.finished());
    }
}
