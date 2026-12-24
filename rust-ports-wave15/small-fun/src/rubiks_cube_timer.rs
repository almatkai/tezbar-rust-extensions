//! Rubiks Cube Timer: scramble, optional inspection, timer, saved solves and csTimer files.
mod solves;

use crate::{kit, random};
use chrono::Local;
use serde_json::{json, Value};
use solves::{Solve, DNF};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View};

const STORE: &str = "solves";
const MAX_FILE: u64 = 32 * 1024 * 1024;

const NOTATION: &str = "# Cube notation

A letter turns one face a quarter turn clockwise, seen from in front of that face.

- **R** right, **L** left
- **U** up, **D** down
- **F** front, **B** back

**What can follow a letter**

- **'** turns the other way, so R' is a quarter turn back
- **2** is a half turn, so U2 turns the top twice

Scrambles use only these turns. Guides also use the following ones.

**Two layers at once:** a small letter, such as r, also turns the middle layer next to that face.

**Middle layers:** M turns in the direction of L, E in the direction of D, and S in the direction of F.

**Whole cube:** x turns the cube like R, y like U, and z like F.
";

// ---- settings ----

struct Settings {
    size: &'static str,
    hide_timer: bool,
    /// Milliseconds between two values of the running timer.
    step: u64,
    inspection: bool,
    /// Milliseconds.
    inspection_time: u64,
    hide_inspection: bool,
}

impl Settings {
    fn read(preferences: &Value) -> Self {
        let seconds = match &preferences["inspectionSeconds"] {
            Value::String(text) => text.trim().replace(',', ".").parse().ok(),
            other => other.as_f64(),
        };
        let seconds = seconds.filter(|s: &f64| *s > 0.0 && *s <= 3600.0).unwrap_or(15.0);
        Settings {
            size: if preferences["cubeSize"] == "2x2" { "2x2" } else { "3x3" },
            hide_timer: preferences["hideTimer"] == true,
            step: match ui::text(preferences, "precision") {
                "whole" => 1000,
                "half" => 500,
                "hundredths" => 10,
                _ => 100,
            },
            inspection: preferences["inspection"] == true,
            inspection_time: (seconds * 1000.0) as u64,
            hide_inspection: preferences["hideInspection"] != false,
        }
    }

    /// Two seconds over the inspection time is still allowed, for two seconds of penalty.
    fn penalty(&self, inspected: u64) -> i64 {
        if inspected > self.inspection_time + 2000 {
            DNF
        } else if inspected > self.inspection_time {
            2000
        } else {
            0
        }
    }

    fn countdown(&self, inspected: u64) -> String {
        match self.penalty(inspected) {
            DNF => "DNF".into(),
            0 => self.inspection_time.div_ceil(1000).saturating_sub(inspected / 1000).to_string(),
            _ => "+2".into(),
        }
    }
}

/// The running time, cut to the chosen step.
fn running(time: u64, step: u64) -> String {
    let time = time / step * step;
    let (minutes, seconds, rest) = (time / 60_000, time % 60_000 / 1000, time % 1000);
    let fraction = match step {
        1000 => String::new(),
        10 => format!(".{:02}", rest / 10),
        _ => format!(".{}", rest / 100),
    };
    if minutes > 0 { format!("{minutes}:{seconds:02}{fraction}") } else { format!("{seconds}{fraction}") }
}

// ---- redrawing while the time runs ----

static NEXT: AtomicU64 = AtomicU64::new(1);
static RUNNING: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

fn clocks() -> MutexGuard<'static, Option<HashSet<u64>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the app for a new drawing at every step, until `stop_clock` or the end of the session.
fn start_clock(ctx: &ExtensionContext, started: u64, step: u64) -> Result<u64, String> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    clocks().get_or_insert_with(HashSet::new).insert(id);
    // More than twenty drawings a second would not be visible.
    let step = step.max(50);
    let session = ctx.clone();
    ctx.spawn(async move {
        loop {
            let elapsed = kit::now_ms().saturating_sub(started);
            tokio::time::sleep(Duration::from_millis(step - elapsed % step)).await;
            let wanted = clocks().as_ref().is_some_and(|all| all.contains(&id));
            if !wanted || session.invalidate().is_err() {
                break;
            }
        }
    })?;
    Ok(id)
}

