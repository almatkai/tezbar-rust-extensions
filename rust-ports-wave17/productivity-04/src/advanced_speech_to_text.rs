//! Advanced Speech to Text: records with SoX and has OpenAI write down what was said.
//!
//! One background task (`task`) does a dictation from the recording to the finished text. Its
//! `extra` holds the stage, the original text, the form it was brought into and the file name.
use crate::{
    kit::{self, Panel, Step, View},
    programs,
    task::{self, Fault, Phase, Run, Snapshot},
};
use openai::Options;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod openai;
mod sound;

const STORE: &str = "transcripts";
const LIST: &str = "items";
/// Identifier, title of the row, what it does, icon.
const FORMS: [(&str, &str, &str, &str); 3] = [
    ("slack", "Slack Message", "Tidied up for a chat", "💬"),
    ("email", "Email", "With a greeting and a closing", "✉️"),
    ("report", "Report", "With an objective and details", "📄"),
];

fn form_title(mode: &str) -> &'static str {
    FORMS.iter().find(|(id, ..)| *id == mode).map_or("Original", |(_, title, ..)| title)
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn words(text: &str) -> String {
    kit::count(text.split_whitespace().count(), "word")
}

// ---- The work ----

enum Source {
    Record(PathBuf, Arc<sound::Take>),
    /// An earlier recording, and the form its text gets.
    File(String, String),
}

async fn dictation(ctx: ExtensionContext, run: Arc<Run>, options: Options, source: Source) -> Result<(), Fault> {
    let stage = |name: &str| {
        run.add("stage", name);
        let _ = ctx.invalidate();
    };
    let (name, mode) = match source {
        Source::File(name, mode) => (name, mode),
        Source::Record(sox, take) => {
            stage("recording");
            let sound = sound::record(&ctx, &run, &take, &sox).await?;
            stage("transcribing");
            // A recording without a file could not be transcribed again after a failure.
            (sound::save(&ctx, &sound).await?, take.mode())
        }
    };
    run.add("file", name.as_str());
    run.add("mode", mode.as_str());
    stage("transcribing");
    let sound = sound::load(&ctx, &name).await?;
    let original = openai::transcribe(&options, &name, sound).await?;
    let mut notes = vec![];
    if remember(&ctx, name, original.clone()).await.is_err() {
        notes.push("The text could not be added to the history.");
    }
    run.add("original", original.as_str());
    run.change(|now| now.text.clone_from(&original));
    if !mode.is_empty() {
        bring_into_form(&ctx, &run, &options, &mode, &original).await;
        return Ok(());
    }
    let copied = sdk::copy(&ctx, &original).await.and_then(|reply| ui::checked(reply, "")).is_ok();
    let pasted = kit::paste(&ctx, &original).await.is_ok();
    notes.push(match (pasted, copied) {
        (true, _) => "Pasted, and copied to the clipboard.",
        (false, true) => "Tezbar could not paste the text, but it is in the clipboard.",
        (false, false) => "Tezbar could not paste the text.",
    });
    run.add("note", notes.join(" "));
    Ok(())
}

/// Rewrites the text. When that fails the text stays as it is.
async fn bring_into_form(ctx: &ExtensionContext, run: &Run, options: &Options, mode: &str, original: &str) {
    run.add("stage", "formatting");
    run.add("mode", mode);
    let _ = ctx.invalidate();
    match openai::format(options, mode, original).await {
        Ok(text) => {
            run.change(|now| now.text = text);
            run.add("note", "");
        }
        Err(fault) => {
            run.change(|now| original.clone_into(&mut now.text));
            run.add("mode", "");
            run.add("note", format!("This is the original text, because it could not be rewritten. {}", fault.text));
        }
    }
}

/// Keeps the text of a recording as long as the recording.
async fn remember(ctx: &ExtensionContext, name: String, text: String) -> Result<(), String> {
    let known: Vec<String> = sound::recordings(ctx).await?.into_iter().map(|recording| recording.name).collect();
    kit::change_list(ctx, STORE, LIST, move |all| {
        all.retain(|entry| entry["file"] != name.as_str() && known.iter().any(|file| entry["file"] == file.as_str()));
        all.push(json!({"file": name, "text": text}));
    })
    .await
}

// ---- Dictate ----

