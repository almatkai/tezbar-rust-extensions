//! Video Converter: converts video files with the user's own FFmpeg.
mod ffmpeg;

use crate::shared;
use ffmpeg::{Media, Settings, Task, Tools, FORMATS, PRESETS};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::watch;

const STORE: &str = "video-converter";
const INPUTS: &[&str] = &["mp4", "mov", "avi", "mkv", "webm", "mpeg", "mpg", "m4v"];
const AUDIO: &[&str] = &["mp3", "wav", "flac", "aac", "ogg", "wma", "m4a"];
const INSTALL: &str = if cfg!(windows) { "winget install --id Gyan.FFmpeg --exact" } else { "brew install ffmpeg" };
const DOWNLOADS: &str = "https://ffmpeg.org/download.html";
/// Settings that "Save as Default" keeps; the chosen files are not among them.
const KEPT: &[&str] = &[
    "videoFormat", "videoCodec", "compressionMode", "preset", "bitrate", "maxSize", "audioBitrate", "removeAudio",
    "gifQuality", "gifFps", "outputFolder", "rename", "subfolderName", "useHardwareAcceleration", "deleteOriginalFiles",
];

fn defaults() -> Value {
    json!({
        "videoFormat": "mp4", "videoCodec": "h264", "compressionMode": "bitrate", "preset": "medium",
        "bitrate": "12000", "maxSize": "100", "audioBitrate": "128", "removeAudio": false,
        "gifQuality": "50", "gifFps": "", "outputFolder": "~/Downloads", "rename": "", "subfolderName": "",
        "useHardwareAcceleration": false, "deleteOriginalFiles": false,
    })
}

fn merge(values: &mut Value, changes: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(value) = changes.get(*key).filter(|v| v.is_string() || v.is_boolean()) {
            values[*key] = value.clone();
        }
    }
}

enum Status {
    Waiting,
    Running(u8),
    Done { path: String, bytes: u64, note: String },
    Failed(String),
    Cancelled,
}

struct Job {
    names: Vec<String>,
    folder: String,
    status: Mutex<Vec<Status>>,
    cancel: watch::Sender<bool>,
}

impl Job {
    fn status(&self) -> MutexGuard<'_, Vec<Status>> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, index: usize, status: Status) {
        if let Some(slot) = self.status().get_mut(index) {
            *slot = status;
        }
    }

    fn finished(&self) -> bool {
        !self.status().iter().any(|s| matches!(s, Status::Waiting | Status::Running(_)))
    }
}

/// The running conversion of each open command. The session's task scope owns the work itself.
fn jobs() -> MutexGuard<'static, HashMap<String, Arc<Job>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

fn has_extension(path: &str, allowed: &[&str]) -> bool {
    let extension = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    allowed.contains(&extension.as_str())
}

/// Checks everything the user can get wrong before any work starts.
fn settings(values: &Value) -> Result<Settings, String> {
    let text = |key: &str| ui::text(values, key).trim().to_owned();
    let number = |key: &str, name: &str, range: std::ops::RangeInclusive<f64>| {
        let value: Option<f64> = text(key).replace(',', ".").parse().ok();
        value.filter(|n| range.contains(n)).ok_or_else(|| format!("{name} must be a number from {} to {}", range.start(), range.end()))
    };
    let format = FORMATS.iter().find(|f| f.name == text("videoFormat")).ok_or("Choose an output format")?;
    let gif = format.name == "gif";
    let by_size = text("compressionMode") == "filesize";
    let subfolder = text("subfolderName");
    if subfolder.split(['/', '\\']).any(|part| part.trim() == "..") || Path::new(&subfolder).has_root() || subfolder.contains(':') {
        return Err("The subfolder must stay inside the output folder".into());
    }
    let mut folder = shared::expand_home(&text("outputFolder"));
    if !folder.is_absolute() {
        return Err("Enter the full path of the output folder".into());
    }
    folder.extend(subfolder.split(['/', '\\']).filter(|p| !p.trim().is_empty()).map(shared::safe_file_name));
    let audio = shared::strings(&values["audioFiles"]).into_iter().next().filter(|_| !gif && values["removeAudio"] != true);
    if audio.as_ref().is_some_and(|a| !has_extension(a, AUDIO) || !Path::new(a).is_file()) {
        return Err("The replacement audio must be an existing audio file".into());
    }
    let codec = Some(text("videoCodec")).filter(|c| format.codecs.contains(&c.as_str()));
    let preset = Some(text("preset")).filter(|p| PRESETS.contains(&p.as_str()));
    Ok(Settings {
        format: format.name.into(),
        codec: codec.unwrap_or_else(|| format.codecs.first().copied().unwrap_or_default().into()),
        preset: preset.unwrap_or_else(|| "medium".into()),
        by_size,
        bitrate: if gif || by_size { 0 } else { number("bitrate", "The bitrate", 10.0..=1_000_000.0)? as u32 },
        max_size: if gif || !by_size { 0.0 } else { number("maxSize", "The maximum size", 0.1..=1_000_000.0)? },
        audio_bitrate: if gif { 0 } else { number("audioBitrate", "The audio bitrate", 16.0..=512.0)? as u32 },
        remove_audio: values["removeAudio"] == true,
        audio: audio.map(PathBuf::from),
        hardware: values["useHardwareAcceleration"] == true,
        gif_quality: if gif { number("gifQuality", "The GIF quality", 1.0..=100.0)? as u32 } else { 0 },
        gif_fps: if gif && !text("gifFps").is_empty() { Some(number("gifFps", "The frame rate", 0.1..=100.0)?) } else { None },
        folder,
        rename: text("rename"),
        delete: values["deleteOriginalFiles"] == true,
    })
}