/// Ends the clock of this session. Returns whether one was running.
fn stop_clock(state: &mut Value) -> bool {
    let id = state["clock"].take().as_u64().unwrap_or(0);
    clocks().as_mut().is_some_and(|all| all.remove(&id))
}

/// A redraw that was already on its way when a key was pressed makes the app ignore the answer to
/// that key. One more redraw, asked for when the answer is ready, shows the new state in any case.
fn redraw_soon(ctx: &ExtensionContext) {
    let session = ctx.clone();
    let _ = ctx.spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let _ = session.invalidate();
    });
}

// ---- saved solves ----

fn of_size(all: &[Solve], size: &str) -> Vec<Solve> {
    all.iter().filter(|solve| solve.size == size).cloned().collect()
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<Solve>, String> {
    let stored = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved solves could not be read")?;
    Ok(solves::read(&stored))
}

async fn change<T: Send + 'static>(
    ctx: &ExtensionContext,
    work: impl FnOnce(&mut Vec<Solve>) -> T + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::channel();
    sdk::update_store(ctx, STORE, move |stored| {
        let mut all = solves::read(stored);
        let answer = work(&mut all);
        all.truncate(solves::MAX_SOLVES);
        stored["solves"] = json!(all);
        let _ = send.send(answer);
        Ok(())
    })
    .await
    .map_err(|_| "The solves could not be saved")?;
    receive.try_recv().map_err(|_| "The solves could not be saved".into())
}

async fn refresh_summary(ctx: &ExtensionContext, size: &str, state: &mut Value) {
    state["summary"] = json!(match load(ctx).await {
        Ok(all) => solves::summary(&of_size(&all, size)),
        Err(reason) => reason,
    });
}

// ---- screens ----

fn timer_screen(settings: &Settings, state: &mut Value) -> Value {
    let mut view = View::default();
    let elapsed = kit::now_ms().saturating_sub(state["started"].as_u64().unwrap_or(0));
    let phase = ui::text(state, "phase");
    let (main, big) = match phase {
        "solving" if settings.hide_timer => ("Stop Timer", "Solving…".into()),
        "solving" => ("Stop Timer", running(elapsed, settings.step)),
        "inspecting" if settings.hide_inspection => ("Start Solve", "Inspecting…".into()),
        "inspecting" => ("Start Solve", settings.countdown(elapsed)),
        _ => {
            let main = if settings.inspection { "Start Inspection" } else { "Start Timer" };
            let last = ui::text(state, "last");
            (main, if last.is_empty() { format!("Press Enter to {}", main.to_lowercase()) } else { last.to_owned() })
        }
    };
    let mut actions = vec![view.action(main, "advance", Value::Null)];
    let mut markdown = format!("```\n{}\n```\n\n# {big}\n", ui::text(state, "scramble"));
    if !matches!(phase, "solving" | "inspecting") {
        markdown.push_str(&format!("\n{}\n", ui::text(state, "summary")));
        let mut add = |title: &str, verb: &str, modifiers: &[&str], key: &str| {
            actions.push(kit::keyed(&mut view, title, (verb, Value::Null), modifiers, key));
        };
        add("New Scramble", "scramble", &["cmd"], "n");
        add("Cube Notation", "notation", &["cmd"], "/");
        add("Export to csTimer", "export", &["cmd", "shift"], "e");
        add("Import from csTimer", "import", &["cmd", "shift"], "i");
        add("Delete Last Time", "delete", &["ctrl"], "x");
        add("Clear All Times", "clear", &["ctrl", "shift"], "x");
        for action in view.actions.iter_mut().rev().take(2) {
            action["style"] = json!("destructive");
        }
    }
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    view.finish(state, "Rubiks Cube Timer", root)
}

fn notation_screen(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = view.action("Back to the Timer", "back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": NOTATION, "actionIds": [back], "backActionId": back}), vec![]);
    view.finish(state, "Cube Notation", root)
}

fn seconds_field(hint: &str) -> [Value; 2] {
    let props = json!({"id": "minSeconds", "title": "Skip Solves Under (seconds)", "placeholder": "0", "defaultValue": "0"});
    [ui::node("Form.TextField", props, vec![]), kit::description("", hint)]
}

