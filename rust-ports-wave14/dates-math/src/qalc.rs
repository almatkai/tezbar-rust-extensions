//! Qalc: the Qalculate! calculator behind a search box.
//!
//! Each expression is one run of the `qalc` program, with its settings in this extension's data
//! folder. On Windows the official build can be installed there from GitHub.
use crate::kit::{self, MAIN};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::io::AsyncReadExt;

const DOWNLOADS: &str = "https://qalculate.github.io/downloads.html";
const HISTORY: usize = 200;
const MAX_EXPRESSION: usize = 4_000;
const MAX_OUTPUT: u64 = 256 * 1024;
/// English words, a comma between arguments, and no questions, because nobody could answer them.
const SETTINGS: &str = "[General]\nversion=5.12.0\nignore_locale=1\nauto_update_exchange_rates=0\ndecimal_comma=0\n\
    dot_as_separator=0\ncomma_as_separator=0\n[Mode]\nimplicit_question_asked=1\ntemperature_calculation=0\nsinc_function=0\n";

// ---- The program ----

fn installed(data: &Path) -> PathBuf {
    data.join("qalc").join("qalculate").join("qalc.exe")
}

/// Every place that is looked at, in order.
fn places(preferences: &Value, data: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if cfg!(windows) {
        out.push(installed(data));
    }
    let chosen = &preferences["qalcPath"];
    let chosen = chosen.as_str().or(chosen[0].as_str()).or(chosen["path"].as_str()).unwrap_or_default();
    for text in [chosen, ui::text(preferences, "qalcPathText")].map(str::trim).into_iter().filter(|t| !t.is_empty()) {
        let path = match text.strip_prefix("~/").and_then(|rest| Some(kit::home()?.join(rest))) {
            Some(path) => path,
            None => PathBuf::from(text),
        };
        if path.is_absolute() {
            out.extend([path.clone(), path.join("qalc")]);
            if cfg!(windows) {
                out.push(path.join("qalc.exe"));
            }
        }
    }
    let name = if cfg!(windows) { "qalc.exe" } else { "qalc" };
    out.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths).filter(|p| p.is_absolute()).map(|p| p.join(name)));
    // An app started from the Dock gets a short PATH without Homebrew.
    if cfg!(target_os = "macos") {
        out.extend(["/opt/homebrew/bin/qalc", "/usr/local/bin/qalc"].map(PathBuf::from));
    }
    out
}

fn locate(preferences: &Value, data: &Path) -> Option<PathBuf> {
    places(preferences, data).into_iter().find(|path| path.is_file())
}

/// Runs qalc once. Dropping the future ends the program.
async fn run(program: &Path, data: &Path, arguments: &[&str], seconds: u64) -> Result<String, String> {
    let folder = data.join("settings");
    let config = folder.join("qalc.cfg");
    if !config.is_file() {
        let failed = |e: std::io::Error| format!("The settings of qalc could not be saved: {e}");
        tokio::fs::create_dir_all(&folder).await.map_err(failed)?;
        tokio::fs::write(&config, SETTINGS).await.map_err(failed)?;
    }
    let mut command = tokio::process::Command::new(program);
    command
        .args(["-c=0"])
        .args(arguments)
        .env("QALCULATE_USER_DIR", &folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let failed = |e: std::io::Error| format!("{} could not be started: {e}", program.display());
    let mut child = command.spawn().map_err(failed)?;
    let output = child.stdout.take().ok_or("qalc gave no output")?;
    let mut bytes = vec![];
    let read = async {
        output.take(MAX_OUTPUT).read_to_end(&mut bytes).await.map_err(|e| format!("The answer of qalc could not be read: {e}"))
    };
    match tokio::time::timeout(Duration::from_secs(seconds), read).await {
        Ok(result) => result?,
        Err(_) => return Err("qalc took too long. Try a simpler expression".into()),
    };
    // The exit code only says that there were messages, and those are in the output too.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// ---- Its answers ----

#[derive(Debug, Default, PartialEq)]
struct Answer {
    /// The expression as qalc understood it.
    understood: String,
    /// `=` or `≈` or nothing, and a value.
    results: Vec<(&'static str, String)>,
    messages: Vec<String>,
}

/// Splits `a = b = approx. c` outside of parentheses.
fn sides(line: &str) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let (mut depth, mut from, mut sign) = (0usize, 0, "");
    let mut push = |sign: &'static str, text: &str| match text.trim().strip_prefix("approx. ") {
        Some(value) => out.push(("≈", value.trim().to_owned())),
        None => out.push((sign, text.trim().to_owned())),
    };
    for (at, c) in line.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '=' | '≈' if depth == 0 && line[..at].ends_with(' ') && line[at + c.len_utf8()..].starts_with(' ') => {
                push(sign, &line[from..at]);
                from = at + c.len_utf8();
                sign = if c == '=' { "=" } else { "≈" };
            }
            _ => {}
        }
    }
    push(sign, &line[from..]);
    out
}

