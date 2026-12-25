//! FFmpeg: facts about the files selected in Finder or File Explorer, and a few edits of them,
//! made with the user's own FFmpeg.
mod sound;
mod tools;

use crate::{
    files,
    jobs::{self, Done, Job},
    kit::{self, After, App, Fault, View},
};
use serde_json::{json, Value};
use sound::Loudness;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tools::{words, Info, Sound, Tools};

const STORE: &str = "ffmpeg";
const INSTALL: &str = if cfg!(windows) { "winget install --id Gyan.FFmpeg --exact" } else { "brew install ffmpeg" };
const MOST: usize = 100;
/// The app refuses views above 2 MB; previews are most of it.
const PREVIEWS: usize = 1_300_000;

/// What was found out about files, by path, size and time of change.
#[derive(Default)]
struct Memory {
    loudness: HashMap<String, Loudness>,
    /// An empty text stands for a preview that could not be made.
    previews: HashMap<String, String>,
    working: HashSet<String>,
}

fn memory() -> MutexGuard<'static, Memory> {
    static MEMORY: OnceLock<Mutex<Memory>> = OnceLock::new();
    MEMORY.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Size in bytes, and a key that changes when the file does.
fn version(path: &Path) -> Option<(u64, String)> {
    let data = std::fs::metadata(path).ok().filter(|data| data.is_file())?;
    let changed = data.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
    Some((data.len(), format!("{}|{}|{}", path.to_string_lossy(), data.len(), changed.as_millis())))
}

async fn selected(ctx: &ExtensionContext) -> Vec<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
    strings(&reply)
}

fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(one) if !one.is_empty() => vec![one.clone()],
        Value::Array(many) => many.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => vec![],
    }
}

async fn describe(tools: &Tools, path: String) -> Option<Value> {
    let file = PathBuf::from(&path);
    if !file.is_absolute() {
        return None;
    }
    let known = file.clone();
    let (size, key) = files::blocking(move || Ok(version(&known))).await.ok()??;
    let info = tools::probe(tools, &file).await;
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let sections: Vec<Value> = info.sections.iter().map(|(title, facts)| json!([title, facts])).collect();
    Some(json!({"path": path, "name": name, "size": files::size(size), "key": key, "kind": info.kind, "sound": info.sound.is_some(), "sections": sections}))
}

fn preview_kind(screen: &Value, file: &Value) -> &'static str {
    if file["kind"] == "video" {
        "frame"
    } else if screen["wave"] == "spectrogram" {
        "spectrogram"
    } else {
        "waveform"
    }
}