fn export_screen(settings: &Settings, state: &mut Value) -> Value {
    let mut view = View::default();
    let save = view.submit("Export", "write", Value::Null);
    let back = view.callback("back", Value::Null);
    let folder = dirs::download_dir().or_else(dirs::home_dir).map(|p| p.display().to_string()).unwrap_or_default();
    let mut fields = vec![
        kit::description("", &format!("Saves your {} solves as a file that csTimer can import.", settings.size)),
        ui::node("Form.TextField", json!({"id": "folder", "title": "Folder", "defaultValue": folder}), vec![]),
    ];
    fields.extend(seconds_field("Faster solves are left out of the file. 0 exports everything."));
    let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
    view.finish(state, "Export to csTimer", root)
}

fn import_screen(settings: &Settings, state: &mut Value) -> Value {
    let mut view = View::default();
    let read = view.submit("Import", "read", Value::Null);
    let back = view.callback("back", Value::Null);
    let picker = json!({"id": "file", "title": "csTimer File", "allowMultipleSelection": false});
    let replace = json!({"id": "replace", "title": "Replace", "label": "Remove the saved solves of this cube first", "defaultValue": false});
    let mut fields = vec![
        kit::description("", &format!("Adds the solves of a csTimer export file (.txt) to your {} solves.", settings.size)),
        ui::node("Form.FilePicker", picker, vec![]),
        ui::node("Form.Checkbox", replace, vec![]),
    ];
    fields.extend(seconds_field("Faster solves are removed, also the ones you have already. 0 keeps everything."));
    let root = ui::node("Form", json!({"actionIds": [read], "backActionId": back}), fields);
    view.finish(state, "Import from csTimer", root)
}

fn show(settings: &Settings, state: &mut Value) -> Value {
    match ui::text(state, "screen") {
        "notation" => notation_screen(state),
        "export" => export_screen(settings, state),
        "import" => import_screen(settings, state),
        _ => timer_screen(settings, state),
    }
}

// ---- actions ----

/// Enter: inspection if it is on, then the solve, then the result. `now` was read before
/// anything else, so that slow work never counts as solving time.
async fn advance(ctx: &ExtensionContext, settings: &Settings, now: u64, state: &mut Value) -> CoreResult {
    let was_running = stop_clock(state);
    let reply = next_phase(ctx, settings, now, state).await;
    if was_running {
        redraw_soon(ctx);
    }
    reply
}

async fn next_phase(ctx: &ExtensionContext, settings: &Settings, now: u64, state: &mut Value) -> CoreResult {
    let elapsed = now.saturating_sub(state["started"].as_u64().unwrap_or(0));
    let phase = ui::text(state, "phase").to_owned();
    state["started"] = json!(now);
    if phase == "solving" {
        let penalty = state["penalty"].as_i64().unwrap_or(0);
        let solve = Solve {
            time: elapsed,
            scramble: ui::text(state, "scramble").to_owned(),
            date: Local::now().timestamp(),
            penalty,
            size: settings.size.to_owned(),
        };
        let plus = if penalty > 0 { " (+2)" } else { "" };
        state["last"] = json!(format!("{}{plus}", solves::clock(solve.result())));
        state["phase"] = json!("idle");
        state["scramble"] = json!(solves::scramble(settings.size, &mut random::below)?);
        let saved = change(ctx, move |all| all.insert(0, solve)).await;
        refresh_summary(ctx, settings.size, state).await;
        let reply = show(settings, state);
        return Ok(match saved {
            Ok(()) => reply,
            // The time stays on the screen.
            Err(reason) => kit::with_notice(reply, &reason, false),
        });
    }
    let inspect = phase != "inspecting" && settings.inspection;
    state["penalty"] = json!(if phase == "inspecting" { settings.penalty(elapsed) } else { 0 });
    state["phase"] = json!(if inspect { "inspecting" } else { "solving" });
    let hidden = if inspect { settings.hide_inspection } else { settings.hide_timer };
    if !hidden {
        state["clock"] = json!(start_clock(ctx, now, if inspect { 1000 } else { settings.step })?);
    }
    Ok(show(settings, state))
}

/// Finishes a change of the saved solves: the old result must not stay on the screen.
async fn done(ctx: &ExtensionContext, settings: &Settings, state: &mut Value, notice: &str) -> CoreResult {
    state["last"] = json!("");
    state["screen"] = json!("timer");
    refresh_summary(ctx, settings.size, state).await;
    Ok(kit::with_notice(show(settings, state), notice, true))
}

