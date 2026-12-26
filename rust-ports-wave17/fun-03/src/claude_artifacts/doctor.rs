//! Checks whether published artifacts are recorded, and what is missing from the index.
use super::{hooks::{self, Recorder, Status}, index::{self, Index}, transcripts};
use crate::{files::{self, Stopped}, kit::{self, text}};
use regex::Regex;
use serde_json::{json, Value};
use std::{collections::HashSet, fs::{self, File}, path::{Path, PathBuf}, process::Stdio, time::Duration};

/// An id in the current form that no real artifact has.
const TEST_ID: &str = "TezbarDoctorSelfTest1";
/// The recorder itself waits at most ten seconds for its lock.
const TEST_LIMIT: Duration = Duration::from_secs(15);

pub fn log() -> PathBuf {
    index::folder().join("artifacts-hook.log")
}

/// The shell Claude Code runs hooks with.
fn shell() -> Option<PathBuf> {
    if !cfg!(windows) || cfg!(feature = "fixture-network") {
        return files::find("sh", &[]);
    }
    // Not the bash.exe of Windows itself: that one belongs to Linux on Windows and sees other files.
    let named = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    let roots = [("ProgramFiles", "Git"), ("ProgramFiles(x86)", "Git"), ("LOCALAPPDATA", "Programs/Git")];
    let usual = roots.iter().filter_map(|(name, folder)| Some(Path::new(&std::env::var_os(name)?).join(folder).join("bin/bash.exe")));
    named.into_iter().chain(usual).find_map(|path| files::at(&path))
}

fn check(id: &str, title: &str, state: &str, detail: String) -> Value {
    json!({"id": id, "title": title, "state": state, "detail": detail})
}

/// Adds what to do: a sentence and the name of the action that does it.
fn fix(mut check: Value, how: impl Into<String>, action: &str) -> Value {
    check["fix"] = json!(how.into());
    check["action"] = json!(action);
    check
}

async fn dependencies(shell: Option<&Path>) -> Value {
    const TITLE: &str = "Hook Dependencies";
    let Some(shell) = shell else {
        let check = check("dependencies", TITLE, "fail", "Git Bash was not found. Claude Code needs it to run hooks on Windows.".into());
        return fix(check, "Install Git for Windows, for example with: winget install --id Git.Git -e", "");
    };
    let mut missing = vec![];
    for name in ["jq", "perl"] {
        let mut command = files::command(shell);
        command.args(["-c", "command -v \"$1\"", "sh", name]);
        if !files::run(command, Duration::from_secs(10)).await.is_ok_and(|(status, _)| status.success()) {
            missing.push(name);
        }
    }
    if missing.is_empty() {
        return check("dependencies", TITLE, "ok", "The programs jq and perl are both there.".into());
    }
    let install = if !cfg!(windows) {
        format!("Install with: brew install {}", missing.join(" "))
    } else if missing == ["jq"] {
        "Install with: winget install --id jqlang.jq -e".into()
    } else {
        "Install jq with: winget install --id jqlang.jq -e. Perl is part of Git for Windows.".into()
    };
    let check = check("dependencies", TITLE, "fail", format!("Not found: {}.", missing.join(", ")));
    fix(check, format!("{install}. Without them the recorder ends without a word and records nothing."), "")
}

/// Whether the recorder can run, and the check that says so.
fn script(recorder: &Recorder) -> (bool, Value) {
    const TITLE: &str = "Recorder Script";
    let path = &recorder.script;
    let shown = path.display();
    let info = fs::metadata(path).ok().filter(|info| info.is_file());
    let Some(info) = info else {
        let check = check("script", TITLE, "fail", format!("There is no script at {shown}."));
        return (false, fix(check, "Install the recorder. The setup prompt has Claude Code do it.", "setup"));
    };
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&info.permissions()) & 0o111 != 0;
    // On Windows the first line of a script decides.
    #[cfg(not(unix))]
    let executable = info.is_file();
    if File::open(path).is_err() {
        let check = check("script", TITLE, "fail", format!("The script at {shown} cannot be read."));
        return (false, fix(check, "Allow your user to read the file.", ""));
    }
    if recorder.launcher.is_none() && !executable {
        let check = check("script", TITLE, "fail", format!("The script at {shown} may not be executed."));
        return (false, fix(check, format!("Run: chmod +x \"{shown}\""), ""));
    }
    (true, check("script", TITLE, "ok", format!("Installed at {shown}.")))
}