/// Starts the recording, or says what is missing for it.
async fn record(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let options = match Options::new(payload) {
        Ok(options) => options,
        Err(reason) => return Ok(kit::needs_settings(state, &reason, "You can create a key at platform.openai.com. The recording is sent to OpenAI when you stop it.")),
    };
    let Some(sox) = programs::find("sox") else {
        let mut view = View::default();
        let how = if cfg!(windows) {
            "Install it from its website, then add its folder to the search path (PATH) of Windows."
        } else {
            "Install it with Homebrew: `brew install sox`"
        };
        let actions = [view.act("Try Again", "record", Value::Null), view.act("Open SoX Website", "open", "https://sourceforge.net/projects/sox/")];
        let text = format!("# SoX Is Not Installed\n\nTezbar records with the free program SoX. {how}");
        return Ok(kit::finish(state, view, "Dictate", kit::detail(&text, vec![], &actions)));
    };
    // Old recordings go even if the history is never opened.
    sound::recordings(ctx).await?;
    if task::run(payload).is_none_or(|run| !run.working()) {
        let take = sound::new_take(payload);
        task::start(ctx, payload, |ctx, run| dictation(ctx, run, options, Source::Record(sox, take)))?;
    }
    dictate_view(state, payload)
}

fn dictate_view(state: &mut Value, payload: &Value) -> CoreResult {
    let now = task::run(payload).ok_or("Open the command again")?.snapshot();
    Ok(match &now.phase {
        Phase::Working if matches!(ui::text(&now.extra, "stage"), "transcribing" | "formatting") => busy_view(state, &now),
        Phase::Working => recording_view(state, &now),
        Phase::Done => result_view(state, &now),
        Phase::Stopped if now.extra["file"].is_string() => stopped_view(state, "Stopped", "The recording is kept in the history for a day."),
        Phase::Stopped => stopped_view(state, "Recording Cancelled", "Nothing was saved or sent."),
        Phase::Failed(fault) => {
            let mut view = View::default();
            let mut actions = vec![];
            if fault.key {
                actions.push(view.act("Open Settings", "settings", Value::Null));
            }
            if now.extra["file"].is_string() {
                actions.push(view.act("Transcribe Again", "transcribe-again", Value::Null));
            }
            actions.push(view.act("New Recording", "record", Value::Null));
            kit::message(state, view, "The Dictation Did Not Work", &fault.text, &actions)
        }
    })
}

fn stopped_view(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = View::default();
    let actions = [view.act("New Recording", "record", Value::Null)];
    kit::message(state, view, title, text, &actions)
}

fn recording_view(state: &mut Value, now: &Snapshot) -> Value {
    let mut view = View::default();
    let number = |name: &str| now.extra[name].as_u64().unwrap_or(0);
    let level = usize::try_from(number("level")).unwrap_or(0).min(10);
    let meter = format!("{}{}", "▮".repeat(level), "▯".repeat(10 - level));
    let time = clock(number("seconds"));
    let cancel = view.act("Cancel Recording", "cancel", Value::Null);
    let stop = view.act("Stop and Transcribe", "finish", "");
    let mut rows = vec![kit::row("stop", "Stop Recording", "Paste the text as it was said", "⏹️", &[&meter, &time], &[stop, cancel.clone()])];
    for (id, title, about, icon) in FORMS {
        let action = view.act(&format!("Stop and Format as {title}"), "finish", id);
        rows.push(kit::row(id, title, about, icon, &[], &[action, cancel.clone()]));
    }
    let silent = number("seconds") == 0 && now.extra["waited"] == true;
    let title = if silent { "No sound has arrived yet. Tezbar may need permission to use the microphone." } else { "Listening…" };
    kit::finish(state, view, "Dictate", ui::node("List", json!({"searchBarPlaceholder": "Choose what to do with the recording"}), vec![ui::section(title, rows)]))
}

fn busy_view(state: &mut Value, now: &Snapshot) -> Value {
    let mut view = View::default();
    let stop = [view.act("Stop", "cancel", Value::Null)];
    let title = if now.extra["stage"] == "formatting" { "Formatting…" } else { "Transcribing…" };
    let mut root = kit::detail(&format!("# {title}\n\nOpenAI is working on the text."), vec![], &stop);
    root["props"]["isLoading"] = json!(true);
    kit::finish(state, view, title, root)
}

fn result_view(state: &mut Value, now: &Snapshot) -> Value {
    let (mut view, mode) = (View::default(), ui::text(&now.extra, "mode"));
    let mut actions = vec![view.act("Paste to Selected Field", "paste", Value::Null), view.act("Copy to Clipboard", "copy-text", Value::Null)];
    for (id, title, ..) in FORMS.iter().filter(|(id, ..)| *id != mode) {
        actions.push(view.act(&format!("Format as {title}"), "format", *id));
    }
    if !mode.is_empty() {
        actions.push(view.act("Use Original", "original", Value::Null));
    }
    actions.push(view.act("New Recording", "record", Value::Null));
    let markdown = if mode.is_empty() { kit::plain(&now.text) } else { kit::answer_markdown(&now.text) };
    let facts = [("Form", form_title(mode).to_owned()), ("Length", words(&now.text)), ("Note", ui::text(&now.extra, "note").to_owned())];
    kit::finish(state, view, "Transcription", kit::detail(&markdown, kit::labels("Detail", &facts), &actions))
}

