//! Whisper Dictation: records speech with SoX, turns it into text with whisper.cpp on this
//! computer, and can have a model tidy the text.
//!
//! One command can lead to another screen (history, models, prompts), so the state holds the name
//! of the current screen.
mod models;
mod prompts;
mod sound;

use crate::{
    kit::{self, Panel},
    task::{self, Fault, Phase, Run, Snapshot},
};
use prompts::Refine;
use serde_json::{json, Value};
use sound::Take;
use std::{path::PathBuf, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const HISTORY: &str = "history";
const MAX_HISTORY: usize = 100;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((mut verb, mut data)) = task::step(op, payload, state) else {
        sound::forget(payload);
        return Ok(sdk::unchanged());
    };
    if op == "extension:run-command" {
        let screen = match command {
            "download-model" => "models",
            "dictation-history" => "history",
            "configure-ai" => "prompts",
            _ => "dictate",
        };
        state["screen"] = json!(screen);
    }
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        // Leads to another screen, or back to the first one.
        "go" => {
            task::forget(payload);
            state["screen"] = data;
            state["writing"] = json!(false);
            state["search"] = json!("");
            (verb, data) = ("start".into(), Value::Null);
        }
        "draw" | "search" | "more" if state["writing"] == true => return Ok(sdk::unchanged()),
        _ => {}
    }
    let home = matches!(command, "dictate" | "dictate-simple" | "dictate-with-prompt");
    match ui::text(state, "screen") {
        "models" => models::screen(ctx, &verb, &data, payload, state, home).await,
        "prompts" => prompts::screen(ctx, &verb, &data, payload, state).await,
        "history" => history(ctx, &verb, &data, payload, state, home).await,
        _ => dictate(ctx, command, &verb, &data, payload, state).await,
    }
}

// ---- Dictation

/// Everything one dictation needs.
struct Plan {
    sox: PathBuf,
    whisper: PathBuf,
    model: PathBuf,
    refine: Option<Refine>,
    then: String,
}

struct Problem {
    title: &'static str,
    body: String,
    model: bool,
}

async fn plan(ctx: &ExtensionContext, payload: &Value) -> Result<Plan, Problem> {
    let sox = kit::preference(payload, "soxExecutablePath");
    let sox = sound::program(&sox, "/opt/homebrew/bin/sox", "sox").ok_or_else(|| Problem {
        title: "SoX was not found",
        body: "Tezbar records with the free program SoX. Install it (macOS: brew install sox; Windows: the installer from the SoX project), then enter its full path in the extension settings.".into(),
        model: false,
    })?;
    let whisper = kit::preference(payload, "whisperExecutable");
    let whisper = sound::program(&whisper, "/opt/homebrew/bin/whisper-cli", "whisper-cli").ok_or_else(|| Problem {
        title: "whisper-cli was not found",
        body: "The free program whisper.cpp turns speech into text. Install it (macOS: brew install whisper-cpp; Windows: a release of whisper.cpp), then enter the full path of whisper-cli in the extension settings.".into(),
        model: false,
    })?;
    let model = models::current(ctx, payload).await.map_err(|body| Problem { title: "A Whisper model is missing", body, model: true })?;
    Ok(Plan { sox, whisper, model, refine: None, then: kit::preference(payload, "defaultAction") })
}