fn registration(status: Status) -> Value {
    let result = |state, detail: &str| check("registration", "Hook Registration", state, detail.into());
    match status {
        Status::Registered => result("ok", "Registered to run after the Artifact tool."),
        Status::Missing => fix(result("fail", "No recorder is registered in the settings of Claude Code."), "Copy the setup prompt and paste it into Claude Code.", "setup"),
        Status::Disabled => {
            let check = result("fail", "Hooks are switched off in the settings of Claude Code, by disableAllHooks or allowManagedHooksOnly.");
            fix(check, "Remove these two settings from ~/.claude/settings.json and settings.local.json.", "unblock")
        }
        Status::Unknown => fix(result("unknown", "The settings of Claude Code could not be read."), "Check that ~/.claude/settings.json exists and is valid JSON.", ""),
    }
}

/// Runs the recorder once with a temporary home folder and looks at what it wrote. A script can be
/// installed, registered and running and still not understand the addresses of today.
async fn exercise(shell: &Path, recorder: &Recorder) -> Result<(), String> {
    let path = recorder.script.clone();
    let source = kit::blocking(move || fs::read(path).map_err(|error| format!("The script could not be read: {error}"))).await?;
    let own = Regex::new(r"\$\{?HOME\}?/\.claude/artifacts\.json").map_err(|error| error.to_string())?;
    if !own.is_match(&String::from_utf8_lossy(&source)) {
        return Err("Not tested: this script does not take the place of the index from $HOME, so a test could change your real index.".into());
    }
    let failed = |error: std::io::Error| format!("The test could not be prepared: {error}");
    let home = tempfile::Builder::new().prefix("tezbar-doctor-").tempdir().map_err(failed)?;
    fs::create_dir(home.path().join(".claude")).map_err(failed)?;
    let payload = json!({
        "cwd": home.path(), "tool_name": "Artifact", "tool_input": {"file_path": home.path().join("self-test.html")},
        "tool_response": {
            "url": format!("https://claude.ai/artifact/{TEST_ID}"), "artifact_id": "00000000-0000-4000-8000-000000000000",
            "title": "Doctor Self-Test", "updated": false, "audience": "owner",
        },
    });
    let input = home.path().join("payload.json");
    fs::write(&input, payload.to_string()).map_err(failed)?;
    let mut command = files::command(shell);
    // The launcher is one of a fixed list; the path of the script is an argument and never code.
    let line = recorder.launcher.map_or("exec \"$1\"".to_owned(), |launcher| format!("exec {launcher} \"$1\""));
    let script = recorder.script.to_string_lossy().into_owned();
    let script = if cfg!(windows) { script.replace('\\', "/") } else { script };
    command.args(["-c", &line, "sh", &script]).env("HOME", home.path()).current_dir(home.path());
    command.stdin(Stdio::from(File::open(&input).map_err(failed)?));
    let real = index::path();
    let before = index::fingerprint(&real);
    let ended = files::run(command, TEST_LIMIT).await;
    if index::fingerprint(&real) != before {
        return Err("Your real index changed during the test, which used a temporary home folder. The script may write to a fixed place.".into());
    }
    let written = fs::read(home.path().join(".claude").join("artifacts.json")).ok();
    let content: Option<Value> = written.as_deref().and_then(|raw| serde_json::from_slice(raw).ok());
    let rows = content.as_ref().map(|content| kit::array(content.get("artifacts").unwrap_or(content))).unwrap_or_default();
    let recorded = rows.iter().any(|row| row["id"] == TEST_ID);
    match ended {
        Err(Stopped::NotStarted) => Err("The script could not be started.".into()),
        Err(Stopped::TooLong) => Err("The script did not end within 15 seconds. It would hold up Claude Code as well.".into()),
        Ok((status, _)) if !status.success() => {
            Err(format!("The script ended with the error code {}. A recorder must always end with 0, or Claude Code reports a problem.", status.code().unwrap_or(-1)))
        }
        Ok(_) if recorded => Ok(()),
        Ok(_) if written.is_none() => Err("The script ran but wrote nothing. It did not recognise the address of the artifact.".into()),
        Ok(_) => Err("The script wrote an index that does not hold the test artifact.".into()),
    }
}

/// Artifacts the recorder saw and could not read since its last success.
fn dropped() -> usize {
    let log = String::from_utf8_lossy(&fs::read(log()).unwrap_or_default()).into_owned();
    log.lines().rev().take_while(|line| !line.contains(" recorded ")).filter(|line| line.contains("no artifact URL found")).count()
}

fn index_check(index: &Index) -> Value {
    let result = |state, detail| check("index", "Artifact Index", state, detail);
    let path = index::path();
    match index {
        Index::Missing => result("warn", format!("There is no index at {} yet.", path.display())),
        Index::Broken(why) => {
            let check = result("fail", format!("{} could not be read. {why}", path.display()));
            fix(check, "Move the file to another place and run the checks again. The missing artifacts can then be added from your transcripts.", "show-index")
        }
        Index::Ready(rows) => {
            let projects: HashSet<&str> = rows.iter().map(|row| text(row, "project")).filter(|name| !name.is_empty()).collect();
            result("ok", format!("{} in {}.", kit::count(rows.len(), "artifact"), kit::count(projects.len(), "project")))
        }
    }
}