async fn dictate(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &str) -> CoreResult {
    let last = || task::run(payload).map(|run| run.snapshot()).ok_or_else(|| "Open the command again".to_owned());
    match verb {
        "start" | "again" | "record" => return record(ctx, payload, state).await,
        "finish" => {
            if let Some(take) = sound::take(payload) {
                take.finish(data);
            }
            return Ok(sdk::unchanged());
        }
        "cancel" => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
                // The text is there already when only its form was still missing.
                run.change(|now| {
                    if now.phase == Phase::Stopped && now.extra["original"].is_string() {
                        now.phase = Phase::Done;
                        now.extra["mode"] = json!("");
                    }
                });
            }
        }
        "transcribe-again" => {
            let now = last()?;
            let source = Source::File(ui::text(&now.extra, "file").to_owned(), ui::text(&now.extra, "mode").to_owned());
            let options = Options::new(payload)?;
            let run = task::start(ctx, payload, |ctx, run| dictation(ctx, run, options, source))?;
            run.add("stage", "transcribing");
        }
        "format" => {
            let (now, options) = (last()?, Options::new(payload)?);
            if now.phase != Phase::Done {
                return Ok(sdk::unchanged());
            }
            let original = ui::text(&now.extra, "original").to_owned();
            let mode = FORMS.iter().find(|(id, ..)| *id == data).map(|(id, ..)| *id).ok_or("Unknown form")?;
            let given = now.extra.clone();
            task::start(ctx, payload, |ctx, run| async move {
                run.change(|now| {
                    now.extra = given;
                    now.text.clone_from(&original);
                });
                bring_into_form(&ctx, &run, &options, mode, &original).await;
                Ok(())
            })?
            .add("stage", "formatting");
        }
        "original" => {
            if let Some(run) = task::run(payload).filter(|run| !run.working()) {
                run.change(|now| {
                    now.text = ui::text(&now.extra, "original").to_owned();
                    now.extra["mode"] = json!("");
                    now.extra["note"] = json!("");
                });
            }
        }
        "paste" => {
            let text = last()?.text;
            return kit::paste(ctx, &text).await;
        }
        "copy-text" => return ui::copy_text(ctx, &last()?.text, "Copied to the clipboard").await,
        _ => {}
    }
    dictate_view(state, payload)
}

// ---- Recording history ----

async fn transcribe_file(ctx: ExtensionContext, run: Arc<Run>, options: Options, name: String) -> Result<(), Fault> {
    let sound = sound::load(&ctx, &name).await?;
    let text = openai::transcribe(&options, &name, sound).await?;
    remember(&ctx, name, text.clone()).await?;
    let copied = sdk::copy(&ctx, &text).await.and_then(|reply| ui::checked(reply, "")).is_ok();
    run.add("note", if copied { "Copied to the clipboard" } else { "" });
    Ok(())
}

fn size(bytes: u64) -> String {
    if bytes < 1_000_000 { format!("{} KB", bytes / 1000) } else { format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000) }
}

