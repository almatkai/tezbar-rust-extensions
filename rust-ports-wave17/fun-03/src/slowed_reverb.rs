//! Slowed, reverb and nightcore versions of audio files, made by the installed SoX program.
//!
//! SoX works in a temporary folder. Only a finished result is moved next to the original, under a
//! name that is still free.
use crate::{files::{self, Stopped}, kit::{self, text, After, App, Fault, View}};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FORMATS: [&str; 3] = ["mp3", "wav", "flac"];
const ENDINGS: [&str; 9] = ["mp3", "wav", "flac", "ogg", "aiff", "aif", "m4a", "aac", "mp4"];
/// The app ends a command after five minutes; this leaves time to clean up and to answer.
const PATIENCE: Duration = Duration::from_secs(280);

struct Preset {
    id: &'static str,
    title: &'static str,
    /// The SoX effect that changes the speed.
    rate: Option<&'static str>,
    reverb: bool,
}

const PRESETS: [Preset; 6] = [
    Preset { id: "slowed-reverb", title: "Slowed + Reverb", rate: Some("speed"), reverb: true },
    Preset { id: "slowed", title: "Slowed", rate: Some("speed"), reverb: false },
    Preset { id: "reverb", title: "Reverb", rate: None, reverb: true },
    Preset { id: "nightcore", title: "Nightcore", rate: Some("speed"), reverb: false },
    Preset { id: "tempo", title: "Tempo (Keep Pitch)", rate: Some("tempo"), reverb: false },
    Preset { id: "convert", title: "Format Only", rate: None, reverb: false },
];

fn preset(id: &str) -> &'static Preset {
    PRESETS.iter().find(|preset| preset.id == id).unwrap_or(&PRESETS[0])
}

fn default_speed(payload: &Value, preset: &Preset) -> String {
    let (name, usual) = if preset.id == "nightcore" { ("defaultNightcoreSpeed", "1.2") } else { ("defaultSlowedSpeed", "0.8") };
    let set = kit::preference(payload, name);
    if set.is_empty() { usual.into() } else { set }
}

fn default_format(payload: &Value) -> String {
    let set = &payload["preferences"]["defaultOutputFormat"];
    // The manifest has one default for each system; the app may hand over both.
    let system = if cfg!(windows) { "Windows" } else { "macOS" };
    let chosen = set.as_str().or_else(|| set[system].as_str()).unwrap_or_default();
    if FORMATS.contains(&chosen) { chosen.into() } else if cfg!(windows) { "wav".into() } else { "mp3".into() }
}

/// What to do with every file.
#[derive(Debug, PartialEq)]
struct Job {
    /// The part of the new name that says what was done.
    mark: &'static str,
    format: String,
    effects: Vec<String>,
    folder: Option<PathBuf>,
}

/// A number between `low` and `high`, as SoX reads it.
fn amount(raw: &str, low: f64, high: f64) -> Option<String> {
    let value: f64 = raw.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && (low..=high).contains(&value)).then(|| value.to_string())
}

/// `speed` and `reverb` are what the user typed; the fault names the field.
fn job(preset: &'static Preset, format: &str, speed: &str, reverb: &str, folder: Option<PathBuf>) -> Result<Job, (&'static str, String)> {
    if !FORMATS.contains(&format) {
        return Err(("format", "Choose MP3, WAV or FLAC.".into()));
    }
    let mut effects = vec![];
    if let Some(effect) = preset.rate {
        let speed = amount(speed, 0.5, 2.0).ok_or(("speed", "Enter a speed between 0.5 and 2.".to_owned()))?;
        effects.extend([effect.to_owned(), speed]);
    }
    if preset.reverb {
        let reverb = amount(reverb, 0.0, 100.0).ok_or(("reverb", "Enter a reverb amount between 0 and 100.".to_owned()))?;
        if reverb != "0" {
            // Damping, room size, stereo depth, delay before the reverb and its gain.
            effects.extend(["reverb", &reverb, "50", "100", "100", "20", "0"].map(str::to_owned));
        }
    }
    let mark = if preset.id == "convert" { "converted" } else { preset.id };
    Ok(Job { mark, format: format.into(), effects, folder })
}

fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ENDINGS.contains(&e.to_lowercase().as_str()))
}