/// Makes the missing previews one after the other, and draws the view again after each.
fn make_previews(ctx: &ExtensionContext, tools: Tools, screen: &Value) -> Result<(), String> {
    if screen["preview"] == false {
        return Ok(());
    }
    let mut wanted = vec![];
    {
        let mut memory = memory();
        for file in kit::array(&screen["files"]).iter().filter(|f| f["kind"] != "") {
            let kind = preview_kind(screen, file);
            let key = format!("{kind}|{}", kit::text(file, "key"));
            if !memory.previews.contains_key(&key) && memory.working.insert(key.clone()) {
                wanted.push((key, PathBuf::from(kit::text(file, "path")), kind));
            }
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    // If the command is closed in between, the rest can be made another time.
    struct Working(Vec<String>);
    impl Drop for Working {
        fn drop(&mut self) {
            let mut memory = memory();
            self.0.iter().for_each(|key| {
                memory.working.remove(key);
            });
        }
    }
    let working = Working(wanted.iter().map(|(key, ..)| key.clone()).collect());
    let ctx = ctx.clone();
    ctx.clone().spawn(async move {
        let _working = working;
        let folder = ctx.paths.temp_dir.clone();
        let mut used = 0;
        for (key, path, kind) in wanted {
            // More would not fit into the view.
            if used > PREVIEWS {
                break;
            }
            let made = tools::preview(&tools, &path, &folder, kind).await.unwrap_or_default();
            used += made.len();
            memory().previews.insert(key, made);
            let _ = ctx.invalidate();
        }
    })?;
    Ok(())
}

/// A number the user typed, within limits.
fn typed(values: &Value, name: &str, title: &str, low: f64, high: f64) -> Result<f64, Fault> {
    let raw = match &values[name] {
        Value::Number(n) => n.to_string(),
        other => other.as_str().unwrap_or_default().trim().replace(',', "."),
    };
    let value = raw.parse::<f64>().ok().filter(|n| (low..=high).contains(n));
    value.ok_or_else(|| Fault::titled("Check the Form", format!("{title} has to be a number from {low} to {high}.")))
}

/// An edit, with everything the user chose.
#[derive(Clone)]
enum Edit {
    Measure,
    Loudness { target: f64, ceiling: f64, limiter: bool },
    Peak { target: f64, truth: bool },
    Trim { threshold: f64, sides: (bool, bool), keep: f64 },
    Loop,
    Rotate(&'static str),
}

impl Edit {
    fn title(&self) -> &'static str {
        match self {
            Self::Measure => "Measure Loudness",
            Self::Loudness { .. } => "Normalize Loudness",
            Self::Peak { .. } => "Normalize Peak",
            Self::Trim { .. } => "Trim Silence",
            Self::Loop => "Convert to Video Loop",
            Self::Rotate("180") => "Rotate 180°",
            Self::Rotate("left") => "Rotate Left",
            Self::Rotate(_) => "Rotate Right",
        }
    }

    fn from_form(kind: &str, values: &Value) -> Result<Self, Fault> {
        Ok(match kind {
            "loudness" => Self::Loudness {
                target: typed(values, "target", "The target", -70.0, 0.0)?,
                ceiling: typed(values, "ceiling", "The ceiling", -20.0, 0.0)?,
                limiter: values["over"] == "limit",
            },
            "peak" => Self::Peak { target: typed(values, "target", "The target", -60.0, 0.0)?, truth: values["peak"] == "true" },
            _ => {
                let side = kit::text(values, "where");
                Self::Trim {
                    threshold: typed(values, "threshold", "The threshold", -120.0, -10.0)?,
                    sides: (side != "end", side != "start"),
                    keep: typed(values, "keep", "The part to keep", 0.0, 5000.0)? / 1000.0,
                }
            }
        })
    }
}

/// Side lengths of a result have to be even for the usual video formats.
fn rotation(turn: &str, info: &Info) -> String {
    let filter = match turn {
        "180" => "hflip,vflip",
        "left" => "transpose=2",
        _ => "transpose=1",
    };
    let odd = info.width % 2 == 1 || info.height % 2 == 1;
    format!("{filter}{}", if odd { ",scale=trunc(iw/2)*2:trunc(ih/2)*2" } else { "" })
}

/// A silent, small, widely playable clip whose shorter side has 1080 pixels.
const LOOP: [&str; 26] = [
    "-map", "0:v:0", "-an", "-c:v", "libx264", "-preset", "veryslow", "-b:v", "4000k", "-profile:v", "main", "-level:v", "4.0", "-pix_fmt", "yuv420p", "-vf",
    "scale=trunc(ih*dar/2)*2:trunc(ih/2)*2,setsar=1,scale=w='if(lte(iw,ih),1080,-2)':h='if(lte(iw,ih),-2,1080)'",
    "-color_trc", "bt709", "-write_tmcd", "0", "-fflags", "+bitexact", "-movflags", "+faststart", "-sn",
];

async fn work(tools: Tools, file: PathBuf, edit: Edit, job: Job) -> Result<Done, String> {
    let known = file.clone();
    let (_, key) = files::blocking(move || version(&known).ok_or_else(|| "The file is no longer there".into())).await?;
    let info = tools::probe(&tools, &file).await;
    let progress = |fraction: f64| job.progress(fraction);
    let sound: Result<&Sound, String> = info.sound.as_ref().ok_or_else(|| "This file has no sound".into());
    let video = || if info.kind == "video" { Ok(()) } else { Err("This file has no video".to_owned()) };
    let (path, message) = match edit {
        Edit::Measure => {
            let found = sound::measure(&tools, &file, sound?, progress).await?;
            memory().loudness.insert(key, found);
            return Ok(Done { message: format!("{}, true peak {}", sound::db(found.integrated, "LUFS"), sound::db(found.true_peak, "dBTP")), path: None });
        }
        Edit::Loudness { target, ceiling, limiter } => sound::normalize_loudness(&tools, &file, sound?, target, ceiling, limiter, progress).await?,
        Edit::Peak { target, truth } => sound::normalize_peak(&tools, &file, sound?, target, truth, progress).await?,
        Edit::Trim { threshold, sides, keep } => sound::trim(&tools, &file, sound?, threshold, sides, keep, progress).await?,
        Edit::Loop => {
            video()?;
            let draft = tools::draft(&tools, &file, words(&LOOP), Some("mp4"), info.duration, progress).await?;
            (tools::keep(draft, &file, "videoloop", Some("mp4")).await?, "Converted".into())
        }
        Edit::Rotate(turn) => {
            video()?;
            let options = words(&["-map", "0:v:0", "-map", "0:a?", "-c:a", "copy", "-vf", &rotation(turn, &info)]);
            let draft = tools::draft(&tools, &file, options, None, info.duration, progress).await?;
            (tools::keep(draft, &file, &format!("rotate_{turn}"), None).await?, "Rotated".into())
        }
    };
    Ok(Done { message, path: Some(path.to_string_lossy().into_owned()) })
}

struct Media;

/// Facts of a file in the order of the side panel. A heading has no value.
fn facts(file: &Value) -> Vec<(String, String)> {
    let mut list = vec![];
    let pair = |fact: &Value| (fact[0].as_str().unwrap_or_default().to_owned(), fact[1].as_str().unwrap_or_default().to_owned());
    for section in kit::array(&file["sections"]) {
        list.push((section[0].as_str().unwrap_or_default().to_owned(), String::new()));
        list.extend(kit::array(&section[1]).iter().map(pair));
    }
    if let Some(found) = memory().loudness.get(kit::text(file, "key")) {
        list.push(("Loudness (EBU R128)".into(), String::new()));
        list.extend(found.facts());
    }
    list
}

fn as_text(file: &Value) -> String {
    let mut text = format!("# File Info\n\n- File Name: {}\n- File Path: {}\n- File Size: {}\n", kit::text(file, "name"), kit::text(file, "path"), kit::text(file, "size"));
    for (name, value) in facts(file) {
        text.push_str(&if value.is_empty() { format!("\n# {name}\n\n") } else { format!("- {name}: {value}\n") });
    }
    text
}

impl Media {
    fn missing(&self, view: &mut View) -> Value {
        let ids = vec![
            view.action("Check Again", "refresh", Value::Null),
            kit::copy(view, "Copy Install Command", INSTALL, "Command Copied"),
            view.action("Open FFmpeg Website", "open", "https://ffmpeg.org/download.html"),
        ];
        let markdown = format!("# FFmpeg Is Needed\n\nThis extension uses the programs `ffmpeg` and `ffprobe`, which are not installed or not on your PATH. Install them with:\n\n```\n{INSTALL}\n```\n\nThen choose **Check Again**.");
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    }

    fn form(&self, screen: &Value, view: &mut View) -> Value {
        let kind = kit::text(screen, "form");
        let submit = |view: &mut View, title: &str| json!([view.submit(title, "submit", Value::Null)]);
        let number = |id: &str, title: &str, default: &str, info: &str| kit::field("TextField", id, title, screen, default, json!({"info": info, "placeholder": default}));
        let name = kit::describe("File", kit::text(screen, "name"));
        let (ids, fields) = match kind {
            "choose" => (submit(view, "Show Files"), vec![ui::node("Form.FilePicker", json!({"id": "files", "title": "Files", "allowMultipleSelection": true, "canChooseDirectories": false, "canChooseFiles": true}), vec![])]),
            "loudness" => (
                submit(view, "Normalize Loudness"),
                vec![
                    name,
                    number("target", "Target (LUFS)", "-14", "Streaming services use about -14, broadcasting -23."),
                    number("ceiling", "Peak Ceiling (dBTP)", "-1", "No peak will be higher than this."),
                    kit::field("Dropdown", "over", "If Peaks Are Too High", screen, "stop", json!({"options": [["stop", "Stop and Tell Me"], ["limit", "Use Limiter"]], "info": "The limiter reaches the target by changing the dynamics."})),
                ],
            ),
            "peak" => (
                submit(view, "Normalize Peak"),
                vec![
                    name,
                    number("target", "Target Peak (dB)", "-1", "The loudest point of the file will have this level."),
                    kit::field("Dropdown", "peak", "Kind of Peak", screen, "sample", json!({"options": [["sample", "Sample Peak (dBFS)"], ["true", "True Peak (dBTP)"]]})),
                ],
            ),
            _ => (
                submit(view, "Trim Silence"),
                vec![
                    name,
                    kit::field("Dropdown", "where", "Where", screen, "both", json!({"options": [["both", "Start and End"], ["start", "Start"], ["end", "End"]]})),
                    number("threshold", "Threshold (dBFS)", "-60", "Everything quieter counts as silence."),
                    number("keep", "Silence to Keep (ms)", "0", "This much stays at each end that is cut."),
                ],
            ),
        };
        ui::node("Form", json!({"actionIds": ids}), fields)
    }

    fn actions(&self, screen: &Value, file: &Value, view: &mut View) -> Vec<String> {
        let mut ids = vec![];
        let path = &file["path"];
        if file["sound"] == true {
            ids.push(view.action("Measure Loudness", "edit", json!({"path": path, "edit": "measure"})));
        }
        if file["kind"] == "audio" {
            for (title, form) in [("Normalize Loudness…", "loudness"), ("Normalize Peak…", "peak"), ("Trim Silence…", "trim")] {
                ids.push(view.action(title, "form", json!({"form": form, "path": path, "name": file["name"]})));
            }
        }
        if file["kind"] == "video" {
            for (title, edit) in [("Convert to Video Loop", "loop"), ("Rotate 180°", "180"), ("Rotate Left", "left"), ("Rotate Right", "right")] {
                ids.push(view.action(title, "edit", json!({"path": path, "edit": edit})));
            }
        }
        ids.push(kit::copy(view, "Copy File Info", &as_text(file), "File Info Copied"));
        ids.push(kit::copy(view, "Copy File Path", kit::text(file, "path"), "File Path Copied"));
        self.settings(screen, view, &mut ids);
        ids
    }

    fn settings(&self, screen: &Value, view: &mut View, ids: &mut Vec<String>) {
        let only = screen["only"] == true;
        ids.push(view.action(if only { "Show All Files" } else { "Show Only Supported Files" }, "set", json!(["only", !only])));
        let shown = screen["preview"] != false;
        ids.push(view.action(if shown { "Hide Preview Image" } else { "Show Preview Image" }, "set", json!(["preview", !shown])));
        let (title, kind) = if screen["wave"] == "spectrogram" { ("Preview Sound as Waveform", "waveform") } else { ("Preview Sound as Spectrogram", "spectrogram") };
        ids.push(view.action(title, "set", json!(["wave", kind])));
        ids.push(view.action("Choose Files…", "push", json!({"form": "choose"})));
        ids.push(kit::refresh(view));
    }
}

impl App for Media {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["form"].is_string() {
            return Ok(());
        }
        let found = files::blocking(|| Ok(tools::find())).await?;
        screen["missing"] = json!(found.is_none());
        let Some(tools) = found else { return Ok(()) };
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        for name in ["preview", "wave"] {
            screen[name] = saved[name].clone();
        }
        let mut paths = strings(&screen["picked"].take());
        if paths.is_empty() {
            paths = selected(ctx).await;
        }
        if paths.is_empty() {
            // The selection may be gone by now; the files shown before are still of interest.
            paths = kit::array(&screen["files"]).iter().map(|f| kit::text(f, "path").to_owned()).collect();
        }
        screen["left"] = json!(paths.len().saturating_sub(MOST));
        paths.truncate(MOST);
        let described = kit::fan_out(paths, 4, |path| {
            let tools = tools.clone();
            async move { describe(&tools, path).await }
        })
        .await;
        screen["files"] = described.into_iter().flatten().collect();
        make_previews(ctx, tools, screen)?;
        Ok(())
    }

    async fn tick(&self, _: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        // A form must not lose what is being typed.
        Ok(if screen["form"].is_string() { After::Stay } else { After::Redraw })
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "FFmpeg".to_owned();
        if screen["form"].is_string() {
            return (title, self.form(screen, view));
        }
        if screen["missing"] == true {
            return (title, self.missing(view));
        }
        let mut budget = PREVIEWS;
        let mut rows = vec![];
        for file in kit::array(&screen["files"]) {
            let kind = kit::text(file, "kind");
            if screen["only"] == true && kind.is_empty() {
                continue;
            }
            let ids = self.actions(screen, file, view);
            let mut row = kit::row(kit::text(file, "path"), kit::text(file, "name"), "", "raycast-document", &[], ids);
            let label = match (kind, file["sound"] == true) {
                ("video", true) => "Video",
                ("video", false) => "Video, No Audio",
                ("audio", _) => "Audio",
                _ => "Not a media file FFmpeg can read",
            };
            let mut list = vec![("Type".to_owned(), label.to_owned())];
            list.extend([("Size", "size"), ("File Name", "name"), ("File Path", "path")].map(|(name, key)| (name.to_owned(), kit::text(file, key).to_owned())));
            list.extend(facts(file));
            let preview = memory().previews.get(&format!("{}|{}", preview_kind(screen, file), kit::text(file, "key"))).cloned().unwrap_or_default();
            let mut markdown = String::new();
            if screen["preview"] != false && !preview.is_empty() && preview.len() <= budget {
                budget -= preview.len();
                markdown = format!("![Preview]({preview})");
            }
            kit::aside(&mut row, &markdown, &list);
            rows.push(row);
        }
        let mut children: Vec<Value> = jobs::section(kit::text(screen, "session"), view, true).into_iter().collect();
        if rows.is_empty() {
            let mut ids = vec![view.action("Choose Files…", "push", json!({"form": "choose"}))];
            self.settings(screen, view, &mut ids);
            let place = if cfg!(windows) { "File Explorer" } else { "Finder" };
            children.push(ui::empty("List.EmptyView", "No Files Selected", &format!("Select files in {place} and choose Refresh, or choose them here."), &ids));
        } else {
            let left = screen["left"].as_u64().unwrap_or(0);
            let name = if left > 0 { format!("Selected Files (first {MOST}, {left} more not shown)") } else { "Selected Files".into() };
            children.push(ui::section(&name, rows));
        }
        (title, ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter files"}), children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let session = kit::text(payload, "sessionId");
        let edit = match verb {
            "set" => {
                let (name, value) = (data[0].as_str().unwrap_or_default().to_owned(), data[1].clone());
                screen[&name] = value.clone();
                if name != "only" {
                    sdk::update_store(ctx, STORE, move |store| {
                        store[&name] = value;
                        Ok(())
                    })
                    .await?;
                    if let Some(tools) = files::blocking(|| Ok(tools::find())).await? {
                        make_previews(ctx, tools, screen)?;
                    }
                }
                return Ok(After::Redraw);
            }
            "form" => {
                let mut form = data;
                let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                form["values"] = saved["forms"][kit::text(&form, "form")].clone();
                return Ok(After::Push(form));
            }
            "submit" => {
                let (kind, values) = (kit::text(screen, "form").to_owned(), payload["formValues"].clone());
                if kind == "choose" {
                    let paths = strings(&values["files"]);
                    if paths.is_empty() {
                        return Err(Fault::titled("Check the Form", "Choose at least one file."));
                    }
                    *screen = json!({"picked": paths, "session": session});
                    return Ok(After::Reload);
                }
                screen["values"] = values.clone();
                let edit = Edit::from_form(&kind, &values)?;
                kit::change(ctx, STORE, move |store| {
                    if !store["forms"].is_object() {
                        store["forms"] = json!({});
                    }
                    store["forms"][kind] = values;
                    Ok(())
                })
                .await?;
                edit
            }
            _ => match kit::text(&data, "edit") {
                "measure" => Edit::Measure,
                "loop" => Edit::Loop,
                "180" => Edit::Rotate("180"),
                "left" => Edit::Rotate("left"),
                "right" => Edit::Rotate("right"),
                _ => return Ok(After::Redraw),
            },
        };
        let path = PathBuf::from(if verb == "submit" { kit::text(screen, "path") } else { kit::text(&data, "path") });
        let tools = files::blocking(|| Ok(tools::find())).await?.ok_or("FFmpeg can no longer be found")?;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        jobs::start(ctx, session, &format!("{}: {name}", edit.title()), move |job| work(tools, path, edit, job))?;
        Ok(if verb == "submit" { After::Back("Started".into(), name) } else { After::Redraw })
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Media, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_numbers_are_checked() {
        let form = |kind: &str, values: Value| Edit::from_form(kind, &values);
        assert!(matches!(form("loudness", json!({"target": "-14,5", "ceiling": "-1", "over": "limit"})), Ok(Edit::Loudness { target, limiter: true, .. }) if target == -14.5));
        assert!(matches!(form("trim", json!({"threshold": "-60", "keep": "250", "where": "end"})), Ok(Edit::Trim { sides: (false, true), keep, .. }) if keep == 0.25));
        assert!(matches!(form("peak", json!({"target": -3, "peak": "true"})), Ok(Edit::Peak { truth: true, .. })));
        for bad in [json!({"target": "3"}), json!({"target": "привет"}), json!({"target": "NaN"}), json!({})] {
            assert!(form("peak", bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn rotations_keep_even_sides() {
        let info = |width, height| Info { width, height, ..Info::default() };
        assert_eq!(rotation("left", &info(640, 480)), "transpose=2");
        assert_eq!(rotation("180", &info(641, 480)), "hflip,vflip,scale=trunc(iw/2)*2:trunc(ih/2)*2");
    }

    #[test]
    fn facts_become_text() {
        let file = json!({"name": "Клип.mov", "path": "/a/Клип.mov", "size": "1 B", "key": "none", "sections": [["Video Stream 1", [["FPS", "30"]]]]});
        assert!(as_text(&file).ends_with("- File Size: 1 B\n\n# Video Stream 1\n\n- FPS: 30\n"));
        assert_eq!(strings(&json!(["a", 1, "b"])), ["a", "b"]);
    }
}