async fn history_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    // Before the texts: one that is saved in between is then in both, and not in neither.
    let now = task::run(payload).map(|run| run.snapshot());
    let (all, texts, query) = (sound::recordings(ctx).await?, kit::read_list(ctx, STORE, LIST).await?, kit::query(state));
    let mut view = View::default();
    let refresh = view.act("Refresh List", "refresh", Value::Null);
    if all.is_empty() {
        return Ok(kit::notice(state, view, "No Recordings", "What you record with Dictate stays here for a day.", &[refresh]));
    }
    let mut rows = vec![];
    for recording in &all {
        let name = recording.name.as_str();
        let text = texts.iter().find(|entry| entry["file"] == name).map(|entry| ui::text(entry, "text")).unwrap_or_default();
        if !kit::matches(&query, &[name, text]) || rows.len() >= kit::MAX_ROWS {
            continue;
        }
        let now = now.as_ref().filter(|now| now.extra["file"] == name);
        let busy = now.is_some_and(|now| now.phase == Phase::Working);
        let mut actions = vec![];
        let (icon, status) = match (busy, text.is_empty()) {
            (true, _) => ("⏳", "Transcribing…"),
            (false, true) => {
                actions.push(view.act("Transcribe Audio", "transcribe", name));
                ("🎙️", "Not transcribed")
            }
            (false, false) => {
                actions.push(view.act("Copy Transcription", "copy-text", name));
                actions.push(view.act("Transcribe Again", "transcribe", name));
                ("✅", "Transcribed")
            }
        };
        let mut below = kit::plain(&kit::clip(text, kit::room(all.len())));
        let note = match now.map(|now| (&now.phase, ui::text(&now.extra, "note"))) {
            Some((Phase::Failed(fault), _)) => {
                if fault.key {
                    actions.insert(0, view.act("Open Settings", "settings", Value::Null));
                }
                below = format!("**It did not work**\n\n{}\n\n{below}", ui::escape_markdown(&fault.text));
                ""
            }
            Some((Phase::Done, note)) => note,
            _ => "",
        };
        actions.push(refresh.clone());
        let mut row = kit::row(name, &kit::local_time(recording.made), &clock(recording.seconds()), icon, &[status], &actions);
        let facts = [
            ("File", name.to_owned()),
            ("Duration", clock(recording.seconds())),
            ("Size", size(recording.size)),
            ("Recorded", kit::local_time(recording.made)),
            ("Length", if text.is_empty() { String::new() } else { words(text) }),
            ("Note", note.to_owned()),
        ];
        kit::aside(&mut row, &below, kit::labels(kit::ASIDE, &facts));
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Matching Recordings", "Try another word.", &[refresh]));
    }
    let props = json!({"searchBarPlaceholder": "Search recordings", "isShowingDetail": true, "isLoading": now.is_some_and(|now| now.phase == Phase::Working)});
    Ok(kit::finish(state, view, "Recording History", ui::node("List", props, rows)))
}

async fn history(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, name: &str) -> CoreResult {
    match verb {
        "transcribe" => {
            if task::run(payload).is_some_and(|run| run.working()) {
                return Err("Another recording is still being transcribed".into());
            }
            let (options, file) = (Options::new(payload)?, name.to_owned());
            task::start(ctx, payload, |ctx, run| transcribe_file(ctx, run, options, file))?.add("file", name);
        }
        "copy-text" => {
            let texts = kit::read_list(ctx, STORE, LIST).await?;
            let text = texts.iter().find(|entry| entry["file"] == name).ok_or("This recording no longer exists")?;
            return ui::copy_text(ctx, ui::text(text, "text"), "Transcription copied").await;
        }
        _ => {}
    }
    history_view(ctx, payload, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:dispose-session" | "extension:run-command") {
        sound::forget(payload);
    }
    let old = command == "recording-history";
    let root = if old { json!({"screen": "history", "live": true, "q": ""}) } else { json!({"screen": "dictate", "live": true}) };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        // Only opening the command starts a recording, never a redraw.
        Step::Show if !old && op == "extension:run-command" => ("start".to_owned(), Value::Null),
        Step::Show if !old && task::run(payload).is_none() => return Ok(sdk::unchanged()),
        Step::Show => ("show".to_owned(), Value::Null),
        Step::Verb(verb, data) => (verb, data),
    };
    let data = data.as_str().unwrap_or_default();
    if old { history(ctx, payload, state, &verb, data).await } else { dictate(ctx, payload, state, &verb, data).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(reply: &Value) -> Vec<&str> {
        kit::list(&reply["actions"]).iter().map(|action| ui::text(action, "title")).collect()
    }

    fn now(mode: &str) -> Snapshot {
        Snapshot { text: "Привет *мир*".into(), phase: Phase::Done, extra: json!({"mode": mode, "original": "x", "seconds": 65, "level": 99}) }
    }

    #[test]
    fn the_result_offers_the_other_forms() {
        let original = result_view(&mut json!({}), &now(""));
        assert!(titles(&original).contains(&"Format as Email") && !titles(&original).contains(&"Use Original"));
        let mail = result_view(&mut json!({}), &now("email"));
        assert!(!titles(&mail).contains(&"Format as Email") && titles(&mail).contains(&"Use Original"));
    }

    #[test]
    fn the_meter_stays_in_its_box() {
        let shown = recording_view(&mut json!({}), &now("")).to_string();
        assert!(shown.contains("1:05") && shown.contains(&"▮".repeat(10)) && !shown.contains('▯'), "{shown}");
        assert_eq!((size(0), size(999_999), size(24_960_044)), ("0 KB".into(), "999 KB".into(), "24.9 MB".into()));
        assert_eq!((words("  раз два "), words("")), ("2 words".into(), "0 words".into()));
    }
}
