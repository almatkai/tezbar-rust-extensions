//! Speech to Text: records speech or takes a sound file, has Groq write it down, and keeps the
//! recordings with their texts.
use crate::{
    groq::{self, Options, Phase, Take},
    shared::{self, aside, choice, entered, field, labels, pop, push, top, Step, ASIDE},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const KEYS: &str = "https://console.groq.com/keys";
const SHOWN: usize = 100;
const LANGUAGES: [(&str, &str); 12] = [
    ("auto", "Detect Automatically"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
];
const MODELS: [(&str, &str); 2] = [("whisper-large-v3", "Whisper Large v3"), ("whisper-large-v3-turbo", "Whisper Large v3 Turbo")];

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("recordings")
}

fn no_key(state: &mut Value) -> Value {
    shared::needs_key(state, "A Groq API key is needed", "Create a key at Groq and enter it in the extension settings.", KEYS)
}

/// A key goes into a header, so it cannot have every character.
fn key(payload: &Value) -> Option<String> {
    Some(shared::preference(payload, "apiKey")).filter(|key| !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()))
}

/// The fields that both forms have.
fn fields(model: &str, language: &str, prompt: &str) -> Vec<Value> {
    vec![
        field("TextArea", "prompt", "Prompt", prompt, "How the text should be written"),
        choice("language", "Language", if language.is_empty() { "auto" } else { language }, &LANGUAGES),
        choice("model", "Model", groq::model(model), &MODELS),
    ]
}

// ---- Transcripts ----

fn transcript_file(sound: &Path) -> PathBuf {
    sound.with_extension("json")
}