/// The files once each, in the order given.
fn inputs(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let mut unique: Vec<PathBuf> = vec![];
    for path in paths {
        if !path.is_absolute() {
            return Err("Use full paths to files on this computer.".into());
        }
        // `components` leaves out doubled separators and single dots.
        let path: PathBuf = path.components().collect();
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    if unique.is_empty() { Err("Choose at least one audio file.".into()) } else { Ok(unique) }
}

fn sox(payload: &Value) -> Result<PathBuf, Fault> {
    let own = kit::preference(payload, "customSoxPath");
    let mut more = vec![];
    if cfg!(windows) {
        for root in ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os) {
            more.extend(["SoX", "sox-14-4-2"].map(|folder| Path::new(&root).join(folder)));
        }
    }
    let found = files::at(Path::new(&own)).or_else(|| files::find("sox", &more));
    found.ok_or_else(|| {
        let install = if cfg!(windows) { "winget install --id ChrisBagwell.SoX -e" } else { "brew install sox" };
        Fault::setup("SoX Was Not Found", format!("This extension needs the free program SoX. Install it with \"{install}\", or enter its path in the extension settings."))
    })
}

/// The Windows version of SoX reads only plain and short paths.
fn needs_a_copy(path: &Path) -> bool {
    cfg!(windows) && path.to_str().is_none_or(|path| path.len() >= 260 || !path.bytes().all(|b| (0x20..=0x7e).contains(&b)))
}

/// The arguments for SoX, which runs in the temporary folder.
fn arguments(source: &Path, job: &Job) -> Vec<std::ffi::OsString> {
    // Errors only, no clipping, and no file name patterns.
    let mut list: Vec<std::ffi::OsString> = ["-V1", "-G", "--no-glob"].map(Into::into).to_vec();
    list.push(source.into());
    let encoding: &[&str] = if job.format == "mp3" { &["-C", "320", "-r", "44100", "-c", "2"] } else { &["-b", "24"] };
    list.extend(encoding.iter().map(Into::into));
    list.push(format!("render.{}", job.format).into());
    list.extend(job.effects.iter().map(Into::into));
    list
}

async fn render(sox: &Path, input: &Path, job: &Job, until: Instant) -> Result<PathBuf, String> {
    if !is_audio(input) {
        return Err("This kind of file is not supported.".into());
    }
    if !input.is_file() {
        return Err("The audio file could not be found.".into());
    }
    // It is removed with everything in it, also when the command is ended early.
    let room = tempfile::Builder::new().prefix("tezbar-audio-").tempdir().map_err(|error| format!("No temporary folder could be made: {error}"))?;
    let source = if needs_a_copy(input) {
        let ending = input.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let staged = PathBuf::from(format!("input.{ending}"));
        let (from, to) = (input.to_owned(), room.path().join(&staged));
        kit::blocking(move || std::fs::hard_link(&from, &to).or_else(|_| std::fs::copy(&from, &to).map(|_| ())).map_err(|error| format!("The file could not be read: {error}"))).await?;
        staged
    } else {
        input.to_owned()
    };
    let mut command = files::command(sox);
    // Options of the user for SoX could change the result or name other files.
    command.args(arguments(&source, job)).current_dir(room.path()).env_remove("SOX_OPTS");
    let left = until.saturating_duration_since(Instant::now());
    let (status, errors) = files::run(command, left).await.map_err(|stopped| match stopped {
        Stopped::NotStarted => "SoX could not be started. Check its path in the extension settings.",
        Stopped::TooLong => "SoX needed more than the five minutes a command may take. Try fewer or shorter files at once.",
    })?;
    if !status.success() {
        let why = kit::line(&errors);
        return Err(if why.is_empty() { "SoX ended without a result.".into() } else { kit::clip(&why, 300) });
    }
    let made = room.path().join(format!("render.{}", job.format));
    let folder = job.folder.clone().or_else(|| input.parent().map(Path::to_owned)).unwrap_or_default();
    let stem = input.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (mark, format) = (job.mark, job.format.clone());
    kit::blocking(move || {
        let mut from = std::fs::File::open(&made).map_err(|_| "SoX did not write a file.")?;
        let mut file = files::started(&folder)?;
        std::io::copy(&mut from, &mut file).map_err(|error| format!("Could not save the file: {error}"))?;
        files::settle(file, &folder, |n| if n == 0 { format!("{stem}-{mark}.{format}") } else { format!("{stem}-{mark}-{}.{format}", n + 1) })
    })
    .await
}