/// A calculation of more than a moment writes a line such as `Calculating.....` first.
fn progress(line: &str) -> bool {
    let words = line.trim_end_matches('.').trim_end();
    let words = words.strip_suffix("(press Enter to abort)").unwrap_or(words).trim_end();
    matches!(words, "" | "Calculating" | "Processing" | "Factorizing" | "Expanding" | "Expanding partial fractions")
}

fn read(output: &str) -> Answer {
    let mut answer = Answer::default();
    let lines = output.lines().map(str::trim).filter(|line| !progress(line));
    for line in lines.take(200) {
        if let Some(message) = line.strip_prefix("warning: ").or(line.strip_prefix("error: ")) {
            answer.messages.push(ui::clean_line(message, 500));
        } else if answer.understood.is_empty() {
            let mut sides = sides(line);
            answer.understood = sides.remove(0).1;
            answer.results = sides;
        } else {
            answer.results.push(("", line.to_owned()));
        }
    }
    // An equation is repeated in full before its solutions.
    if answer.results.iter().any(|(sign, _)| sign.is_empty()) {
        for (sign, value) in answer.results.iter().take_while(|(sign, _)| !sign.is_empty()) {
            answer.understood.push_str(&format!(" {sign} {value}"));
        }
        answer.results.retain(|(sign, _)| sign.is_empty());
    }
    if answer.results.is_empty() && !answer.understood.is_empty() {
        answer.results.push(("", answer.understood.clone()));
    }
    answer
}

// ---- Installing on Windows ----

#[cfg(windows)]
mod install {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::{Cursor, Read};
    use tezbar_port_kit::web::Request;

    const ARCHIVE: &str = "https://github.com/Qalculate/libqalculate/releases/download/v5.12.0/qalculate-5.12.0-x64.zip";
    const SHA256: &str = "baf4f9612277c7e4ec5e4bdf0ff0a0487b25b5b7c159224bd910fe6f2957d4a2";
    const MAX_FILES: usize = 10_000;
    const MAX_SIZE: u64 = 1024 * 1024 * 1024;