/// The saved text and options of a recording; `Null` when it has none.
fn transcript(sound: &Path) -> Value {
    std::fs::read(transcript_file(sound)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(sound: &Path, text: &str, options: &Options) -> Result<(), String> {
    let kept = json!({
        "text": text, "timestamp": chrono::Utc::now().to_rfc3339(), "model": groq::model(&options.model),
        "language": options.language, "prompt": options.prompt,
    });
    shared::write(&transcript_file(sound), kept.to_string().as_bytes())
}

// ---- Record Transcription ----

fn takes() -> MutexGuard<'static, BTreeMap<String, Arc<Take>>> {
    static ALL: Mutex<BTreeMap<String, Arc<Take>>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn take(payload: &Value) -> Option<Arc<Take>> {
    takes().get(ui::text(payload, "sessionId")).cloned()
}

/// Ends what this session was doing. A recording that was still running stays in the history.
async fn close(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let Some(take) = takes().remove(ui::text(payload, "sessionId")) else { return Ok(()) };
    if take.phase() != Phase::Recording {
        return Ok(());
    }
    take.finish.notify_one();
    take.set(Phase::Failed(String::new()));
    let folder = folder(ctx);
    shared::blocking(move || take.keep(&folder)).await?;
    Ok(())
}

async fn write_down(take: &Take, key: &str, options: &Options, own: bool) -> Phase {
    let Some(file) = take.file() else { return Phase::Failed("The recording is gone".into()) };
    match groq::transcribe(key, &file, options).await {
        Err(reason) => Phase::Failed(reason),
        Ok(text) => {
            if own {
                let (text, options) = (text.clone(), options.clone());
                if let Err(reason) = shared::blocking(move || save(&file, &text, &options)).await {
                    return Phase::Failed(reason);
                }
            }
            Phase::Done(text)
        }
    }
}

/// Does the work in the background, so that the screen can show it and stop it. Without `sox` the
/// sound is already in a file.
fn start(ctx: &ExtensionContext, payload: &Value, take: Arc<Take>, work: (Option<PathBuf>, String, Options)) -> Result<(), String> {
    let (sox, key, options) = work;
    let (session, own, folder) = (ctx.clone(), take.clone(), folder(ctx));
    ctx.spawn(async move {
        // Only recordings are kept in the history, not files the user already has.
        let kept = sox.is_some() || own.file().is_some_and(|file| file.starts_with(&folder));
        let recorded = match &sox {
            Some(sox) => groq::record(sox, &own).await,
            None => Ok(()),
        };
        let closed = matches!(own.phase(), Phase::Failed(_));
        let phase = match recorded {
            _ if closed => return,
            Err(reason) => Phase::Failed(reason),
            Ok(()) => {
                own.set(Phase::Transcribing);
                let _ = session.invalidate();
                let saving = own.clone();
                match shared::blocking(move || saving.keep(&folder)).await {
                    Err(reason) => Phase::Failed(reason),
                    Ok(_) => write_down(&own, &key, &options, kept).await,
                }
            }
        };
        if let Phase::Done(text) = &phase {
            // The text is also on screen, so this may fail.
            let _ = sdk::copy(&session, text).await;
        }
        own.set(phase);
        let _ = session.invalidate();
    })?;
    takes().insert(ui::text(payload, "sessionId").to_owned(), take);
    Ok(())
}

fn options(payload: &Value, context: &str) -> Options {
    let context = if payload["formValues"]["context"] == true { context } else { "" };
    Options {
        model: entered(payload, "model"),
        language: entered(payload, "language"),
        prompt: groq::prompt(&entered(payload, "prompt"), &entered(payload, "terms"), context),
    }
}

/// What the user typed stays when they come back to the form.
fn remember(payload: &Value, state: &mut Value) {
    let typed = ["prompt", "terms", "language", "model"].map(|id| (id.to_owned(), json!(entered(payload, id))));
    shared::change_top(state, &Value::Object(typed.into_iter().collect()));
}

fn draw_form(state: &mut Value) -> Value {
    let screen = top(state);
    let text = |key| ui::text(&screen, key);
    let mut view = ui::View::default();
    let actions = [
        view.submit("Start Recording", "record", Value::Null),
        view.submit("Transcribe Chosen File", "file", Value::Null),
        view.action("Open History", "history", Value::Null),
    ];
    let mut all = fields(text("model"), text("language"), text("prompt"));
    all.insert(1, field("TextField", "terms", "Special Words", text("terms"), "Names and terms, separated by commas"));
    let context = shared::show(&screen["context"]);
    if !context.is_empty() {
        let on = json!({"id": "context", "title": "Context", "label": "Send the selected text along to help with names", "defaultValue": true});
        all.push(ui::node("Form.Checkbox", on, vec![]));
        all.push(shared::remark("Selected Text", &shared::clip(&context, 200)));
    }
    all.push(ui::node("Form.FilePicker", json!({"id": "file", "title": "Sound File (Optional)", "allowMultipleSelection": false, "canChooseDirectories": false}), vec![]));
    all.push(shared::remark("Privacy", "The recording and the prompt are sent to Groq. Recordings are kept on this computer until you delete them in the history."));
    shared::finish(state, view, "Speech to Text", shared::form(&actions, all))
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn draw_take(state: &mut Value, take: &Take) -> Value {
    let mut view = ui::View::default();
    let (text, actions) = match take.phase() {
        Phase::Recording => {
            let seconds = u64::try_from(take.seconds()).unwrap_or(0);
            let meter: String = (0..20).map(|step| if step < take.level() { '▮' } else { '▯' }).collect();
            let actions = vec![shared::steady(&mut view, "Stop and Transcribe", "stop", Value::Null), shared::steady(&mut view, "Discard Recording", "discard", Value::Null)];
            (format!("# Recording {}\n\n{meter}\n\nSpeak, then choose Stop and Transcribe.", clock(seconds)), actions)
        }
        Phase::Transcribing => ("# Transcribing…\n\nGroq is writing down your words.".into(), vec![]),
        Phase::Failed(reason) => {
            let mut actions = vec![];
            if reason.contains("settings") {
                actions.push(shared::steady(&mut view, "Open Settings", "settings", Value::Null));
            }
            if take.file().is_some() {
                actions.push(shared::steady(&mut view, "Try Again", "again", Value::Null));
            }
            actions.push(shared::steady(&mut view, "New Recording", "new", Value::Null));
            (format!("# This did not work\n\n{}", ui::escape_markdown(&reason)), actions)
        }
        Phase::Done(text) => {
            let actions = [
                view.submit("Copy Text", "copy-text", Value::Null),
                view.action("New Recording", "new", Value::Null),
                view.action("Open History", "history", Value::Null),
            ];
            let words = shared::count(text.split_whitespace().count(), "word");
            let all = vec![field("TextArea", "text", "Text", &text, ""), shared::remark("Copied", &format!("{words}. The text is already on the clipboard."))];
            shared::change_top(state, &json!({"done": true}));
            return shared::finish(state, view, "Speech to Text", shared::form(&actions, all));
        }
    };
    let mut root = shared::detail(&text, vec![], &actions);
    root["props"]["isLoading"] = json!(take.phase() == Phase::Transcribing);
    shared::finish(state, view, "Speech to Text", root)
}

async fn begin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str) -> Result<(), String> {
    let key = key(payload).ok_or("Enter your Groq API key in the extension settings")?;
    let options = options(payload, ui::text(&top(state), "context"));
    let (take, sox) = if verb == "file" {
        let file = shared::picked(payload, "file").ok_or("Choose a sound file first")?;
        (Take::new(Phase::Transcribing, Some(file)), None)
    } else {
        let sox = groq::recorder().ok_or("Tezbar records with the free program SoX, which is missing. Install it (macOS: brew install sox; Windows: the installer of the SoX project) and try again.")?;
        (Take::new(Phase::Recording, None), Some(sox))
    };
    remember(payload, state);
    start(ctx, payload, take, (sox, key, options.clone()))?;
    push(state, json!({"take": true, "model": options.model, "language": options.language, "prompt": options.prompt}));
    Ok(())
}

async fn record(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        close(ctx, payload).await?;
        return Ok(sdk::unchanged());
    }
    if op == "extension:refresh-session" {
        let screen = top(state);
        // A form keeps what was entered.
        let shown = take(payload).filter(|_| screen["take"] == true && screen["done"] != true);
        return Ok(shown.map_or_else(sdk::unchanged, |take| draw_take(state, &take)));
    }
    if key(payload).is_none() && op == "extension:run-command" {
        *state = json!({"nav": [{}]});
        return Ok(no_key(state));
    }
    let set = |name| json!(shared::preference(payload, name));
    let root = json!({"prompt": set("promptText"), "terms": set("userTerms"), "language": set("language"), "model": set("model")});
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => {
            if op == "extension:run-command" && shared::checked(payload, "enableContext") {
                // Nothing selected is the usual case, so a failure is not worth a message.
                let found = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
                let found = found.as_str().or_else(|| found["text"].as_str()).unwrap_or_default();
                shared::change_top(state, &json!({"context": ui::bounded(found, 4000)}));
            }
        }
        Step::Verb(verb, _) => match verb.as_str() {
            "record" | "file" => begin(ctx, payload, state, &verb).await?,
            "stop" => {
                if let Some(take) = take(payload) {
                    take.finish.notify_one();
                }
                return Ok(sdk::unchanged());
            }
            "discard" => {
                if let Some(take) = takes().remove(ui::text(payload, "sessionId")) {
                    take.set(Phase::Failed(String::new()));
                    take.finish.notify_one();
                }
                pop(state);
            }
            "again" => {
                let file = take(payload).and_then(|take| take.file()).ok_or("The recording is gone")?;
                let screen = top(state);
                let text = |key| ui::text(&screen, key).to_owned();
                let options = Options { model: text("model"), language: text("language"), prompt: text("prompt") };
                let key = key(payload).ok_or("Enter your Groq API key in the extension settings")?;
                start(ctx, payload, Take::new(Phase::Transcribing, Some(file)), (None, key, options))?;
            }
            "new" => pop(state),
            "copy-text" => return ui::copy_text(ctx, ui::text(&payload["formValues"], "text"), "Copied").await,
            "history" => return launch(ctx, "transcription-history").await,
            _ => return Ok(sdk::unchanged()),
        },
    }
    if key(payload).is_none() {
        return Ok(no_key(state));
    }
    if top(state)["take"] == true {
        return Ok(match take(payload) {
            Some(take) => draw_take(state, &take),
            None => draw_form(state),
        });
    }
    close(ctx, payload).await?;
    Ok(draw_form(state))
}