struct Done {
    input: PathBuf,
    result: Result<PathBuf, String>,
}

async fn process(payload: &Value, paths: Vec<PathBuf>, job: &Job) -> Result<Vec<Done>, Fault> {
    let paths = inputs(paths).map_err(|error| Fault::titled("No Audio Files", error))?;
    let sox = sox(payload)?;
    let until = Instant::now() + PATIENCE;
    let mut done = vec![];
    for input in paths {
        let result = render(&sox, &input, job, until).await;
        done.push(Done { input, result });
    }
    Ok(done)
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

// ---- Commands without a view ----

/// Files selected in Finder or File Explorer. Having no selection is not an error.
async fn selected(ctx: &ExtensionContext) -> Vec<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
    kit::array(&reply).iter().filter_map(Value::as_str).chain(reply.as_str()).map(PathBuf::from).filter(|path| is_audio(path)).collect()
}

async fn generate(ctx: &ExtensionContext, payload: &Value, preset: &'static Preset) -> CoreResult {
    let chosen = selected(ctx).await;
    if chosen.is_empty() {
        let launch = json!({"commandName": "process-audio", "launchContext": {"preset": preset.id}});
        ui::checked(ctx.host("host.window.launchCommand", launch).await?, "Tezbar could not open Process Audio")?;
        return Ok(sdk::no_view("Choose the audio files"));
    }
    let job = job(preset, &default_format(payload), &default_speed(payload, preset), "50", None).map_err(|(_, error)| error)?;
    let done = process(payload, chosen, &job).await?;
    let saved: Vec<&PathBuf> = done.iter().filter_map(|d| d.result.as_ref().ok()).collect();
    let failed: Vec<(&Path, &str)> = done.iter().filter_map(|d| Some((d.input.as_path(), d.result.as_ref().err()?.as_str()))).collect();
    let summary = format!("Saved {}", kit::count(saved.len(), "audio file"));
    match (failed.first(), saved.as_slice()) {
        (Some((input, error)), _) => Err(format!("{summary}, {} failed. {}: {error}", failed.len(), name(input))),
        (None, [one]) => Ok(sdk::no_view(&format!("Saved {}", name(one)))),
        _ => Ok(sdk::no_view(&format!("{summary} beside the originals"))),
    }
}

// ---- The form and its results ----

struct Studio<'a>(&'a Value);