fn inputs(values: &Value) -> Result<Vec<PathBuf>, String> {
    let files = shared::strings(&values["videoFiles"]);
    if files.is_empty() {
        return Err("Choose at least one video".into());
    }
    if files.len() > 100 {
        return Err("Convert at most 100 videos at a time".into());
    }
    for file in &files {
        let name = Path::new(file).file_name().unwrap_or_default().to_string_lossy();
        if !has_extension(file, INPUTS) {
            return Err(format!("{name} is not a supported video. Use {}.", INPUTS.join(", ")));
        }
        if !Path::new(file).is_absolute() || !Path::new(file).is_file() {
            return Err(format!("{name} can no longer be found"));
        }
    }
    Ok(files.into_iter().map(PathBuf::from).collect())
}

fn output_name(input: &Path, settings: &Settings, media: &Media) -> String {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let name = if settings.rename.is_empty() {
        stem.into_owned()
    } else {
        settings
            .rename
            .replace("{ext}", &input.extension().unwrap_or_default().to_string_lossy())
            .replace("{format}", &settings.format)
            .replace("{codec}", if settings.codec.is_empty() { "gif" } else { &settings.codec })
            .replace("{len}", &format!("{}s", media.duration.round()))
            .replace("{name}", &stem)
    };
    shared::safe_file_name(&format!("{}.{}", name.replace(['/', '\\'], "_"), settings.format))
}

async fn convert(
    tools: &Tools,
    settings: &Settings,
    hardware: Option<&str>,
    input: &Path,
    progress: impl Fn(f64),
) -> Result<Status, String> {
    let media = ffmpeg::inspect(tools, input).await?;
    let folder = settings.folder.clone();
    shared::blocking({
        let folder = folder.clone();
        move || std::fs::create_dir_all(folder).map_err(|e| format!("The output folder cannot be created: {e}"))
    })
    .await?;
    let encoder = match hardware {
        Some(encoder) => encoder,
        None if settings.codec.is_empty() => "",
        None => ffmpeg::software_encoder(&settings.codec)?,
    };
    let task = Task { settings, media: &media, encoder, input, clip: None };
    let temp = ffmpeg::run(tools, &task, &folder, progress).await?;
    let made = ffmpeg::inspect(tools, &temp).await.map_err(|_| "FFmpeg finished, but its file cannot be played")?;
    let name = output_name(input, settings, &media);
    let path = shared::blocking(move || shared::place(temp, &folder, &name)).await?;
    let bytes = tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
    let mut notes = vec![];
    if settings.hardware && hardware.is_none() && !settings.codec.is_empty() {
        notes.push("no hardware encoder was usable, so the processor did the work".to_owned());
    }
    if settings.by_size && bytes as f64 > settings.max_size * 1_000_000.0 {
        notes.push("larger than the size you set".into());
    }
    if settings.delete {
        let whole = media.duration > 0.0 && (made.duration - media.duration).abs() <= (media.duration * 0.05).max(1.0);
        if !whole {
            notes.push("the original was kept, because the new length does not match".into());
        } else if let Err(error) = tokio::fs::remove_file(input).await {
            notes.push(format!("the original could not be deleted: {error}"));
        } else {
            notes.push("original deleted".into());
        }
    }
    Ok(Status::Done { path: path.to_string_lossy().into_owned(), bytes, note: notes.join("; ") })
}