async fn dictate(ctx: &ExtensionContext, command: &str, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let method = kit::preference(payload, "aiRefinementMethod");
    let refines = command != "dictate-simple" && matches!(method.as_str(), "raycast" | "ollama");
    let text = || kit::field(payload, &format!("text-{}", kit::size(&state["form"], 0))).to_owned();
    match verb {
        "start" => {
            if command == "dictate-with-prompt" && !refines {
                let mut view = View::default();
                let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "start", Value::Null)];
                return Ok(kit::message(view, state, "AI refinement is turned off", "Choose an AI refinement method in the extension settings to dictate with a prompt.", actions));
            }
            let several = prompts::all(ctx).await?.0.len() > 1;
            let choose = command == "dictate-with-prompt" || payload["preferences"]["promptBeforeDictation"] == true && several;
            if refines && choose {
                if let Err(problem) = plan(ctx, payload).await {
                    return Ok(setup(state, problem));
                }
                return prompts::picker(ctx, state, command != "dictate-with-prompt").await;
            }
            return begin(ctx, payload, state, refines, true).await;
        }
        "pick" => {
            state["prompt"] = data.clone();
            return begin(ctx, payload, state, refines, true).await;
        }
        "skip-ai" => {
            state["skip"] = json!(true);
            return begin(ctx, payload, state, false, true).await;
        }
        "record" => {
            state["writing"] = json!(false);
            let refines = refines && state["skip"] != true;
            return begin(ctx, payload, state, refines, true).await;
        }
        "again" => {
            let refines = refines && state["skip"] != true;
            return begin(ctx, payload, state, refines, false).await;
        }
        "finish" => {
            if let Some(take) = sound::take(payload) {
                take.finish.notify_one();
            }
            return Ok(sdk::unchanged());
        }
        "cancel" => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
            }
        }
        "copy" => return ui::copy_text(ctx, &text(), "Copied").await,
        "paste" => {
            kit::paste(ctx, &text()).await?;
            return Ok(ui::hud("Pasted"));
        }
        "both" => {
            let text = text();
            ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
            kit::paste(ctx, &text).await?;
            return Ok(ui::hud("Copied and pasted"));
        }
        _ => {}
    }
    Ok(match task::run(payload) {
        Some(run) => draw(state, &run.snapshot()),
        None => sdk::unchanged(),
    })
}

/// Starts a dictation. Without `record` the last recording is used again.
async fn begin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, refines: bool, record: bool) -> CoreResult {
    let mut plan = match plan(ctx, payload).await {
        Ok(plan) => plan,
        Err(problem) => return Ok(setup(state, problem)),
    };
    if refines {
        plan.refine = prompts::refine(ctx, payload, ui::text(state, "prompt")).await?;
    }
    let old = sound::take(payload).filter(|t| !record && !t.is_empty());
    let record = old.is_none();
    if task::run(payload).is_none_or(|r| !r.working()) {
        let take = old.unwrap_or_else(|| sound::new_take(payload));
        task::start(ctx, payload, move |ctx, run| work(ctx, run, take, plan, record))?;
    }
    Ok(match task::run(payload) {
        Some(run) => draw(state, &run.snapshot()),
        None => sdk::unchanged(),
    })
}

async fn work(ctx: ExtensionContext, run: Arc<Run>, take: Arc<Take>, plan: Plan, record: bool) -> Result<(), Fault> {
    let stage = |name: &str| {
        run.add("stage", name);
        let _ = ctx.invalidate();
    };
    if record {
        stage("recording");
        sound::record(&ctx, &run, &take, &plan.sox).await?;
    }
    stage("transcribing");
    let mut text = sound::transcribe(&ctx, &take, &plan.whisper, &plan.model).await?;
    let mut notes = vec![];
    if let Some(refine) = plan.refine {
        stage("refining");
        match refine.run(&ctx, &text).await {
            Ok(better) => text = better,
            Err(fault) => notes.push(format!("The text was not refined: {}", fault.text)),
        }
    }
    run.append(&text)?;
    if remember(&ctx, &text).await.is_err() {
        notes.push("The text could not be added to the history.".into());
    }
    if matches!(plan.then.as_str(), "copy" | "copy_paste") {
        let copied = sdk::copy(&ctx, &text).await.and_then(|reply| ui::checked(reply, ""));
        notes.push(if copied.is_ok() { "Copied to the clipboard." } else { "Tezbar could not copy the text." }.into());
    }
    if matches!(plan.then.as_str(), "paste" | "copy_paste") {
        notes.push(if kit::paste(&ctx, &text).await.is_ok() { "Pasted." } else { "Tezbar could not paste the text." }.into());
    }
    run.add("note", notes.join(" "));
    Ok(())
}