    pub async fn run(data: &Path) -> Result<(), String> {
        let reply = Request::get(ARCHIVE).limit(120 * 1024 * 1024).timeout(280).follow().send().await?;
        let archive = reply.success()?.body;
        let data = data.to_owned();
        tokio::task::spawn_blocking(move || {
            let found: String = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
            if found != SHA256 {
                return Err("The downloaded file is not the expected version of qalc, so nothing was installed".into());
            }
            unpack(&archive, &data)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Every file must be a plain relative path below `qalculate/`.
    fn safe(name: &str) -> bool {
        let good = |part: &str| {
            !part.is_empty() && !part.ends_with(['.', ' ']) && !part.chars().any(|c| c.is_control() || r#"\:<>"|?*"#.contains(c))
        };
        name.starts_with("qalculate/") && name.split('/').all(good)
    }

    /// Unpacks next to the final place first, so that a stopped installation leaves nothing half done.
    pub fn unpack(archive: &[u8], data: &Path) -> Result<(), String> {
        let broken = |e: String| format!("qalc could not be unpacked: {e}");
        let mut archive = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| broken(e.to_string()))?;
        std::fs::create_dir_all(data).map_err(|e| broken(e.to_string()))?;
        let staging = tempfile::Builder::new().prefix("qalc-").tempdir_in(data).map_err(|e| broken(e.to_string()))?;
        let mut left = MAX_SIZE;
        if archive.len() > MAX_FILES {
            return Err(broken("too many files".into()));
        }
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).map_err(|e| broken(e.to_string()))?;
            if file.is_dir() {
                continue;
            }
            if !safe(file.name()) {
                return Err(broken("a file has an unsafe name".into()));
            }
            let path = staging.path().join(file.name());
            let parent = path.parent().unwrap_or(staging.path());
            std::fs::create_dir_all(parent).map_err(|e| broken(e.to_string()))?;
            let mut out = std::fs::File::create_new(&path).map_err(|e| broken(e.to_string()))?;
            let written = std::io::copy(&mut (&mut file).take(left + 1), &mut out).map_err(|e| broken(e.to_string()))?;
            left = left.checked_sub(written).ok_or_else(|| broken("the files are too large".into()))?;
        }
        if !staging.path().join("qalculate").join("qalc.exe").is_file() {
            return Err(broken("the program is missing".into()));
        }
        let place = data.join("qalc");
        let old = staging.path().join("old");
        if place.exists() {
            std::fs::rename(&place, &old).map_err(|e| broken(e.to_string()))?;
        }
        std::fs::create_dir(&place)
            .and_then(|()| std::fs::rename(staging.path().join("qalculate"), place.join("qalculate")))
            .map_err(|e| {
                let _ = std::fs::remove_dir(&place);
                let _ = std::fs::rename(&old, &place);
                broken(e.to_string())
            })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;

        fn archive(files: &[(&str, &str)]) -> Vec<u8> {
            let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
            for (name, text) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap().into_inner()
        }

        #[test]
        fn an_archive_replaces_the_installation() {
            let root = tempfile::tempdir().unwrap();
            for version in ["one", "two"] {
                unpack(&archive(&[("qalculate/qalc.exe", version), ("qalculate/share/a.xml", "x")]), root.path()).unwrap();
                assert_eq!(std::fs::read_to_string(installed(root.path())).unwrap(), version);
            }
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1, "Nothing else may stay behind");
        }

        #[test]
        fn a_bad_archive_changes_nothing() {
            let root = tempfile::tempdir().unwrap();
            unpack(&archive(&[("qalculate/qalc.exe", "good")]), root.path()).unwrap();
            for files in [
                &[("qalculate/other.txt", "x")][..],
                &[("qalculate/qalc.exe", "x"), ("../evil.txt", "x")],
                &[("qalculate/qalc.exe", "x"), ("qalculate/../../evil.txt", "x")],
                &[("qalculate/qalc.exe", "x"), ("qalculate/c:evil", "x")],
            ] {
                assert!(unpack(&archive(files), root.path()).is_err());
            }
            assert!(unpack(b"not a zip", root.path()).is_err());
            assert_eq!(std::fs::read_to_string(installed(root.path())).unwrap(), "good");
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }
}

// ---- Views ----

fn expression(state: &Value) -> String {
    // "Replace Input" cannot write into the search box, so it counts until the next key.
    ui::clean_line(state["replaced"].as_str().unwrap_or(ui::text(state, "query")), MAX_EXPRESSION)
}

fn missing(preferences: &Value, data: &Path, problem: &str, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut ids = vec![];
    let mut markdown = String::from("# Qalc is not installed\n\n");
    if !problem.is_empty() {
        markdown.push_str(&format!("**{}**\n\n", ui::escape_markdown(problem)));
    }
    if cfg!(windows) {
        ids.push(view.action("Install Qalc", "install", Value::Null));
        markdown.push_str(
            "**Install Qalc** downloads the official Qalculate! 5.12.0 for Windows from GitHub (66 MB) into the data folder of this extension. \
             This can take a few minutes.\n\nIf you already have it, set the path to `qalc.exe` in the settings.\n",
        );
    } else {
        markdown.push_str("Install it with `brew install libqalculate`, or set the path to `qalc` in the settings.\n");
    }
    ids.push(view.action("Open Settings", "settings", Value::Null));
    ids.push(view.action("Try Again", "again", Value::Null));
    ids.push(view.action("Open Download Page", "downloads", Value::Null));
    let mut seen: Vec<String> = places(preferences, data).iter().take(4).map(|p| format!("- `{}`", p.display().to_string().replace('`', ""))).collect();
    seen.push("- the folders in `PATH`".into());
    markdown.push_str(&format!("\nPlaces checked:\n\n{}\n", seen.join("\n")));
    view.finish(state, "Qalc", ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let preferences = &payload["preferences"];
    let data = &ctx.paths.data_dir;
    let Some(program) = locate(preferences, data) else { return missing(preferences, data, "", state) };
    let expression = expression(state);
    let mut view = ui::View::default();
    let mut sections = vec![];
    if expression.is_empty() {
        state["answer"] = Value::Null;
    } else {
        // A saved or deleted history entry draws the same answer again.
        if state["answer"]["expression"] != json!(expression) {
            let output = run(&program, data, &["--", &expression], 20).await;
            state["answer"] = json!({"expression": expression, "output": output.as_deref().unwrap_or_default(), "problem": output.as_ref().err()});
        }
        let answer = read(ui::text(&state["answer"], "output"));
        let problem = state["answer"]["problem"].as_str().map(str::to_owned);
        let first = answer.results.first().map(|(_, value)| value.clone()).unwrap_or_default();
        let execute = kit::keyed(&mut view, "Save to History", "execute", json!({"e": expression, "a": first}), &[MAIN, "return"]);
        let mut rows = vec![];
        for (i, (sign, value)) in answer.results.iter().enumerate() {
            let ids = vec![view.action("Copy Result", "copy", value.as_str()), execute.clone()];
            let shown = ui::clean_line(value, 400);
            rows.push(ui::list_item(&format!("result-{i}"), if shown.is_empty() { "(empty)" } else { &shown }, "", Some(sign).filter(|s| **s != "=").copied(), ids));
        }
        for (i, message) in answer.messages.iter().take(8).enumerate() {
            let mut ids = vec![];
            if message.contains("exchange rates") {
                ids.push(view.action("Update Exchange Rates", "rates", Value::Null));
            }
            ids.push(view.action("Copy Message", "copy", message.as_str()));
            let mut row = ui::list_item(&format!("message-{i}"), message, "", None, ids);
            row["props"]["icon"] = json!({"source": "Info", "tintColor": "orange"});
            rows.push(row);
        }
        if let Some(problem) = problem.or_else(|| rows.is_empty().then(|| "qalc gave no answer".to_owned())) {
            let ids = vec![view.action("Try Again", "again", Value::Null), view.action("Open Settings", "settings", Value::Null)];
            let mut row = ui::list_item("problem", &ui::clean_line(&problem, 400), "", None, ids);
            row["props"]["icon"] = json!({"source": "ExclamationMark", "tintColor": "red"});
            rows.push(row);
        }
        let title = if answer.understood.is_empty() { &expression } else { &answer.understood };
        sections.push(ui::section(&ui::clean_line(title, 300), rows));
    }

    let store = sdk::read_store(ctx, "history").await.unwrap_or_default();
    let mut rows = vec![];
    for (i, entry) in store["list"].as_array().into_iter().flatten().take(HISTORY).enumerate() {
        let (question, result) = (ui::text(entry, "e"), ui::text(entry, "a"));
        let ids = vec![
            view.action("Replace Input", "replace", question),
            view.action("Copy Result", "copy", result),
            kit::keyed(&mut view, "Delete from History", "delete", question, &["ctrl", "x"]),
            view.action("Clear History", "clear", Value::Null),
        ];
        let result = ui::clean_line(result, 200);
        rows.push(ui::list_item(&format!("history-{i}"), &ui::clean_line(question, 300), "", Some(&result), ids));
    }
    if !rows.is_empty() {
        sections.push(ui::section("History", rows));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "Type a calculation", "For example 5 km to miles, sqrt(2) or x^2 = 4", &[]));
    }
    let props = json!({"searchBarPlaceholder": "Calculate or convert anything", "__hasServerSearch": true, "filtering": false});
    view.finish(state, "Qalc", ui::node("List", props, sections))
}