async fn work(ctx: ExtensionContext, job: Arc<Job>, tools: Tools, settings: Settings, files: Vec<PathBuf>) {
    let mut cancel = job.cancel.subscribe();
    let convert_all = async {
        let hardware = if settings.hardware { ffmpeg::hardware_encoder(&tools, &settings.codec).await } else { None };
        for (index, file) in files.iter().enumerate() {
            job.set(index, Status::Running(0));
            let _ = ctx.invalidate();
            let progress = |part: f64| {
                // FFmpeg reports twice a second, which is also a fair rate for the view.
                job.set(index, Status::Running((part * 100.0) as u8));
                let _ = ctx.invalidate();
            };
            let status = convert(&tools, &settings, hardware.as_deref(), file, progress).await;
            job.set(index, status.unwrap_or_else(Status::Failed));
            let _ = ctx.invalidate();
        }
    };
    tokio::select! {
        biased;
        _ = cancel.wait_for(|stop| *stop) => {}
        _ = convert_all => {}
    }
    for status in job.status().iter_mut() {
        if matches!(status, Status::Waiting | Status::Running(_)) {
            *status = Status::Cancelled;
        }
    }
    let _ = ctx.invalidate();
}

fn job_view(state: &mut Value, job: &Job) -> Value {
    let mut view = ui::View::default();
    let finished = job.finished();
    let main = if finished {
        view.action("Convert More", "form", Value::Null)
    } else {
        view.action("Cancel Conversion", "cancel", Value::Null)
    };
    let status = job.status();
    let count = |test: fn(&Status) -> bool| status.iter().filter(|s| test(s)).count();
    let done = count(|s| matches!(s, Status::Done { .. }));
    let rows = job.names.iter().zip(status.iter()).enumerate().map(|(index, (name, status))| {
        let mut ids = vec![];
        let (subtitle, accessory) = match status {
            Status::Waiting => ("Waiting".to_owned(), String::new()),
            Status::Running(percent) => ("Converting".into(), format!("{percent}%")),
            Status::Done { path, bytes, note } => {
                ids.push(view.action("Open File", "open", path.as_str()));
                ids.push(view.action("Show in Folder", "reveal", path.as_str()));
                ids.push(view.action("Copy Path", "copy", path.as_str()));
                let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
                let note = if note.is_empty() { String::new() } else { format!(" ({note})") };
                (format!("Saved as {name}{note}"), shared::size(*bytes))
            }
            Status::Failed(error) => (error.clone(), "Failed".into()),
            Status::Cancelled => ("Cancelled".into(), String::new()),
        };
        ids.push(main.clone());
        ui::list_item(&format!("file-{index}"), name, &subtitle, Some(&accessory), ids)
    });
    let rows = rows.collect::<Vec<_>>();
    let title = if finished {
        format!("{done} of {} converted into {}", rows.len(), job.folder)
    } else {
        format!("Converting {} into {}", shared::plural(rows.len(), "video"), job.folder)
    };
    let mut props = json!({"isLoading": !finished, "searchBarPlaceholder": "Filter files"});
    if finished {
        props["backActionId"] = json!(view.callback("form", Value::Null));
    }
    let root = ui::node("List", props, vec![ui::section(&title, rows)]);
    shared::finish(view, state, "Video Converter", root)
}

fn missing(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Copy Install Command", "copy", INSTALL),
        view.action("Open FFmpeg Website", "link", DOWNLOADS),
        view.action("Check Again", "form", Value::Null),
    ];
    let markdown = format!(
        "# FFmpeg is needed\n\nThis extension converts videos with FFmpeg, which is not installed or could not be found. Both `ffmpeg` and `ffprobe` are required.\n\nInstall it with this command, then choose Check Again:\n\n```\n{INSTALL}\n```\n\nIf it is installed somewhere unusual, set the environment variables `FFMPEG_PATH` and `FFPROBE_PATH` and restart Tezbar."
    );
    shared::finish(view, state, "Video Converter", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

fn dropdown<'a>(id: &str, title: &str, value: &Value, action: Option<String>, options: impl Iterator<Item = (&'a str, String)>) -> Value {
    let mut props = json!({"id": id, "title": title});
    match action {
        Some(action) => (props["value"], props["actionId"]) = (value.clone(), json!(action)),
        None => props["defaultValue"] = value.clone(),
    }
    let options = options.map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", props, options.collect())
}