async fn launch(ctx: &ExtensionContext, command: &str) -> CoreResult {
    ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": {}})).await?;
    Ok(sdk::unchanged())
}

// ---- Transcription History ----

/// Only names that Record Transcription gave are used, so an action cannot reach another file.
fn when(name: &str) -> Option<chrono::NaiveDateTime> {
    let time = name.strip_prefix("recording-")?.strip_suffix(".wav")?;
    chrono::NaiveDateTime::parse_from_str(time.get(..19)?, "%Y-%m-%d-%H-%M-%S").ok().filter(|_| !time.contains(['/', '\\']))
}

fn recordings(folder: &Path) -> Vec<Value> {
    let mut found = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let (Some(time), Ok(about)) = (when(&name), entry.metadata()) else { continue };
        let kept = transcript(&entry.path());
        found.push(json!({"name": name, "time": time.format("%b %e, %Y %H:%M:%S").to_string(), "size": about.len(), "kept": kept}));
    }
    found.sort_by(|a, b| ui::text(b, "name").cmp(ui::text(a, "name")));
    found
}

fn size(bytes: u64) -> String {
    if bytes < 1_000_000 { format!("{} KB", bytes.div_ceil(1000)) } else { format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000) }
}

async fn draw_history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let folder = folder(ctx);
    let all = shared::blocking(move || Ok(recordings(&folder))).await?;
    let screen = top(state);
    let details = screen["details"] != false;
    let query = shared::query(state);
    let mut view = ui::View::default();
    let again = view.action("Refresh", "refresh", Value::Null);
    let fits: Vec<&Value> = all.iter().filter(|one| shared::matches(&query, &[ui::text(one, "name"), ui::text(one, "time"), ui::text(&one["kept"], "text")])).collect();
    if fits.is_empty() {
        let record = view.action("New Recording", "record", Value::Null);
        let text = if all.is_empty() { "What you record with Record Transcription is kept here." } else { "No recording fits your search." };
        return Ok(shared::notice(state, view, "No recordings", text, &[record, again], None));
    }
    let mut rows = vec![];
    for one in fits.iter().take(SHOWN) {
        let name = ui::text(one, "name");
        let text = ui::text(&one["kept"], "text");
        let bytes = one["size"].as_u64().unwrap_or(0);
        let length = clock(groq::length(bytes));
        let mut actions = vec![];
        if text.is_empty() {
            actions.push(view.action("Transcribe", "write", name));
        } else {
            actions.push(view.action("Copy Text", "copy", text));
            actions.push(view.action("Transcribe Again", "write", name));
        }
        actions.push(view.action("Transcribe With Other Settings", "push", json!({"form": name})));
        actions.push(view.action(if details { "Hide Details" } else { "Show Details" }, "set", json!({"details": !details})));
        actions.push(view.action("Show in Folder", "reveal", name));
        actions.push(view.action("Delete Recording", "delete", name));
        actions.push(again.clone());
        let state = if text.is_empty() { "Audio only" } else { "Transcribed" };
        let facts = if details { vec![length.clone()] } else { vec![length.clone(), size(bytes), state.into()] };
        let mut row = shared::row(name, ui::text(one, "time"), "", "🎙️", &facts, &actions);
        if details {
            let shown = if text.is_empty() { "This recording has no text yet. Choose Transcribe.".into() } else { ui::escape_markdown(&shared::clip(text, 8000)) };
            let words = if text.is_empty() { String::new() } else { text.split_whitespace().count().to_string() };
            aside(&mut row, &shown, labels(ASIDE, &[
                ("Recorded", ui::text(one, "time").to_owned()), ("Length", length), ("Size", size(bytes)), ("State", state.into()), ("Words", words),
                ("Model", shared::show(&one["kept"]["model"])),
            ]));
        }
        rows.push(row);
    }
    let title = if fits.len() > SHOWN { format!("{SHOWN} of {} recordings", fits.len()) } else { shared::count(fits.len(), "recording") };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search recordings and texts", "isShowingDetail": details}), vec![ui::section(&title, rows)]);
    Ok(shared::finish(state, view, "Transcription History", root))
}