fn setup(state: &mut Value, problem: Problem) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if problem.model {
        actions.push(view.act("Download a Model", "go", "models"));
    }
    actions.push(view.act("Open Settings", "settings", Value::Null));
    actions.push(view.act("Try Again", "start", Value::Null));
    kit::message(view, state, problem.title, &problem.body, actions)
}

fn draw(state: &mut Value, now: &Snapshot) -> Value {
    let mut view = View::default();
    let stage = ui::text(&now.extra, "stage");
    match &now.phase {
        Phase::Working => {
            let mut actions = vec![];
            let markdown = match stage {
                "recording" => {
                    actions.push(view.act("Stop and Transcribe", "finish", Value::Null));
                    recording(&now.extra)
                }
                "refining" => "# Refining the text…".into(),
                "transcribing" => "# Turning speech into text…\n\nLarge models take longer.".into(),
                _ => "# Starting…".to_owned(),
            };
            actions.push(view.act("Cancel", "cancel", Value::Null));
            let props = json!({"navigationTitle": "Dictate", "markdown": markdown, "actionIds": actions, "isLoading": stage != "recording"});
            kit::show(view, state, "Dictate", ui::node("Detail", props, vec![]))
        }
        Phase::Stopped => {
            let actions = vec![view.act("Dictate Again", "record", Value::Null), view.act("View History", "go", "history")];
            kit::message(view, state, "Dictation cancelled", "Nothing was saved.", actions)
        }
        Phase::Failed(fault) => {
            let mut actions = vec![];
            if stage == "recording" {
                actions.push(view.act("Dictate Again", "record", Value::Null));
            } else {
                actions.push(view.act("Transcribe Again", "again", Value::Null));
                actions.push(view.act("Dictate Again", "record", Value::Null));
            }
            actions.push(view.act("Open Settings", "settings", Value::Null));
            kit::message(view, state, "The dictation did not work", &fault.text, actions)
        }
        Phase::Done => {
            let number = kit::size(&state["form"], 0) + 1;
            state["form"] = json!(number);
            state["writing"] = json!(true);
            let actions = vec![
                view.send("Paste Text", "paste", Value::Null),
                view.send("Copy Text", "copy", Value::Null),
                view.send("Copy and Paste Text", "both", Value::Null),
                view.act("Dictate Again", "record", Value::Null),
                view.act("View History", "go", "history"),
            ];
            let mut fields = vec![kit::input("Form.TextArea", &format!("text-{number}"), "Dictated Text", &now.text, "")];
            let note = ui::text(&now.extra, "note");
            if !note.is_empty() {
                fields.push(kit::hint("", note));
            }
            kit::show(view, state, "Dictate", ui::node("Form", json!({"navigationTitle": "Dictate", "actionIds": actions}), fields))
        }
    }
}

fn recording(extra: &Value) -> String {
    let seconds = kit::size(&extra["seconds"], 0);
    let level = kit::size(&extra["level"], 0).min(20);
    let hint = if seconds == 0 && extra["waited"] == true { "\n\nNo sound has arrived yet. Tezbar may need permission to use the microphone." } else { "" };
    format!("# Recording {}:{:02}\n\n`{}{}`\n\nPress Enter when you are done.{hint}", seconds / 60, seconds % 60, "█".repeat(level), "░".repeat(20 - level))
}

// ---- History

async fn remember(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let entry = json!({"id": kit::new_id(), "text": text, "created": kit::now()});
    let done = sdk::update_store(ctx, HISTORY, move |store| {
        let items = kit::entries(store, "items")?;
        items.insert(0, entry);
        items.truncate(MAX_HISTORY);
        Ok(())
    });
    done.await.map(|_| ())
}