impl Studio<'_> {
    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let chosen = preset(text(screen, "preset"));
        let typed = |id: &str| screen["values"][id].clone();
        let field = |kind: &str, id: &str, title: &str, value: Value, extra: Value, options: Vec<Value>| {
            let mut props = json!({"id": id, "title": title, "defaultValue": value});
            for (key, value) in extra.as_object().into_iter().flatten() {
                props[key] = value.clone();
            }
            if screen["wrong"] == id {
                props["error"] = screen["why"].clone();
            }
            ui::node(&format!("Form.{kind}"), props, options)
        };
        let option = |value: &str, title: &str| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
        // The choice of a preset draws the form again; its route keeps one name, so none gets lost.
        view.routes.insert("preset".into(), json!({"verb": "preset", "data": null}));
        let mut fields = vec![
            field("FilePicker", "files", "Audio Files", if typed("files").is_array() { typed("files") } else { json!([]) }, json!({"allowMultipleSelection": true, "canChooseDirectories": false}), vec![]),
            field("Dropdown", "preset", "Preset", json!(chosen.id), json!({"value": chosen.id, "actionId": "preset"}), PRESETS.iter().map(|p| option(p.id, p.title)).collect()),
        ];
        if chosen.rate.is_some() {
            fields.push(field("TextField", "speed", "Speed Multiplier", typed("speed"), json!({"placeholder": "0.8", "info": "From 0.5 to 2. With 0.8 the song plays at 80% of its speed."}), vec![]));
        }
        if chosen.reverb {
            fields.push(field("TextField", "reverb", "Reverb Amount", typed("reverb"), json!({"placeholder": "50", "info": "A percentage from 0 to 100."}), vec![]));
        }
        fields.push(field("Dropdown", "format", "Output Format", typed("format"), json!({}), FORMATS.iter().map(|f| option(f, &f.to_uppercase())).collect()));
        let hint = if cfg!(windows) { "Full path of a folder" } else { "Full path of a folder, or ~/Music" };
        fields.push(field("TextField", "outputDirectory", "Output Folder", typed("outputDirectory"), json!({"placeholder": hint, "info": "Leave it empty to save each new file beside its original."}), vec![]));
        let id = view.submit("Process Audio", "process", Value::Null);
        ("Process Audio".into(), ui::node("Form", json!({"actionIds": [id]}), fields))
    }

    fn results(screen: &Value, view: &mut View) -> (String, Value) {
        let mut sections = vec![];
        let saved = kit::array(&screen["saved"]);
        if !saved.is_empty() {
            let rows = saved.iter().enumerate().map(|(index, raw)| {
                let raw = raw.as_str().unwrap_or_default();
                let path = Path::new(raw);
                let ids = vec![
                    view.action("Open Audio File", "open-file", raw),
                    view.action(&format!("Show in {}", kit::FILES), "reveal", raw),
                    kit::copy(view, "Copy Output Path", raw, "Path copied"),
                ];
                kit::row(&format!("saved-{index}"), &name(path), &path.parent().unwrap_or(path).to_string_lossy(), "🎵", &[], ids)
            });
            sections.push(kit::section("Saved", &saved.len().to_string(), rows.collect()));
        }
        let failed = kit::array(&screen["failed"]);
        if !failed.is_empty() {
            let rows = failed.iter().enumerate().map(|(index, entry)| {
                let (input, error) = (text(entry, "input"), text(entry, "error"));
                let ids = vec![kit::copy(view, "Copy Error", &format!("{input}\n{error}"), "Error copied")];
                kit::row(&format!("failed-{index}"), &name(Path::new(input)), error, "raycast-exclamationmark", &[], ids)
            });
            sections.push(kit::section("Failed", &failed.len().to_string(), rows.collect()));
        }
        ("Audio Results".into(), ui::node("List", json!({"searchBarPlaceholder": "Filter results"}), sections))
    }

    async fn submit(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let chosen = preset(text(screen, "preset"));
        kit::set(screen, "values", values.clone());
        kit::set(screen, "wrong", Value::Null);
        let mut refuse = |field: &str, why: String| {
            kit::set(screen, "wrong", field);
            kit::set(screen, "why", why.clone());
            Fault::titled("Check the Form", why)
        };
        let raw = text(values, "outputDirectory");
        let folder = match files::folder(raw) {
            _ if raw.trim().is_empty() => None,
            Some(folder) if folder.is_dir() => Some(folder),
            _ => return Err(refuse("outputDirectory", "Enter the full path of a folder that exists.".into())),
        };
        let or = |id: &str, usual: String| if text(values, id).trim().is_empty() { usual } else { text(values, id).to_owned() };
        let (speed, reverb) = (or("speed", default_speed(self.0, chosen)), or("reverb", "50".into()));
        let job = job(chosen, text(values, "format"), &speed, &reverb, folder).map_err(|(field, why)| refuse(field, why))?;
        let chosen_files = &values["files"];
        let paths: Vec<PathBuf> = kit::array(chosen_files).iter().filter_map(Value::as_str).chain(chosen_files.as_str()).map(PathBuf::from).collect();
        if paths.is_empty() {
            return Err(refuse("files", "Choose at least one audio file.".into()));
        }
        let done = process(payload, paths, &job).await?;
        let saved: Vec<Value> = done.iter().filter_map(|d| Some(json!(d.result.as_ref().ok()?.to_string_lossy()))).collect();
        let failed: Vec<Value> = done.iter().filter_map(|d| Some(json!({"input": d.input.to_string_lossy(), "error": d.result.as_ref().err()?}))).collect();
        Ok(After::Push(json!({"saved": saved, "failed": failed})))
    }
}