async fn delete_last(ctx: &ExtensionContext, settings: &Settings, state: &mut Value) -> CoreResult {
    let size = settings.size;
    let Some(last) = load(ctx).await?.into_iter().find(|solve| solve.size == size) else {
        return Err(format!("There is no saved {size} time to delete"));
    };
    let time = solves::clock(last.result());
    let question = format!("Delete the {size} time {time}?");
    if !kit::confirm(ctx, &question, "It cannot be restored.", "Delete").await? {
        return Ok(sdk::unchanged());
    }
    change(ctx, move |all| {
        if let Some(index) = all.iter().position(|solve| *solve == last) {
            all.remove(index);
        }
    })
    .await?;
    done(ctx, settings, state, &format!("Deleted {time}")).await
}

async fn clear(ctx: &ExtensionContext, settings: &Settings, state: &mut Value) -> CoreResult {
    let size = settings.size;
    let count = of_size(&load(ctx).await?, size).len();
    if count == 0 {
        return Err(format!("There are no saved {size} times to clear"));
    }
    let message = format!("This deletes {count} saved {size} times for good. Export them first to keep a copy.");
    if !kit::confirm(ctx, &format!("Clear all {size} times?"), &message, "Clear All").await? {
        return Ok(sdk::unchanged());
    }
    change(ctx, move |all| all.retain(|solve| solve.size != size)).await?;
    done(ctx, settings, state, &format!("Cleared all {size} times")).await
}

/// Seconds from a form as milliseconds. Empty means no limit.
fn limit(values: &Value) -> Result<u64, String> {
    let typed = ui::text(values, "minSeconds").trim().replace(',', ".");
    if typed.is_empty() {
        return Ok(0);
    }
    let seconds = typed.parse::<f64>().ok().filter(|s| (0.0..=86_400.0).contains(s));
    seconds.map(|s| (s * 1000.0).round() as u64).ok_or_else(|| "Enter the seconds as a number, or 0".into())
}

fn write_file(folder: &Path, text: &str) -> Result<PathBuf, String> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("Enter the full path of a folder that exists".into());
    }
    let path = folder.join(format!("cstimer_{}.txt", Local::now().format("%Y%m%d_%H%M%S")));
    let failed = |_| "The file could not be written to this folder".to_owned();
    // Two exports within one second must not replace each other.
    let mut file = std::fs::File::create_new(&path).map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    Ok(path)
}

async fn export(ctx: &ExtensionContext, settings: &Settings, values: &Value, state: &mut Value) -> CoreResult {
    let limit = limit(values)?;
    let chosen = solves::over(&of_size(&load(ctx).await?, settings.size), limit);
    if chosen.is_empty() {
        return Err(format!("There are no {} solves to export", settings.size));
    }
    let count = chosen.len();
    let folder = PathBuf::from(ui::text(values, "folder").trim().trim_matches('"'));
    let path = tokio::task::spawn_blocking(move || write_file(&folder, &solves::export(&chosen)))
        .await
        .map_err(|_| "The file could not be written to this folder")??;
    // The file is there, even if the file manager does not open.
    let _ = ctx.host("host.shell.reveal", json!({"path": path.display().to_string()})).await;
    state["screen"] = json!("timer");
    Ok(kit::with_notice(show(settings, state), &format!("Exported {count} solves to {}", path.display()), true))
}

fn read_file(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|_| "The file could not be opened")?;
    let mut bytes = vec![];
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|_| "The file could not be read")?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("The file is too large".into());
    }
    String::from_utf8(bytes).map_err(|_| "This is not a csTimer export file".into())
}