async fn history(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value, home: bool) -> CoreResult {
    let store = sdk::read_store(ctx, HISTORY).await.map_err(|_| "Your history could not be read")?;
    let mut all = kit::list(&store["items"]).to_vec();
    let id = data.as_str().unwrap_or_default();
    let text = || all.iter().find(|e| e["id"] == id).map(|e| ui::text(e, "text").to_owned()).ok_or_else(|| "This dictation no longer exists".to_owned());
    match verb {
        "search" => state["search"] = json!(kit::clip(ui::text(payload, "searchText"), 1000)),
        "copy" => return ui::copy_text(ctx, &text()?, "Copied").await,
        "paste" => {
            kit::paste(ctx, &text()?).await?;
            return Ok(ui::hud("Pasted"));
        }
        "remove" | "clear" => {
            let question = if verb == "clear" { ("Delete all dictations?", "Delete All") } else { ("Delete this dictation?", "Delete") };
            if !kit::confirm(ctx, question.0, "This cannot be undone.", question.1).await? {
                return Ok(sdk::unchanged());
            }
            let (id, every) = (id.to_owned(), verb == "clear");
            let store = sdk::update_store(ctx, HISTORY, move |store| {
                kit::entries(store, "items")?.retain(|e| !every && e["id"] != id.as_str());
                Ok(())
            });
            store.await?;
            let store = sdk::read_store(ctx, HISTORY).await.map_err(|_| "Your history could not be read")?;
            all = kit::list(&store["items"]).to_vec();
        }
        _ => {}
    }
    let words: Vec<String> = ui::text(state, "search").to_lowercase().split_whitespace().map(str::to_owned).collect();
    let fits = |entry: &&Value| {
        let text = ui::text(entry, "text").to_lowercase();
        words.iter().all(|word| text.contains(word.as_str()))
    };
    let mut view = View::default();
    let row = |entry: &Value| {
        let (id, text) = (ui::text(entry, "id"), ui::text(entry, "text"));
        let actions = vec![view.act("Copy Text", "copy", id), view.act("Paste Text", "paste", id), view.act("Delete Dictation", "remove", id), view.act("Delete All Dictations", "clear", Value::Null)];
        let mut row = ui::list_item(id, &ui::clean_line(text, 300), "", None, actions);
        kit::accessories(&mut row, &[&kit::local_time(&entry["created"])]);
        kit::panel(&mut row, &kit::plain(&kit::clip(text, 15_000)), vec![]);
        row
    };
    let mut rows: Vec<Value> = all.iter().filter(fits).take(MAX_HISTORY).map(row).collect();
    let any = !rows.is_empty();
    if !any {
        let (title, hint) = if all.is_empty() { ("No dictations yet", "What you dictate appears here") } else { ("Nothing found", "Try another word") };
        rows.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let mut props = json!({"navigationTitle": "Dictation History", "searchBarPlaceholder": "Search dictations", "isShowingDetail": any, "__hasServerSearch": true, "filtering": false});
    if home {
        props["backActionId"] = json!(view.hook("go", "dictate"));
    }
    Ok(kit::show(view, state, "Dictation History", ui::node("List", props, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(phase: Phase, stage: &str) -> Vec<String> {
        let now = Snapshot { text: "Привет".into(), phase, extra: json!({"stage": stage, "seconds": 65, "level": 99}) };
        let reply = draw(&mut json!({}), &now);
        kit::list(&reply["actions"]).iter().map(|a| ui::text(a, "title").to_owned()).collect()
    }

    #[test]
    fn actions_fit_the_stage() {
        assert_eq!(titles(Phase::Working, "recording"), ["Stop and Transcribe", "Cancel"]);
        assert_eq!(titles(Phase::Working, "transcribing"), ["Cancel"]);
        assert_eq!(titles(Phase::Failed("x".into()), "recording")[0], "Dictate Again");
        assert_eq!(titles(Phase::Failed("x".into()), "transcribing")[..2], ["Transcribe Again", "Dictate Again"]);
        assert_eq!(titles(Phase::Done, "refining")[0], "Paste Text");
    }

    #[test]
    fn the_meter_stays_in_its_box() {
        let shown = recording(&json!({"seconds": 65, "level": 99}));
        assert!(shown.contains("Recording 1:05") && shown.matches('█').count() == 20 && !shown.contains('░'), "{shown}");
        assert!(recording(&json!({"waited": true})).contains("microphone"));
    }
}