/// Transcribes a recording again, with the options it had, those of the form, or the settings.
async fn write(ctx: &ExtensionContext, payload: &Value, name: &str, form: bool) -> Result<(), String> {
    let key = key(payload).ok_or("Enter your Groq API key in the extension settings")?;
    when(name).ok_or("This recording no longer exists")?;
    let file = folder(ctx).join(name);
    let kept = transcript(&file);
    let options = if form {
        options(payload, "")
    } else if kept["text"].is_string() {
        Options { model: shared::show(&kept["model"]), language: shared::show(&kept["language"]), prompt: ui::text(&kept, "prompt").to_owned() }
    } else {
        let set = |name| shared::preference(payload, name);
        Options { model: set("model"), language: set("language"), prompt: groq::prompt(&set("promptText"), &set("userTerms"), "") }
    };
    let text = groq::transcribe(&key, &file, &options).await?;
    save(&file, &text, &options)?;
    ui::copy_text(ctx, &text, "").await?;
    Ok(())
}

async fn history(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut done = "";
    if let Step::Verb(verb, data) = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        let name = data.as_str().unwrap_or_default();
        match verb.as_str() {
            "write" | "write-form" => {
                write(ctx, payload, name, verb == "write-form").await?;
                if verb == "write-form" {
                    pop(state);
                }
                done = "Transcribed and copied";
            }
            "delete" => {
                let time = when(name).ok_or("This recording no longer exists")?;
                let text = "The sound and its text will be deleted from this computer.";
                if !shared::confirm(ctx, &format!("Delete the recording of {}?", time.format("%b %e, %H:%M")), text, "Delete").await? {
                    return Ok(sdk::unchanged());
                }
                let file = folder(ctx).join(name);
                shared::blocking(move || {
                    std::fs::remove_file(&file).map_err(|_| "The recording could not be deleted")?;
                    // Many recordings have no text.
                    let _ = std::fs::remove_file(transcript_file(&file));
                    Ok(())
                })
                .await?;
                done = "Recording deleted";
            }
            "reveal" => {
                when(name).ok_or("This recording no longer exists")?;
                shared::reveal(ctx, &folder(ctx).join(name)).await?;
                return Ok(sdk::unchanged());
            }
            "record" => return launch(ctx, "record-transcription").await,
            _ => return Ok(sdk::unchanged()),
        }
    }
    let screen = top(state);
    if let Some(name) = screen["form"].as_str() {
        let kept = when(name).map(|_| transcript(&folder(ctx).join(name))).unwrap_or_default();
        let or = |key: &str, setting: &str| Some(shared::show(&kept[key])).filter(|text| !text.is_empty()).unwrap_or_else(|| shared::preference(payload, setting));
        let prompt = kept["prompt"].as_str().map_or_else(|| shared::preference(payload, "promptText"), str::to_owned);
        let mut view = ui::View::default();
        let submit = view.submit("Transcribe", "write-form", name);
        return Ok(shared::finish(state, view, "Transcribe Again", shared::form(&[submit], fields(&or("model", "model"), &or("language", "language"), &prompt))));
    }
    let reply = draw_history(ctx, state).await?;
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "transcription-history" => history(ctx, op, payload, state).await,
        _ => record(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_recordings_are_accepted() {
        assert_eq!(when("recording-2026-12-25-13-05-07-123.wav").unwrap().to_string(), "2026-12-25 13:05:07");
        for bad in ["", "recording-.wav", "recording-2026-13-45-13-05-07-1.wav", "../recording-2026-12-25-13-05-07-1.wav", "recording-2026-12-25-13-05-07-/../../a.wav", "recording-привет-привет-привет.wav", "a.wav"] {
            assert_eq!(when(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_recording_is_first_and_damaged_texts_do_not_matter() {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in [("recording-2026-01-02-03-04-05-000.wav", "x"), ("recording-2026-01-02-03-04-05-000.json", "{broken"), ("recording-2026-02-02-03-04-05-000.wav", "x"), ("other.wav", "x")] {
            std::fs::write(folder.path().join(name), text).unwrap();
        }
        save(&folder.path().join("recording-2026-02-02-03-04-05-000.wav"), "Привет", &Options::default()).unwrap();
        let found = recordings(folder.path());
        assert_eq!((found.len(), ui::text(&found[0]["kept"], "text"), &found[1]["kept"]), (2, "Привет", &Value::Null));
        assert!(recordings(&folder.path().join("none")).is_empty());
    }

    #[test]
    fn lengths_and_sizes_are_readable() {
        assert_eq!([clock(5), clock(754)], ["0:05", "12:34"]);
        assert_eq!([size(1), size(64_044), size(24_960_044)], ["1 KB", "65 KB", "24.9 MB"]);
    }
}
