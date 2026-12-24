mod engine;

use crate::{accepted, ACTION, RUN};
use engine::{default_format, encode, time, validate_input, Job, Tools, OUTPUTS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::{watch, Mutex as AsyncMutex};
use uuid::Uuid;

const STORE: &str = "media";
const REFRESH: &str = "extension:refresh-session";

#[derive(Default)]
pub struct Adapter {
    queue: Arc<AsyncMutex<()>>,
    stop: Arc<Mutex<Option<watch::Sender<bool>>>>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    presets: Vec<Preset>,
    history: Vec<History>,
    queue: Vec<Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Preset {
    id: String,
    name: String,
    format: String,
    quality: Option<u32>,
    strip: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct History {
    id: String,
    job: Job,
    outputs: Vec<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    job: Job,
    status: Status,
    outputs: Vec<PathBuf>,
    detail: String,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
enum Status {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Interrupted => "Interrupted",
        }
    }
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn parse_store(value: Value) -> Result<Store, String> {
    serde_json::from_value(value)
        .map_err(|e| format!("Could not read Media Converter storage: {e}"))
}

async fn read(ctx: &ExtensionContext) -> Result<Store, String> {
    parse_store(sdk::read_store(ctx, STORE).await?)
}

async fn update(
    ctx: &ExtensionContext,
    change: impl FnOnce(&mut Store) -> Result<(), String> + Send + 'static,
) -> Result<Store, String> {
    let value = sdk::update_store(ctx, STORE, move |blob| {
        let mut state = parse_store(std::mem::take(blob))?;
        change(&mut state)?;
        *blob = serde_json::to_value(state).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    parse_store(value)
}

fn history_entry(job: Job, outputs: Vec<PathBuf>) -> History {
    History {
        id: id(),
        job,
        outputs,
    }
}

fn push_history(store: &mut Store, entry: History) {
    store.history.insert(0, entry);
    store.history.truncate(24);
}

fn command_title(command: &str) -> &'static str {
    match command {
        "convert" => "Convert Media",
        "edit" => "Edit Media",
        "merge" => "Merge Media",
        "inspect" => "Inspect Media",
        "history" => "View Conversion History",
        "presets" => "Manage Presets",
        _ => "Conversion Queue",
    }
}

fn action(id: &str, title: &str) -> Value {
    json!({"id":id,"title":title,"kind":"Action"})
}

fn field(kind: &str, id: &str, title: &str, value: Value) -> Value {
    json!({"type":format!("Form.{kind}"),"props":{"id":id,"title":title,"defaultValue":value}})
}

fn dropdown(
    id: &str,
    title: &str,
    choices: impl IntoIterator<Item = (impl AsRef<str>, impl AsRef<str>)>,
    default: &str,
) -> Value {
    let children: Vec<_> = choices.into_iter().map(|(value, label)| {
        json!({"type":"Form.Dropdown.Item","props":{"value":value.as_ref(),"title":label.as_ref()}})
    }).collect();
    let mut control = field("Dropdown", id, title, json!(default));
    control["children"] = json!(children);
    control
}

fn notice(text: &str) -> Value {
    json!({"type":"Form.Description","props":{"title":"Result","text":text}})
}

fn with_notice(mut view: Value, message: &str) -> Value {
    view["message"] = json!(message);
    view
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default().trim()
}

fn format_dropdown(default: &str) -> Value {
    dropdown(
        "format",
        "Output Format",
        std::iter::once(("auto", "Automatic")).chain(OUTPUTS.iter().copied().map(|e| (e, e))),
        default,
    )
}

fn built_in_presets() -> Vec<Preset> {
    [
        ("web", "Web WebP", "webp", Some(80)),
        ("podcast", "Podcast MP3", "mp3", Some(70)),
        ("video", "MP4 Video", "mp4", None),
    ]
    .into_iter()
    .map(|(id, name, format, quality)| Preset {
        id: id.into(),
        name: name.into(),
        format: format.into(),
        quality,
        strip: false,
    })
    .collect()
}

fn quality(raw: &str) -> Result<Option<u32>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<u32>()
        .ok()
        .filter(|n| *n <= 100)
        .map(Some)
        .ok_or("Quality must be between 0 and 100.".into())
}

fn input_paths(values: &Value) -> Result<Vec<PathBuf>, String> {
    let mut picked = Vec::new();
    if let Some(files) = values["files"].as_array() {
        for path in files.iter().filter_map(Value::as_str) {
            let path = validate_input(Path::new(path))?;
            if !picked.contains(&path) {
                picked.push(path);
            }
        }
    }
    for path in text(values, "paths")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let path = validate_input(Path::new(path))?;
        if !picked.contains(&path) {
            picked.push(path);
        }
    }
    if !(1..=12).contains(&picked.len()) {
        return Err("Choose between 1 and 12 files.".into());
    }
    Ok(picked)
}

fn job_from_form(
    command: &str,
    values: &Value,
    prefs: &Value,
    store: &Store,
) -> Result<Job, String> {
    let inputs = input_paths(values)?;
    let format = match text(values, "format") {
        "auto" | "" => default_format(&inputs[0], prefs),
        format if OUTPUTS.contains(&format) => format.to_owned(),
        _ => return Err("Select an output format.".into()),
    };
    let builtin = built_in_presets();
    let preset = store
        .presets
        .iter()
        .chain(&builtin)
        .find(|p| p.id == text(values, "preset"));
    let format = preset.map_or(format, |p| p.format.clone());
    let folder = match text(values, "outputFolder") {
        "" if prefs["defaultOutputLocation"] == "customFolder" => text(prefs, "customOutputFolder"),
        value => value,
    };
    let folder = (!folder.is_empty()).then(|| PathBuf::from(folder));
    let start = time(text(values, "start"))?;
    let end = time(text(values, "end"))?;
    if end.is_some_and(|end| end <= start.unwrap_or(0.)) {
        return Err("Trim end must come after trim start.".into());
    }
    let suffix = match command {
        "merge" => "merged",
        "edit" => "edited",
        _ => "converted",
    };
    let quality_pref = match format.as_str() {
        "jpg" => text(prefs, "defaultJpgQuality"),
        "webp" => text(prefs, "defaultWebpQuality"),
        _ => "",
    };
    let quality = quality(text(values, "quality"))?
        .or_else(|| preset.and_then(|p| p.quality))
        .or_else(|| quality_pref.parse::<u32>().ok().filter(|n| *n <= 100));
    Ok(Job {
        command: command.into(),
        inputs,
        format,
        folder,
        suffix: suffix.into(),
        start,
        end,
        strip: values["strip"] == true || preset.is_some_and(|p| p.strip),
        edit: text(values, "edit").into(),
        parameter: text(values, "parameter").into(),
        quality,
        gif_fps: text(prefs, "defaultGifFps")
            .parse()
            .ok()
            .filter(|n| (1..=60).contains(n))
            .unwrap_or(15),
        gif_width: text(prefs, "defaultGifWidth")
            .parse()
            .ok()
            .filter(|n| (64..=4096).contains(n)),
    })
}

fn form(command: &str, state: &Value, prefs: &Value, store: &Store, info: Option<&str>) -> Value {
    let values = &state["form"];
    let mut fields = vec![
        field(
            "FilePicker",
            "files",
            "Media Files",
            values["files"].clone(),
        ),
        field(
            "TextArea",
            "paths",
            "Additional File Paths (one per line)",
            values["paths"].clone(),
        ),
    ];
    let mut actions =
        vec![json!({"id":"submit","title":command_title(command),"kind":"submit-form"})];
    if command != "inspect" {
        let current_format = text(values, "format");
        fields.extend([
            format_dropdown(if current_format.is_empty() {
                "auto"
            } else {
                current_format
            }),
            field(
                "TextField",
                "outputFolder",
                "Output Folder",
                values["outputFolder"].clone(),
            ),
            field(
                "TextField",
                "start",
                "Trim Start (optional)",
                values["start"].clone(),
            ),
            field(
                "TextField",
                "end",
                "Trim End (optional)",
                values["end"].clone(),
            ),
            field(
                "Checkbox",
                "strip",
                "Strip Tags and Chapters",
                json!(values["strip"]
                    .as_bool()
                    .unwrap_or(prefs["defaultStripMetadata"] == true)),
            ),
        ]);
    }
    if command == "convert" {
        let builtins = built_in_presets();
        fields.push(dropdown(
            "preset",
            "Preset",
            std::iter::once(("none", "None")).chain(
                builtins
                    .iter()
                    .chain(&store.presets)
                    .map(|p| (p.id.as_str(), p.name.as_str())),
            ),
            "none",
        ));
        fields.push(field(
            "TextField",
            "quality",
            "JPG, WebP or MP3 Quality (0–100)",
            values["quality"].clone(),
        ));
        fields.push(field(
            "Checkbox",
            "enqueue",
            "Add to Conversion Queue",
            json!(false),
        ));
    }
    if command == "edit" {
        fields.push(dropdown(
            "edit",
            "Operation",
            [
                ("resize", "Resize"),
                ("crop", "Crop"),
                ("speed", "Playback Speed"),
                ("fps", "Frame Rate"),
                ("mute", "Remove Audio"),
                ("extract", "Extract Audio"),
                ("normalize", "Normalize Loudness"),
                ("subtitles", "Remove Subtitles"),
            ],
            "resize",
        ));
        fields.push(field(
            "TextField",
            "parameter",
            "Parameter (resize W:H, crop W:H:X:Y, speed, FPS, or LUFS)",
            values["parameter"].clone(),
        ));
    }
    if let Some(info) = info {
        fields.push(notice(info));
    }
    if state["outputs"].as_array().is_some_and(|o| !o.is_empty()) {
        actions.push(action("open-latest", "Open Latest Output"));
    }
    sdk::view(
        command_title(command),
        json!({"type":"Form","props":{"submitActionId":"submit"},"children":fields}),
        actions,
    )
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_else(|| path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn item(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    json!({"type":"List.Item","props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}})
}

fn row_actions(actions: &mut Vec<Value>, id: &str, labels: &[(&str, &str)]) -> Vec<String> {
    labels
        .iter()
        .map(|(verb, label)| {
            let id = format!("{verb}:{id}");
            actions.push(action(&id, label));
            id
        })
        .collect()
}

fn list(command: &str, store: &Store, status: &str) -> Value {
    let mut actions = vec![action("refresh", "Refresh")];
    let mut rows = Vec::new();
    match command {
        "history" => {
            actions.push(action("clear", "Clear History"));
            for entry in &store.history {
                let ids = row_actions(
                    &mut actions,
                    &entry.id,
                    &[
                        ("open", "Open Output"),
                        ("rerun", "Run Again"),
                        ("delete", "Remove Entry"),
                    ],
                );
                rows.push(item(
                    &entry.id,
                    &display_name(&entry.outputs[0]),
                    &format!(
                        "{} · {}",
                        command_title(&entry.job.command),
                        entry.outputs[0].display()
                    ),
                    ids,
                ));
            }
        }
        "queue" => {
            actions.insert(0, action("run", "Run Pending Jobs"));
            actions.push(action("clear", "Clear Finished Jobs"));
            for entry in &store.queue {
                let ops: &[(&str, &str)] = match entry.status {
                    Status::Pending => &[("first", "Move to Front"), ("cancel", "Cancel Job")],
                    Status::Running => &[("stop", "Cancel Running Job")],
                    Status::Completed => &[("open", "Open Output")],
                    _ => &[("retry", "Retry Job")],
                };
                let ids = row_actions(&mut actions, &entry.id, ops);
                let subtitle = format!("{} {}", entry.status.label(), entry.detail);
                rows.push(item(
                    &entry.id,
                    &display_name(&entry.job.inputs[0]),
                    subtitle.trim(),
                    ids,
                ));
            }
        }
        "presets" => {
            actions.insert(0, action("new", "Create Preset"));
            for preset in built_in_presets() {
                let ids = row_actions(
                    &mut actions,
                    &preset.id,
                    &[("duplicate", "Duplicate Preset")],
                );
                rows.push(item(
                    &preset.id,
                    &preset.name,
                    &format!("Built-in · {}", preset.format),
                    ids,
                ));
            }
            for preset in &store.presets {
                let ids = row_actions(
                    &mut actions,
                    &preset.id,
                    &[("edit", "Edit Preset"), ("delete", "Delete Preset")],
                );
                rows.push(item(&preset.id, &preset.name, &preset.format, ids));
            }
        }
        _ => {}
    }
    if rows.is_empty() {
        let empty = if command == "queue" {
            "No queued jobs. Add a job using Convert Media."
        } else {
            "No conversion history."
        };
        rows.push(json!({"type":"List.EmptyView","props":{"title":empty}}));
    }
    with_notice(
        sdk::view(
            command_title(command),
            json!({"type":"List","children":rows}),
            actions,
        ),
        status,
    )
}

fn preset_form(preset: &Preset, info: Option<&str>) -> Value {
    let mut fields = vec![
        field("TextField", "name", "Preset Name", json!(preset.name)),
        format_dropdown(&preset.format),
        field(
            "TextField",
            "quality",
            "JPG, WebP or MP3 Quality (0–100)",
            json!(preset.quality.map(|q| q.to_string())),
        ),
        field(
            "Checkbox",
            "strip",
            "Strip Tags and Chapters",
            json!(preset.strip),
        ),
    ];
    if let Some(info) = info {
        fields.push(notice(info));
    }
    sdk::view(
        "Manage Presets",
        json!({"type":"Form","props":{"submitActionId":"save"},"children":fields}),
        vec![
            json!({"id":"save","title":"Save Preset","kind":"submit-form"}),
            action("back", "Back to Presets"),
        ],
    )
}

async fn open_output(ctx: &ExtensionContext, outputs: &[PathBuf]) -> Result<(), String> {
    let path = outputs
        .first()
        .filter(|p| p.is_file())
        .and_then(|p| p.to_str())
        .ok_or("The output file is unavailable.")?;
    if accepted(&sdk::open(ctx, path).await?) {
        Ok(())
    } else {
        Err("Tezbar could not open the output.".into())
    }
}

async fn record(ctx: &ExtensionContext, job: Job, outputs: Vec<PathBuf>) -> Result<(), String> {
    let entry = history_entry(job, outputs);
    update(ctx, move |store| {
        push_history(store, entry);
        Ok(())
    })
    .await?;
    Ok(())
}

fn output_message(outputs: &[PathBuf]) -> String {
    outputs
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn inspect(ctx: &ExtensionContext, values: &Value, prefs: &Value) -> CoreResult {
    let tools = Tools::from_preferences(prefs)?;
    let paths = input_paths(values)?;
    let mut rows = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let value = tools.inspect(path).await?;
        let container = &value["format"];
        let row = |suffix: &str, title: &str, text: &str| {
            item(&format!("{i}-{suffix}"), title, text, vec![])
        };
        rows.push(row(
            "file",
            &display_name(path),
            &format!(
                "{} · {} seconds · {} bytes · {} bps",
                text(container, "format_name"),
                text(container, "duration"),
                text(container, "size"),
                text(container, "bit_rate")
            ),
        ));
        if let Some(streams) = value["streams"].as_array() {
            for (j, stream) in streams.iter().take(24).enumerate() {
                let dimensions = stream["width"]
                    .as_u64()
                    .zip(stream["height"].as_u64())
                    .map(|(w, h)| format!(" · {w}×{h} · {} fps", text(stream, "avg_frame_rate")))
                    .unwrap_or_default();
                let audio = stream["channels"]
                    .as_u64()
                    .map(|n| format!(" · {n} channels · {} Hz", text(stream, "sample_rate")))
                    .unwrap_or_default();
                rows.push(row(
                    &format!("stream-{j}"),
                    &format!("Stream {} · {}", j + 1, text(stream, "codec_type")),
                    &format!("{}{dimensions}{audio}", text(stream, "codec_name")),
                ));
            }
        }
        if let Some(tags) = container["tags"].as_object() {
            for (j, (key, val)) in tags.iter().take(12).enumerate() {
                let tag = val
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(250)
                    .collect::<String>();
                rows.push(row(&format!("tag-{j}"), key, &tag));
            }
        }
    }
    let _ = ctx;
    Ok(sdk::view(
        "Inspect Media",
        json!({"type":"List","children":rows}),
        vec![action("back", "Choose Files")],
    ))
}

struct StopGuard(Arc<Mutex<Option<watch::Sender<bool>>>>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }
}

async fn work_queue(
    ctx: &ExtensionContext,
    tools: Tools,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    loop {
        if *cancel.borrow() {
            return Ok(());
        }
        let current = update(ctx, |store| {
            if let Some(entry) = store
                .queue
                .iter_mut()
                .find(|entry| entry.status == Status::Pending)
            {
                entry.status = Status::Running;
            }
            Ok(())
        })
        .await?;
        let Some(entry) = current
            .queue
            .into_iter()
            .find(|entry| entry.status == Status::Running)
        else {
            return Ok(());
        };
        let _ = ctx.invalidate();
        let (status, outputs, detail) = tokio::select! {
            biased;
            _ = cancel.wait_for(|stopped| *stopped) => (Status::Cancelled, Vec::new(), String::new()),
            reply = encode(&tools, &entry.job) => match reply {
                Ok(outputs) => (Status::Completed, outputs, String::new()),
                Err(err) => (Status::Failed, Vec::new(), err),
            },
        };
        update(ctx, move |store| {
            if let Some(item) = store.queue.iter_mut().find(|item| item.id == entry.id) {
                item.status = status;
                item.outputs = outputs.clone();
                item.detail = detail;
            }
            if status == Status::Completed {
                push_history(store, history_entry(entry.job, outputs));
            }
            Ok(())
        })
        .await?;
        let _ = ctx.invalidate();
    }
}

impl Adapter {
    async fn list_command(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        let prefs = &payload["preferences"];
        let mut store = read(ctx).await?;
        if command == "queue"
            && store
                .queue
                .iter()
                .any(|entry| entry.status == Status::Running)
        {
            if let Ok(_guard) = self.queue.try_lock() {
                store = update(ctx, |store| {
                    for entry in &mut store.queue {
                        if entry.status == Status::Running {
                            entry.status = Status::Interrupted;
                        }
                    }
                    Ok(())
                })
                .await?;
            }
        }
        if operation != ACTION {
            return Ok(list(command, &store, ""));
        }

        let act = text(payload, "actionId");
        let (verb, key) = act.split_once(':').unwrap_or((act, ""));
        let key = key.to_owned();
        match (command, verb) {
            (_, "refresh") => {}
            ("history", "open") => {
                let entry = store
                    .history
                    .iter()
                    .find(|e| e.id == key)
                    .ok_or("History entry was removed.")?;
                open_output(ctx, &entry.outputs).await?;
            }
            ("history", "rerun") => {
                let entry = store
                    .history
                    .iter()
                    .find(|e| e.id == key)
                    .ok_or("History entry was removed.")?;
                let outputs = encode(&Tools::from_preferences(prefs)?, &entry.job).await?;
                record(ctx, entry.job.clone(), outputs.clone()).await?;
                return Ok(list(command, &read(ctx).await?, &output_message(&outputs)));
            }
            ("history", "clear" | "delete") => {
                store = update(ctx, move |store| {
                    if key.is_empty() {
                        store.history.clear();
                    } else {
                        store.history.retain(|e| e.id != key);
                    }
                    Ok(())
                })
                .await?;
            }
            ("presets", "new" | "edit" | "duplicate") => {
                let mut preset = match verb {
                    "new" => Preset {
                        id: id(),
                        name: String::new(),
                        format: "jpg".into(),
                        quality: None,
                        strip: false,
                    },
                    "edit" => store
                        .presets
                        .iter()
                        .find(|p| p.id == key)
                        .cloned()
                        .ok_or("Preset was removed.")?,
                    _ => built_in_presets()
                        .into_iter()
                        .find(|p| p.id == key)
                        .map(|p| Preset {
                            id: id(),
                            name: format!("{} Copy", p.name),
                            ..p
                        })
                        .ok_or("Unknown built-in preset.")?,
                };
                preset.name.truncate(
                    preset
                        .name
                        .char_indices()
                        .nth(80)
                        .map_or(preset.name.len(), |(end, _)| end),
                );
                state["preset"] = serde_json::to_value(&preset).map_err(|e| e.to_string())?;
                return Ok(preset_form(&preset, None));
            }
            ("presets", "save") => {
                let mut preset: Preset = serde_json::from_value(state["preset"].clone())
                    .map_err(|_| "Open a preset first.")?;
                let values = &payload["formValues"];
                preset.name = text(values, "name").into();
                preset.format = text(values, "format").into();
                if !(1..=80).contains(&preset.name.chars().count())
                    || !OUTPUTS.contains(&preset.format.as_str())
                {
                    return Ok(preset_form(
                        &preset,
                        Some("Enter a name of 1–80 characters and a specific output format."),
                    ));
                }
                preset.quality = quality(text(values, "quality"))?;
                preset.strip = values["strip"] == true;
                store = update(ctx, move |store| {
                    if let Some(existing) = store.presets.iter_mut().find(|p| p.id == preset.id) {
                        *existing = preset;
                    } else {
                        if store.presets.len() >= 24 {
                            return Err("Remove a preset before adding another.".into());
                        }
                        store.presets.push(preset);
                    }
                    Ok(())
                })
                .await?;
                state["preset"] = Value::Null;
            }
            ("presets", "back") => {
                state["preset"] = Value::Null;
            }
            ("presets", "delete") => {
                store = update(ctx, move |store| {
                    store.presets.retain(|p| p.id != key);
                    Ok(())
                })
                .await?;
            }
            ("queue", "run") => {
                if !store.queue.iter().any(|e| e.status == Status::Pending) {
                    return Ok(list(command, &store, "There are no pending jobs."));
                }
                let tools = Tools::from_preferences(prefs)?;
                let guard = self
                    .queue
                    .clone()
                    .try_lock_owned()
                    .map_err(|_| "The queue is already running.")?;
                let (sender, receiver) = watch::channel(false);
                *self.stop.lock().map_err(|e| e.to_string())? = Some(sender);
                let stop = StopGuard(self.stop.clone());
                let work = ctx.clone();
                ctx.spawn(async move {
                    let _guard = guard;
                    let _stop = stop;
                    if let Err(error) = work_queue(&work, tools, receiver).await {
                        let _ = work.emit("log", json!({"level":"error","message":error}));
                    }
                })?;
                return Ok(list(
                    command,
                    &store,
                    "Queue started. Keep this view open while jobs run.",
                ));
            }
            ("queue", "stop") => {
                if store
                    .queue
                    .iter()
                    .any(|e| e.id == key && e.status == Status::Running)
                {
                    if let Some(sender) = self.stop.lock().map_err(|e| e.to_string())?.as_ref() {
                        let _ = sender.send(true);
                    }
                }
                return Ok(list(
                    command,
                    &store,
                    "Stopping the job and pausing the queue.",
                ));
            }
            ("queue", "open") => {
                let entry = store
                    .queue
                    .iter()
                    .find(|e| e.id == key)
                    .ok_or("Queue entry was removed.")?;
                open_output(ctx, &entry.outputs).await?;
            }
            ("queue", "first" | "retry" | "cancel" | "clear") => {
                let verb = verb.to_owned();
                store = update(ctx, move |store| {
                    if verb == "clear" {
                        store.queue.retain(|entry| {
                            matches!(entry.status, Status::Pending | Status::Running)
                        });
                    } else if let Some(index) = store.queue.iter().position(|entry| entry.id == key)
                    {
                        let entry = &mut store.queue[index];
                        match (verb.as_str(), entry.status) {
                            ("retry", Status::Cancelled | Status::Interrupted | Status::Failed) => {
                                entry.status = Status::Pending;
                                entry.detail.clear();
                            }
                            ("cancel", Status::Pending) => entry.status = Status::Cancelled,
                            ("first", Status::Pending) => {
                                let entry = store.queue.remove(index);
                                store.queue.insert(0, entry);
                            }
                            _ => return Err("That queue action is no longer available.".into()),
                        }
                    }
                    Ok(())
                })
                .await?;
            }
            _ => return Ok(sdk::unchanged()),
        }
        Ok(list(command, &store, ""))
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.media-converter"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &[
            "convert", "edit", "history", "inspect", "merge", "presets", "queue",
        ]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !matches!(op, RUN | ACTION | REFRESH) {
                return Ok(sdk::unchanged());
            }
            if matches!(command, "queue" | "history" | "presets") {
                return self.list_command(ctx, command, op, payload, state).await;
            }
            let prefs = &payload["preferences"];
            let store = read(ctx).await?;
            let act = text(payload, "actionId");
            if op == RUN {
                if ctx.granted_capabilities.contains("selection") {
                    if let Ok(selection) = ctx.host("host.selection.read", json!({"kind":"files","includeDirectories":false,"fallbackToCurrentDirectory":false})).await {
                        let files = selection["paths"].as_array().or_else(|| selection.as_array());
                        let paths: Vec<_> = files.into_iter().flatten().filter_map(Value::as_str)
                            .filter(|p| validate_input(Path::new(p)).is_ok()).take(12).collect();
                        state["form"]["files"] = json!(paths);
                    }
                }
                return Ok(form(command, state, prefs, &store, None));
            }
            if act == "back" {
                return Ok(form(command, state, prefs, &store, None));
            }
            if act == "open-latest" {
                let paths: Vec<PathBuf> = serde_json::from_value(state["outputs"].clone())
                    .map_err(|_| "Convert a file first.")?;
                open_output(ctx, &paths).await?;
                return Ok(sdk::unchanged());
            }
            if op != ACTION || act != "submit" {
                return Ok(sdk::unchanged());
            }
            let values = &payload["formValues"];
            state["form"] = values.clone();
            if command == "inspect" {
                return match inspect(ctx, values, prefs).await {
                    Ok(result) => Ok(result),
                    Err(err) => Ok(form(command, state, prefs, &store, Some(&err))),
                };
            }
            let job = match job_from_form(command, values, prefs, &store) {
                Ok(job) => job,
                Err(err) => return Ok(form(command, state, prefs, &store, Some(&err))),
            };
            if command == "convert" && values["enqueue"] == true {
                update(ctx, move |store| {
                    if store.queue.len() >= 24 {
                        return Err("Clear finished jobs before adding more.".into());
                    }
                    store.queue.push(Entry {
                        id: id(),
                        job,
                        status: Status::Pending,
                        outputs: Vec::new(),
                        detail: String::new(),
                    });
                    Ok(())
                })
                .await?;
                return Ok(form(
                    command,
                    state,
                    prefs,
                    &store,
                    Some("Added to Conversion Queue."),
                ));
            }
            let result = match Tools::from_preferences(prefs) {
                Ok(tools) => encode(&tools, &job).await,
                Err(err) => Err(err),
            };
            let message = match result {
                Ok(outputs) => {
                    state["outputs"] = json!(outputs);
                    let summary = output_message(&outputs);
                    match record(ctx, job, outputs).await {
                        Ok(()) => format!("Saved:\n{summary}"),
                        Err(err) => {
                            format!("Saved:\n{summary}\nHistory could not be recorded: {err}")
                        }
                    }
                }
                Err(err) => err,
            };
            Ok(form(command, state, prefs, &store, Some(&message)))
        })
    }
}