async fn change_history(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, "history", move |store| {
        let mut list = store["list"].as_array().cloned().unwrap_or_default();
        change(&mut list);
        list.truncate(HISTORY);
        store["list"] = Value::Array(list);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ""});
            Ok(show(ctx, payload, state).await)
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), MAX_EXPRESSION));
            state["replaced"] = Value::Null;
            // A newer key cancels this call before a program is started.
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(show(ctx, payload, state).await)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(ctx, payload, state).await) };
            let text = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, &text, "Copied to clipboard").await,
                "settings" => return kit::settings(ctx).await,
                "downloads" => return ui::open_url(ctx, DOWNLOADS).await,
                "again" => state["answer"] = Value::Null,
                "replace" => state["replaced"] = json!(text),
                "execute" => {
                    change_history(ctx, move |list| {
                        list.retain(|entry| entry["e"] != data["e"]);
                        list.insert(0, data);
                    })
                    .await?;
                }
                "delete" => change_history(ctx, move |list| list.retain(|entry| ui::text(entry, "e") != text)).await?,
                "clear" => {
                    if !kit::confirm(ctx, "Clear the history?", "All saved calculations will be deleted.", "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    change_history(ctx, Vec::clear).await?;
                }
                "rates" => {
                    let program = locate(&payload["preferences"], &ctx.paths.data_dir).ok_or("qalc was not found")?;
                    let output = run(&program, &ctx.paths.data_dir, &["-e", "--", "1 EUR to USD"], 60).await?;
                    if let Some(problem) = read(&output).messages.iter().find(|m| m.contains("exchange rates last")) {
                        return Err(format!("The exchange rates could not be updated. {problem}"));
                    }
                    state["answer"] = Value::Null;
                }
                #[cfg(windows)]
                "install" => {
                    if let Err(problem) = install::run(&ctx.paths.data_dir).await {
                        return Ok(missing(&payload["preferences"], &ctx.paths.data_dir, &problem, state));
                    }
                }
                _ => {}
            }
            Ok(show(ctx, payload, state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(understood: &str, results: &[(&'static str, &str)], messages: &[&str]) -> Answer {
        Answer {
            understood: understood.into(),
            results: results.iter().map(|(sign, value)| (*sign, (*value).to_owned())).collect(),
            messages: messages.iter().map(|m| (*m).to_owned()).collect(),
        }
    }

    #[test]
    fn answers_of_qalc_are_read() {
        // Real output of qalc 5.12.0.
        assert_eq!(read("2 + 2 = 4\n"), answer("2 + 2", &[("=", "4")], &[]));
        assert_eq!(read("1 / 3 = approx. 0.3333333333\r\n"), answer("1 / 3", &[("≈", "0.3333333333")], &[]));
        assert_eq!(read("sinc(1) = sin(1) = approx. 0.8414709848"), answer("sinc(1)", &[("=", "sin(1)"), ("≈", "0.8414709848")], &[]));
        assert_eq!(
            read("warning: Something.\n(x^2) = 4\nx = 2 or x = -2\n"),
            answer("(x^2) = 4", &[("", "x = 2 or x = -2")], &["Something."])
        );
        assert_eq!(read("error: \"foo\" is not valid.\n"), answer("", &[], &["\"foo\" is not valid."]));
        assert_eq!(read("(a = b) ≈ [1  2; 3  4]"), answer("(a = b)", &[("≈", "[1  2; 3  4]")], &[]));
        assert_eq!(read("Calculating.............\n100! = 5\n"), answer("100!", &[("=", "5")], &[]));
        assert_eq!(read("Processing (press Enter to abort)..\nCalculating\n...\n1 + 1 = 2"), answer("1 + 1", &[("=", "2")], &[]));
        assert_eq!(read("x >= 2"), answer("x >= 2", &[("", "x >= 2")], &[]));
        assert_eq!(read(""), Answer::default());
        assert_eq!(read(") = ( = 🙂 ="), answer(")", &[("=", "( = 🙂 =")], &[]));
    }

    #[test]
    fn the_program_is_searched_in_the_settings() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("bin");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("qalc"), "").unwrap();
        let data = root.path().join("data");
        assert_eq!(locate(&json!({"qalcPathText": folder}), &data), Some(folder.join("qalc")));
        assert_eq!(locate(&json!({"qalcPath": folder.join("qalc")}), &data), Some(folder.join("qalc")));
        assert!(places(&json!({"qalcPathText": "qalc"}), &data).iter().all(|p| p.is_absolute()));
    }
}