fn field(kind: &str, id: &str, title: &str, value: &Value, placeholder: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

fn checkbox(id: &str, label: &str, value: &Value) -> Value {
    ui::node("Form.Checkbox", json!({"id": id, "label": label, "defaultValue": value}), vec![])
}

fn form(state: &mut Value, quick: bool) -> Value {
    let mut view = ui::View::default();
    let values = state["values"].clone();
    let mut actions = vec![view.submit("Convert", "convert", Value::Null), view.submit("Estimate Size", "estimate", Value::Null)];
    if !quick {
        actions.push(view.submit("Save as Default Settings", "save", Value::Null));
        actions.push(view.action("Reset Default Settings", "reset", Value::Null));
    }
    let upper = |name: &&'static str| (*name, name.to_uppercase());
    let format = ui::text(&values, "videoFormat").to_owned();
    let gif = format == "gif";
    let mut fields = vec![
        ui::node(
            "Form.FilePicker",
            json!({"id": "videoFiles", "title": "Videos", "defaultValue": values["videoFiles"], "allowMultipleSelection": true}),
            vec![],
        ),
        dropdown(
            "videoFormat",
            "Format",
            &values["videoFormat"],
            Some(view.callback("changed", "videoFormat")),
            FORMATS.iter().map(|f| upper(&f.name)),
        ),
    ];
    if gif {
        fields.push(field("Form.TextField", "gifQuality", "Quality (1-100)", &values["gifQuality"], "50"));
        fields.push(field("Form.TextField", "gifFps", "Frames per Second", &values["gifFps"], "Same as the video"));
    } else if !quick {
        let codecs = FORMATS.iter().find(|f| f.name == format).map_or(&[][..], |f| f.codecs);
        let by_size = values["compressionMode"] == "filesize";
        fields.push(dropdown(
            "videoCodec",
            "Codec",
            &values["videoCodec"],
            Some(view.callback("changed", "videoCodec")),
            codecs.iter().map(upper),
        ));
        fields.push(dropdown("preset", "Speed", &values["preset"], None, PRESETS.iter().map(|p| (*p, (*p).to_owned()))));
        fields.push(ui::node(
            "Form.Description",
            json!({"text": "Slower speeds give better quality at the same size. Speed only applies to H264 and H265 without hardware acceleration."}),
            vec![],
        ));
        fields.push(dropdown(
            "compressionMode",
            "Compression",
            &values["compressionMode"],
            Some(view.callback("changed", "compressionMode")),
            [("bitrate", "Bitrate".to_owned()), ("filesize", "Maximum file size".to_owned())].into_iter(),
        ));
        fields.push(if by_size {
            field("Form.TextField", "maxSize", "Maximum Size (MB)", &values["maxSize"], "100")
        } else {
            field("Form.TextField", "bitrate", "Bitrate (kbps)", &values["bitrate"], "12000")
        });
        fields.push(ui::node(
            "Form.Checkbox",
            json!({
                "id": "removeAudio", "label": "Remove audio", "value": values["removeAudio"],
                "actionId": view.callback("changed", "removeAudio"),
            }),
            vec![],
        ));
        if values["removeAudio"] != true {
            fields.push(ui::node(
                "Form.FilePicker",
                json!({"id": "audioFiles", "title": "Replace Audio", "allowMultipleSelection": false}),
                vec![],
            ));
            let rates = ["64", "96", "128", "192", "256", "320"].into_iter().map(|r| (r, format!("{r} kbps")));
            fields.push(dropdown("audioBitrate", "Audio Bitrate", &values["audioBitrate"], None, rates));
        }
    }
    // The app's file picker cannot choose folders, so the folder is typed.
    fields.push(field("Form.TextField", "outputFolder", "Output Folder", &values["outputFolder"], "~/Downloads"));
    if !quick {
        fields.push(field("Form.TextField", "subfolderName", "Subfolder", &values["subfolderName"], "Optional"));
        fields.push(field("Form.TextField", "rename", "File Name", &values["rename"], "{name}, {ext}, {format}, {codec}, {len}"));
    }
    if !gif {
        fields.push(checkbox("useHardwareAcceleration", "Use hardware acceleration", &values["useHardwareAcceleration"]));
    }
    if !quick {
        fields.push(checkbox("deleteOriginalFiles", "Delete originals after a successful conversion", &values["deleteOriginalFiles"]));
    }
    let title = if quick { "Quick Convert" } else { "Convert Video" };
    shared::finish(view, state, title, ui::node("Form", json!({"actionIds": actions}), fields))
}

async fn estimate(ctx: &ExtensionContext, tools: &Tools, settings: &Settings, files: &[PathBuf]) -> Result<u64, String> {
    let mut total = 0;
    for file in files {
        let media = ffmpeg::inspect(tools, file).await?;
        if media.duration <= 0.0 {
            return Err("The length of a video is unknown".into());
        }
        if settings.format != "gif" {
            total += settings.estimate(&media)?;
            continue;
        }
        // GIF size depends on the picture, so a moment from the middle is really converted.
        let length = media.duration.min(1.5);
        let clip = Some(((media.duration - length) / 2.0, length));
        let temp = ctx.paths.temp_dir.clone();
        let task = Task { settings, media: &media, encoder: "", input: file, clip };
        let sample = ffmpeg::run(tools, &task, &temp, |_| {}).await?;
        let bytes = tokio::fs::metadata(&sample).await.map_err(|e| e.to_string())?.len();
        total += (bytes as f64 / length * media.duration) as u64;
    }
    Ok(total)
}

async fn begin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, tools: Tools) -> CoreResult {
    let (settings, files) = match settings(&state["values"]).and_then(|s| Ok((s, inputs(&state["values"])?))) {
        Ok(ready) => ready,
        Err(error) => return Ok(ui::toast("Check the form", &error, false)),
    };
    if settings.delete {
        let what = shared::plural(files.len(), "original video");
        let message = format!("After each successful conversion, the original is permanently deleted ({what}).");
        if !shared::confirm(ctx, "Delete the originals?", &message, "Convert and Delete").await? {
            return Ok(sdk::unchanged());
        }
    }
    let job = Arc::new(Job {
        names: files.iter().map(|f| f.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect(),
        folder: settings.folder.to_string_lossy().into_owned(),
        status: Mutex::new(files.iter().map(|_| Status::Waiting).collect()),
        cancel: watch::channel(false).0,
    });
    ctx.spawn(work(ctx.clone(), job.clone(), tools, settings, files))?;
    jobs().insert(ui::text(payload, "sessionId").to_owned(), job.clone());
    Ok(job_view(state, &job))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let quick = command == "quick-convert";
    let session = ui::text(payload, "sessionId").to_owned();
    let job = jobs().get(&session).cloned();
    match op {
        "extension:run-command" => {
            let mut values = defaults();
            merge(&mut values, &sdk::read_store(ctx, STORE).await.unwrap_or_default(), KEPT);
            if quick {
                // Quick Convert does not show these, so it must not act on them silently.
                (values["deleteOriginalFiles"], values["removeAudio"]) = (json!(false), json!(false));
            }
            let picked = shared::selected_paths(ctx, false).await;
            values["videoFiles"] = picked.into_iter().filter(|p| has_extension(p, INPUTS)).collect();
            state["values"] = values;
            return Ok(if ffmpeg::find().is_some() { form(state, quick) } else { missing(state) });
        }
        "extension:refresh-session" => {
            return Ok(job.map_or_else(sdk::unchanged, |job| job_view(state, &job)));
        }
        "extension:dispose-session" => {
            jobs().remove(&session);
            return Ok(sdk::unchanged());
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, data)) = shared::route(state, payload) else {
        return Ok(match job {
            Some(job) => job_view(state, &job),
            None => form(state, quick),
        });
    };
    let target = data.as_str().unwrap_or_default();
    let submitted = &payload["formValues"];
    match verb.as_str() {
        "changed" => {
            state["values"][target] = submitted["value"].clone();
            if target == "videoFormat" {
                let format = FORMATS.iter().find(|f| submitted["value"] == f.name);
                state["values"]["videoCodec"] = json!(format.and_then(|f| f.codecs.first()));
            }
            Ok(form(state, quick))
        }
        "convert" | "estimate" | "save" => {
            merge(&mut state["values"], submitted, KEPT);
            for files in ["videoFiles", "audioFiles"] {
                if submitted.get(files).is_some() {
                    state["values"][files] = submitted[files].clone();
                }
            }
            if verb == "save" {
                if let Err(error) = settings(&state["values"]) {
                    return Ok(ui::toast("Check the form", &error, false));
                }
                let values = state["values"].clone();
                sdk::update_store(ctx, STORE, move |store| {
                    merge(store, &values, KEPT);
                    Ok(())
                })
                .await?;
                return Ok(ui::hud("Saved as default settings"));
            }
            let Some(tools) = ffmpeg::find() else { return Ok(missing(state)) };
            if verb == "convert" {
                return begin(ctx, payload, state, tools).await;
            }
            let answer = match settings(&state["values"]).and_then(|s| Ok((s, inputs(&state["values"])?))) {
                Ok((settings, files)) => estimate(ctx, &tools, &settings, &files).await,
                Err(error) => Err(error),
            };
            Ok(match answer {
                Ok(bytes) => ui::toast("Estimated size", &format!("About {}", shared::size(bytes)), true),
                Err(error) => ui::toast("Cannot estimate the size", &error, false),
            })
        }
        "reset" => {
            sdk::update_store(ctx, STORE, |store| {
                *store = json!({});
                Ok(())
            })
            .await?;
            let files = state["values"]["videoFiles"].take();
            state["values"] = defaults();
            state["values"]["videoFiles"] = files;
            Ok(form(state, quick))
        }
        "cancel" => {
            if let Some(job) = job {
                job.cancel.send_replace(true);
                return Ok(job_view(state, &job));
            }
            Ok(form(state, quick))
        }
        "open" => shared::open_path(ctx, target).await,
        "reveal" => shared::reveal(ctx, target).await,
        "copy" => ui::copy_text(ctx, target, "Copied").await,
        "link" => ui::open_url(ctx, target).await,
        _ => {
            if job.as_ref().is_some_and(|job| !job.finished()) {
                return Ok(sdk::unchanged());
            }
            jobs().remove(&session);
            state["values"]["videoFiles"] = json!([]);
            Ok(if ffmpeg::find().is_some() { form(state, quick) } else { missing(state) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(changes: Value) -> Result<Settings, String> {
        let mut values = defaults();
        for (key, value) in changes.as_object().unwrap() {
            values[key] = value.clone();
        }
        settings(&values)
    }

    #[test]
    fn defaults_are_valid_and_mistakes_are_named() {
        let ready = with(json!({})).unwrap();
        assert_eq!((ready.format.as_str(), ready.codec.as_str(), ready.bitrate), ("mp4", "h264", 12000));
        assert_eq!(ready.folder, dirs::home_dir().unwrap().join("Downloads"));
        assert_eq!(with(json!({"videoFormat": "webm"})).unwrap().codec, "vp8");
        assert_eq!(with(json!({"videoFormat": "gif", "gifFps": "12,5"})).unwrap().gif_fps, Some(12.5));
        for (changes, message) in [
            (json!({"bitrate": "fast"}), "bitrate"),
            (json!({"bitrate": "-5"}), "bitrate"),
            (json!({"bitrate": "NaN"}), "bitrate"),
            (json!({"compressionMode": "filesize", "maxSize": "0"}), "maximum size"),
            (json!({"videoFormat": "gif", "gifQuality": "101"}), "quality"),
            (json!({"videoFormat": "exe"}), "format"),
            (json!({"outputFolder": "videos"}), "full path"),
            (json!({"subfolderName": "a/../../b"}), "inside"),
            (json!({"subfolderName": "C:\\x"}), "inside"),
            (json!({"audioFiles": ["missing.mp3"]}), "audio"),
        ] {
            assert!(with(changes.clone()).unwrap_err().contains(message), "{changes}");
        }
    }

    #[test]
    fn names_follow_the_pattern_and_stay_file_names() {
        let media = Media { duration: 12.4, ..Media::default() };
        let name = |rename: &str| {
            let mut settings = with(json!({})).unwrap();
            settings.rename = rename.into();
            output_name(Path::new("C:/v/Мой клип.v2.MOV"), &settings, &media)
        };
        assert_eq!(name(""), "Мой клип.v2.mp4");
        assert_eq!(name("{name} {codec} {len} {ext}-{format}"), "Мой клип.v2 h264 12s MOV-mp4.mp4");
        assert_eq!(name("../../{name}"), ".._.._Мой клип.v2.mp4");
        assert_eq!(name("a:b?"), "a_b_.mp4");
    }

    #[test]
    fn only_videos_that_exist_are_accepted() {
        for (files, message) in [(json!([]), "at least one"), (json!(["C:/a.txt"]), "not a supported"), (json!(["C:/nope/🎬.mp4"]), "no longer")] {
            assert!(inputs(&json!({"videoFiles": files})).unwrap_err().contains(message), "{files}");
        }
    }
}