fn coverage(scan: &transcripts::Scan, missing: usize) -> Value {
    let result = |state, detail| check("coverage", "Index Coverage", state, detail);
    let hole = if scan.unread > 0 { format!(" {} could not be read, so more may be missing.", kit::count(scan.unread, "transcript")) } else { String::new() };
    let searched = kit::count(scan.files, "transcript");
    if scan.files == 0 {
        let check = result("unknown", format!("There are no transcripts in {} to compare with.{hole}", transcripts::folder().display()));
        return fix(check, "Claude Code writes them while you work. There is nothing to do if you have not used it on this computer.", "");
    }
    if missing > 0 {
        let check = result("warn", format!("{} missing from the index. {searched} searched.{hole}", kit::count(missing, "artifact")));
        return fix(check, "Use Backfill Missing Artifacts to add them.", "");
    }
    result(if hole.is_empty() { "ok" } else { "warn" }, format!("Nothing is missing. {searched} searched.{hole}"))
}

pub async fn diagnose() -> Result<Value, String> {
    let (status, recorder) = kit::blocking(|| Ok(hooks::read())).await?;
    let shell = shell();
    let search = kit::blocking(|| {
        let scan = transcripts::scan(&transcripts::folder());
        let index = index::read();
        Ok((scan, index))
    });
    let (runnable, script) = script(&recorder);
    let test = async {
        match &shell {
            Some(shell) if runnable => {
                let result = exercise(shell, &recorder).await;
                let one = |state, detail| check("self-test", "Records Current Artifact URLs", state, detail);
                match result {
                    Ok(()) => one("ok", "The recorder understood the address of a test artifact.".into()),
                    Err(mut why) => {
                        let lost = kit::blocking(|| Ok(dropped())).await.unwrap_or(0);
                        if lost > 0 {
                            why.push_str(&format!(" Its log names {} it could not record since the last success.", kit::count(lost, "artifact")));
                        }
                        fix(one("fail", why), "The recorder is probably out of date. Copy the update prompt and paste it into Claude Code.", "update")
                    }
                }
            }
            _ => check("self-test", "Records Current Artifact URLs", "unknown", "Not tested, because there is no script that can run.".into()),
        }
    };
    let (dependencies, test, search) = tokio::join!(dependencies(shell.as_deref()), test, search);
    let (scan, index) = search?;
    let known: HashSet<&str> = if let Index::Ready(rows) = &index { rows.iter().map(|row| text(row, "id")).collect() } else { HashSet::new() };
    let missing: Vec<&Value> = scan.artifacts.iter().filter(|row| !known.contains(text(row, "id"))).collect();
    let checks = json!([dependencies, script, registration(status), test, index_check(&index), coverage(&scan, missing.len())]);
    Ok(json!({
        "checks": checks, "missing": missing, "broken": matches!(index, Index::Broken(_)),
        "log": log().is_file(), "script": recorder.script.to_string_lossy(),
    }))
}

/// Everything as plain text.
pub fn report(diagnosis: &Value) -> String {
    let mut lines = vec!["Claude Artifacts: Doctor".to_owned(), format!("Index: {}", index::path().display()), format!("Hook log: {}", log().display()), String::new()];
    for check in kit::array(&diagnosis["checks"]) {
        lines.push(format!("{:<8}{}", text(check, "state").to_uppercase(), text(check, "title")));
        lines.push(format!("        {}", text(check, "detail")));
        if !text(check, "fix").is_empty() {
            lines.push(format!("        To do: {}", text(check, "fix")));
        }
    }
    let missing = kit::array(&diagnosis["missing"]);
    if !missing.is_empty() {
        lines.push(format!("\nNot indexed ({}):", missing.len()));
        for row in missing {
            let date = text(row, "updated");
            lines.push(format!("  {}  {}  {}", if date.is_empty() { "no date" } else { date }, text(row, "title"), text(row, "url")));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_honest_about_holes() {
        let state = |files, unread, missing| text(&coverage(&transcripts::Scan { artifacts: vec![], files, unread }, missing), "state").to_owned();
        assert_eq!([state(3, 0, 0), state(3, 1, 0), state(3, 0, 2), state(0, 0, 0), state(0, 4, 0)], ["ok", "warn", "warn", "unknown", "unknown"]);
    }

    #[test]
    fn a_report_names_everything() {
        let diagnosis = json!({"checks": [registration(Status::Missing), registration(Status::Registered)], "missing": [{"title": "Доска", "url": "https://claude.ai/artifact/x"}]});
        let report = report(&diagnosis);
        assert!(report.contains("FAIL    Hook Registration") && report.contains("To do: Copy the setup prompt") && report.contains("no date  Доска"), "{report}");
        assert_eq!(report.matches("To do").count(), 1);
    }
}