async fn import(ctx: &ExtensionContext, settings: &Settings, values: &Value, state: &mut Value) -> CoreResult {
    let size = settings.size;
    let limit = limit(values)?;
    let replace = values["replace"] == true;
    let file = values["file"].as_array().and_then(|files| files.first()).unwrap_or(&values["file"]);
    let path = file.as_str().filter(|path| !path.is_empty()).map(PathBuf::from).ok_or("Choose a file first")?;
    let now = Local::now().timestamp();
    let work = move || solves::import(&read_file(&path)?, size, now);
    let incoming = tokio::task::spawn_blocking(work).await.map_err(|_| "The file could not be read")??;

    let planned = solves::plan(&load(ctx).await?, &incoming, size, replace, limit);
    if planned.all.len() > solves::MAX_SOLVES {
        return Err(format!("Tezbar keeps at most {} solves", solves::MAX_SOLVES));
    }
    if planned.removed > 0 {
        let message = format!(
            "This removes {} saved {size} solves. You will have {} after the import. Export first to keep a copy.",
            planned.removed, planned.kept
        );
        if !kit::confirm(ctx, &format!("Remove saved {size} solves?"), &message, "Import").await? {
            return Ok(sdk::unchanged());
        }
    }
    let (added, known) = change(ctx, move |all| {
        let result = solves::plan(all, &incoming, size, replace, limit);
        *all = result.all;
        (result.added, result.known)
    })
    .await?;
    let notice = if known > 0 { format!("Imported {added} solves, {known} were saved already") } else { format!("Imported {added} solves") };
    done(ctx, settings, state, &notice).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let now = kit::now_ms();
    let settings = Settings::read(&payload["preferences"]);
    match op {
        "extension:run-command" => {
            let scramble = solves::scramble(settings.size, &mut random::below)?;
            *state = json!({"screen": "timer", "phase": "idle", "last": "", "scramble": scramble});
            refresh_summary(ctx, settings.size, state).await;
            Ok(show(&settings, state))
        }
        "extension:invoke-action" => {
            let Some((verb, _)) = ui::route(state, payload) else { return Ok(show(&settings, state)) };
            let values = &payload["formValues"];
            let idle = ui::text(state, "phase") == "idle";
            match verb.as_str() {
                "advance" => return advance(ctx, &settings, now, state).await,
                "back" => state["screen"] = json!("timer"),
                "scramble" if idle => {
                    state["scramble"] = json!(solves::scramble(settings.size, &mut random::below)?);
                    state["last"] = json!("");
                }
                screen @ ("notation" | "export" | "import") if idle => state["screen"] = json!(screen),
                "delete" if idle => return delete_last(ctx, &settings, state).await,
                "clear" if idle => return clear(ctx, &settings, state).await,
                "write" => return export(ctx, &settings, values, state).await,
                "read" => return import(ctx, &settings, values, state).await,
                _ => {}
            }
            Ok(show(&settings, state))
        }
        "extension:refresh-session" => Ok(show(&settings, state)),
        "extension:dispose-session" => {
            stop_clock(state);
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_time_is_cut_to_the_step() {
        for (time, step, text) in [
            (12_999, 1000, "12"),
            (12_999, 500, "12.5"),
            (12_399, 100, "12.3"),
            (12_345, 10, "12.34"),
            (61_050, 10, "1:01.05"),
            (61_050, 1000, "1:01"),
            (0, 100, "0.0"),
        ] {
            assert_eq!(running(time, step), text);
        }
    }

    #[test]
    fn inspection_penalties() {
        let settings = Settings::read(&json!({}));
        assert_eq!([0, 999, 1000, 14_999, 15_000].map(|t| settings.countdown(t)), ["15", "15", "14", "1", "0"]);
        assert_eq!([15_001, 17_000, 17_001].map(|t| settings.countdown(t)), ["+2", "+2", "DNF"]);
        assert_eq!([15_000, 15_001, 17_001].map(|t| settings.penalty(t)), [0, 2000, DNF]);
    }

    #[test]
    fn odd_settings_fall_back_to_the_defaults() {
        for seconds in ["", "abc", "-3", "0", "NaN", "inf", "1e99"] {
            assert_eq!(Settings::read(&json!({"inspectionSeconds": seconds})).inspection_time, 15_000, "{seconds}");
        }
        let settings = Settings::read(&json!({"inspectionSeconds": "7,5", "cubeSize": "9x9", "precision": "half"}));
        assert_eq!((settings.inspection_time, settings.size, settings.step), (7500, "3x3", 500));
        assert!(settings.hide_inspection && !settings.hide_timer);
    }

    #[test]
    fn limits_from_a_form() {
        let read = |text: &str| limit(&json!({"minSeconds": text}));
        assert_eq!((read(""), read("0"), read(" 2,5 ")), (Ok(0), Ok(0), Ok(2500)));
        assert!(["-1", "x", "NaN", "inf", "1e9"].iter().all(|text| read(text).is_err()));
    }
}