impl App for Studio<'_> {
    fn home(&self) -> Value {
        let chosen = preset(text(&self.0["launchContext"], "preset"));
        json!({"preset": chosen.id, "values": {"speed": default_speed(self.0, chosen), "reverb": "50", "format": default_format(self.0), "outputDirectory": ""}})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["saved"].is_array() { Self::results(screen, view) } else { self.form(screen, view) }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "process" {
            return self.submit(payload, screen).await;
        }
        let given = &payload["formValues"];
        let wanted = [text(given, "value"), text(given, "preset")].into_iter().find(|id| PRESETS.iter().any(|p| p.id == *id));
        let Some(wanted) = wanted else { return Ok(After::Stay) };
        // The other fields keep what was typed; the speed follows the preset.
        let mut values = screen["values"].clone();
        for (id, value) in given.as_object().into_iter().flatten().filter(|(id, _)| *id != "value") {
            kit::set(&mut values, id, value.clone());
        }
        kit::set(&mut values, "speed", default_speed(self.0, preset(wanted)));
        kit::set(screen, "values", values);
        kit::set(screen, "preset", wanted);
        kit::set(screen, "wrong", Value::Null);
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(id) = command.strip_prefix("generate-") else {
        return kit::serve(&Studio(payload), ctx, op, payload, state).await;
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    generate(ctx, payload, preset(id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effects(id: &str, speed: &str, reverb: &str) -> Result<String, &'static str> {
        job(preset(id), "wav", speed, reverb, None).map(|job| job.effects.join(" ")).map_err(|(field, _)| field)
    }

    #[test]
    fn presets_become_effects() {
        assert_eq!(effects("slowed-reverb", "0.8", "50").unwrap(), "speed 0.8 reverb 50 50 100 100 20 0");
        assert_eq!(effects("slowed", "0,85", "ignored").unwrap(), "speed 0.85");
        assert_eq!(effects("reverb", "ignored", "100").unwrap(), "reverb 100 50 100 100 20 0");
        assert_eq!(effects("slowed-reverb", "2", "0").unwrap(), "speed 2");
        assert_eq!(effects("tempo", "1.50", "").unwrap(), "tempo 1.5");
        assert_eq!(effects("convert", "", "").unwrap(), "");
        for bad in ["0.49", "2.1", "", "NaN", "inf", "быстро", "1; rm"] {
            assert_eq!(effects("nightcore", bad, ""), Err("speed"), "{bad}");
        }
        for bad in ["-1", "101", "🎵"] {
            assert_eq!(effects("reverb", "", bad), Err("reverb"), "{bad}");
        }
        assert_eq!(job(preset("slowed"), "exe", "1", "", None).unwrap_err().0, "format");
    }

    #[test]
    fn sox_gets_a_list_of_arguments() {
        let job = job(preset("slowed"), "mp3", "0.8", "", None).unwrap();
        let list: Vec<String> = arguments(Path::new("/srv/a b; c.wav"), &job).iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(list, ["-V1", "-G", "--no-glob", "/srv/a b; c.wav", "-C", "320", "-r", "44100", "-c", "2", "render.mp3", "speed", "0.8"]);
        assert_eq!(super::job(preset("convert"), "flac", "", "", None).unwrap().mark, "converted");
    }

    #[test]
    fn files_are_checked() {
        let root = std::env::temp_dir();
        let (a, b) = (root.join("a.mp3"), root.join("Б.FLAC"));
        assert_eq!(inputs(vec![a.clone(), b.clone(), root.join(".").join("a.mp3")]).unwrap(), [a.clone(), b.clone()]);
        assert!(inputs(vec![]).is_err() && inputs(vec!["a.mp3".into()]).is_err());
        assert!(is_audio(&a) && is_audio(&b) && !is_audio(Path::new("/srv/a.txt")) && !is_audio(Path::new("/srv/mp3")));
        assert_eq!((needs_a_copy(&b), needs_a_copy(Path::new("C:/plain.wav"))), (cfg!(windows), false));
    }

    #[test]
    fn defaults_come_from_the_settings() {
        let with = |value: Value| json!({"preferences": value});
        assert_eq!(default_format(&with(json!({"defaultOutputFormat": "flac"}))), "flac");
        let usual = if cfg!(windows) { "wav" } else { "mp3" };
        for other in [json!({}), json!({"defaultOutputFormat": {"macOS": "mp3", "Windows": "wav"}}), json!({"defaultOutputFormat": "exe"})] {
            assert_eq!(default_format(&with(other)), usual);
        }
        let set = with(json!({"defaultSlowedSpeed": "0.7", "defaultNightcoreSpeed": ""}));
        assert_eq!((default_speed(&set, preset("slowed")), default_speed(&set, preset("nightcore"))), ("0.7".into(), "1.2".into()));
        assert_eq!(preset("unknown").id, "slowed-reverb");
    }
}
