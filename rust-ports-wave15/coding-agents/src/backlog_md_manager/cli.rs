//! The `backlog` program: finding it, running it, and reading its plain-text output.
use crate::kit;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{io::AsyncReadExt, process::Command};

const LIMIT: u64 = 8 * 1024 * 1024;

/// A program and the arguments that come before all others.
#[derive(Debug, PartialEq)]
pub struct Program {
    file: PathBuf,
    first: Option<PathBuf>,
}

/// The program from the settings, or `backlog` on `PATH`. The default setting is a macOS path.
pub fn find(setting: &str) -> Option<Program> {
    let setting = setting.trim();
    let own = super::expand(setting);
    let file = match own.is_absolute() && own.is_file() {
        true => own,
        // A name without a folder may be another program on PATH; a wrong path may not.
        false if !setting.is_empty() && !setting.contains(['/', '\\']) => kit::on_path(setting)?,
        false if setting.is_empty() || setting == "/opt/homebrew/bin/backlog" => kit::on_path("backlog")?,
        false => return None,
    };
    let script = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    match file.parent().filter(|_| script) {
        Some(folder) => behind_launcher(folder),
        None => Some(Program { file, first: None }),
    }
}

/// npm starts the program through a batch file, which cannot take texts of several lines.
/// What it would start is used directly.
fn behind_launcher(folder: &Path) -> Option<Program> {
    let modules = folder.join("node_modules");
    let package = modules.join("backlog.md");
    let native = Path::new(if cfg!(target_arch = "aarch64") { "backlog.md-windows-arm64" } else { "backlog.md-windows-x64" }).join("backlog.exe");
    let own = [modules.join(&native), package.join("node_modules").join(&native)].into_iter().find(|f| f.is_file());
    if let Some(file) = own {
        return Some(Program { file, first: None });
    }
    let script = package.join("cli.js");
    script.is_file().then(|| Some(Program { file: kit::on_path("node")?, first: Some(script) }))?
}

pub async fn run(setting: &str, project: &str, arguments: &[&str]) -> Result<String, String> {
    let program = find(setting).ok_or("The backlog program was not found. Check its path in the settings.")?;
    if !Path::new(project).is_dir() {
        return Err(format!("The project folder {project} was not found. Check the settings."));
    }
    if arguments.iter().any(|a| a.contains('\0')) {
        return Err("The text contains a character that cannot be passed on".into());
    }
    let mut command = Command::new(&program.file);
    command
        .args(&program.first)
        .args(arguments)
        .current_dir(project)
        .env("FORCE_COLOR", "0")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    // The program from npm is a script that looks for `node` on its PATH.
    #[cfg(unix)]
    if let Ok(path) = std::env::join_paths(program.file.parent().map(Path::to_owned).into_iter().chain(kit::search_path())) {
        command.env("PATH", path);
    }
    let mut child = command.spawn().map_err(|e| match e.raw_os_error() {
        // Windows allows about 32,000 characters in one start.
        Some(206) => "This text is too long for the backlog program".to_owned(),
        _ => "The backlog program could not be started. Check its path in the settings.".to_owned(),
    })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("The backlog program could not be started".into());
    };
    let (mut out, mut err) = (vec![], vec![]);
    let work = async {
        let (mut stdout, mut stderr) = (stdout.take(LIMIT), stderr.take(LIMIT));
        let (_, _, status) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err), child.wait());
        status
    };
    let status = tokio::time::timeout(Duration::from_secs(15), work)
        .await
        .map_err(|_| "The backlog program did not finish within 15 seconds")?
        .map_err(|_| "The backlog program stopped unexpectedly")?;
    let out = String::from_utf8_lossy(&out).replace('\r', "");
    if status.success() {
        return Ok(out);
    }
    let said = String::from_utf8_lossy(&err);
    let line = said.lines().chain(out.lines()).map(str::trim).find(|l| !l.is_empty()).unwrap_or("The backlog program reported an error");
    Err(ui::clean_line(line, 400))
}

#[derive(Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: String,
}

/// `task-12`, `TASK-12.3` and similar. An id is passed on as an argument, so it never starts
/// like an option.
pub fn is_id(text: &str) -> bool {
    text.len() <= 100
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `[HIGH] rest` as `("high", "rest")`.
fn bracket(line: &str) -> (String, &str) {
    let split = line.strip_prefix('[').and_then(|l| l.split_once(']'));
    split.map_or((String::new(), line), |(word, rest)| (word.trim().to_lowercase(), rest.trim_start()))
}

pub fn task_list(output: &str) -> Vec<Found> {
    let (mut found, mut status) = (vec![], String::new());
    for line in output.lines().map(str::trim) {
        let (priority, rest) = bracket(line);
        let task = rest.split_once(" - ").filter(|(id, title)| is_id(id) && !title.trim().is_empty());
        match task {
            Some((id, title)) if !status.is_empty() => {
                found.push(Found { id: id.into(), title: ui::clean_line(title, 500), status: status.clone(), priority });
            }
            _ => {
                if let Some(name) = line.strip_suffix(':').filter(|n| !n.is_empty() && !line.starts_with('[')) {
                    status = ui::clean_line(name, 100);
                }
            }
        }
    }
    found
}

/// Lines such as `TASK-23 - Title (Status) [HIGH] [score 0.774]`; the brackets may be missing.
pub fn search_results(output: &str) -> Vec<Found> {
    let mut found = vec![];
    let mut tasks = true;
    for line in output.lines().map(str::trim) {
        if let Some(name) = line.strip_suffix(':').filter(|n| !n.contains(" - ")) {
            tasks = name == "Tasks";
            continue;
        }
        let Some((id, mut rest)) = line.split_once(" - ").filter(|(id, _)| tasks && is_id(id)) else { continue };
        let mut priority = String::new();
        while let Some((before, word)) = rest.strip_suffix(']').and_then(|r| r.rsplit_once('[')) {
            let word = word.trim().to_lowercase();
            if !word.starts_with("score") {
                if !matches!(word.as_str(), "high" | "medium" | "low") {
                    break;
                }
                priority = word;
            }
            rest = before.trim_end();
        }
        let (title, status) = rest.strip_suffix(')').and_then(|r| r.rsplit_once(" (")).unwrap_or((rest, ""));
        if !title.trim().is_empty() {
            found.push(Found { id: id.into(), title: ui::clean_line(title, 500), status: ui::clean_line(status, 100), priority });
        }
    }
    found
}

/// The longer parts of a task: key, title.
pub const SECTIONS: [(&str, &str); 8] = [
    ("description", "Description"),
    ("criteria", "Acceptance Criteria"),
    ("done", "Definition of Done"),
    ("plan", "Implementation Plan"),
    ("notes", "Implementation Notes"),
    ("summary", "Final Summary"),
    ("references", "References"),
    ("documentation", "Documentation"),
];

fn is_rule(line: &str) -> bool {
    line.len() >= 3 && (line.bytes().all(|b| b == b'-') || line.bytes().all(|b| b == b'='))
}

/// A task as `task view --plain` prints it, as JSON with the keys the screens use.
pub fn task(output: &str) -> Option<Value> {
    let mut task = json!({});
    let mut section: Option<&str> = None;
    let mut opened = false;
    let mut texts: Vec<(&str, String)> = vec![];
    for line in output.lines() {
        let bare = line.trim();
        if task["id"].is_null() {
            if let Some(file) = bare.strip_prefix("File:") {
                task["file"] = json!(file.trim());
            } else if let Some((id, title)) = bare.strip_prefix("Task ").and_then(|l| l.split_once(" - ")).filter(|(id, _)| is_id(id)) {
                task["id"] = json!(id);
                task["title"] = json!(title.trim());
            }
            continue;
        }
        let heading = bare.strip_suffix(':').and_then(|name| SECTIONS.iter().find(|(_, title)| *title == name));
        if let Some((key, _)) = heading {
            (section, opened) = (Some(*key), true);
            texts.push((*key, String::new()));
            continue;
        }
        if bare == "Dependencies:" {
            (section, opened) = (Some("dependencies"), true);
            texts.push(("dependencies", String::new()));
            continue;
        }
        if is_rule(bare) && (section.is_none() || opened) {
            continue;
        }
        if section.is_none() {
            if let Some((name, value)) = bare.split_once(':') {
                let key = name.to_lowercase();
                if matches!(key.as_str(), "status" | "priority" | "created" | "labels" | "milestone" | "assignee" | "dependencies") {
                    // The status has a symbol in front.
                    let value = value.trim().trim_start_matches(|c: char| !c.is_alphanumeric() && c != '@').trim();
                    task[key.as_str()] = json!(value);
                }
            }
            continue;
        }
        opened = false;
        if let Some((_, text)) = texts.last_mut() {
            text.push_str(line.trim_end());
            text.push('\n');
        }
    }
    task["id"].as_str()?;
    for (key, text) in texts {
        let text = text.trim();
        // The program writes a sentence such as "No description provided" into empty parts.
        let empty = !text.contains('\n') && text.starts_with("No ") && ["provided", "defined", "added", "set"].iter().any(|end| text.trim_end_matches('.').ends_with(end));
        if !empty && !text.is_empty() {
            let text = if key == "dependencies" { text.lines().map(|l| l.trim_start_matches(['-', ' '])).collect::<Vec<_>>().join(", ") } else { text.to_owned() };
            task[key] = json!(text);
        }
    }
    Some(task)
}

/// The id of a new task, from the task itself or a sentence such as "Created task TASK-7".
pub fn created(output: &str) -> Option<String> {
    if let Some(id) = task(output).and_then(|t| t["id"].as_str().map(str::to_owned)) {
        return Some(id);
    }
    let words = output.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()));
    words
        .filter(|w| w.rsplit_once('-').is_some_and(|(name, end)| !name.is_empty() && !end.is_empty() && end.bytes().all(|b| b.is_ascii_digit() || b == b'.')))
        .find(|w| is_id(w) && w.starts_with(|c: char| c.is_ascii_alphabetic()))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_grouped_by_status() {
        let output = "To Do:\n  [HIGH] TASK-1 - Fix: the - dash\n  task-2.1 - Без приоритета 👋\n\nIn Progress:\n  [LOW] TASK-3 - Ends with colon:\nnoise\n";
        let found = task_list(output);
        let short: Vec<_> = found.iter().map(|t| (t.id.as_str(), t.title.as_str(), t.status.as_str(), t.priority.as_str())).collect();
        assert_eq!(short, [("TASK-1", "Fix: the - dash", "To Do", "high"), ("task-2.1", "Без приоритета 👋", "To Do", ""), ("TASK-3", "Ends with colon:", "In Progress", "low")]);
        assert!(task_list("No tasks found.").is_empty() && task_list("").is_empty());
    }

    #[test]
    fn search_lines_are_read_from_the_end() {
        let output = "Tasks:\n  TASK-23 - Do (this) thing (In Progress) [HIGH] [score 0.774]\n  TASK-4 - Use a[0] (To Do)\n  TASK-5 - Bare\nDocuments:\n  doc-1 - Guide (x)\n";
        let found = search_results(output);
        let short: Vec<_> = found.iter().map(|t| (t.id.as_str(), t.title.as_str(), t.status.as_str(), t.priority.as_str())).collect();
        assert_eq!(short, [("TASK-23", "Do (this) thing", "In Progress", "high"), ("TASK-4", "Use a[0]", "To Do", ""), ("TASK-5", "Bare", "", "")]);
        assert!(search_results("No results found.").is_empty());
    }

    #[test]
    fn a_task_is_read_with_all_parts() {
        let output = "File: /p/backlog/tasks/task-7 - X.md\n\nTask TASK-7 - Имя - с дефисом\n=====\n\nStatus: ○ To Do\nPriority: High\nAssignee: @me\nLabels: a, b\nDependencies: TASK-1, TASK-2\n\nDescription:\n-----\nFirst line\n\n---\nStatus: not a field\n\nAcceptance Criteria:\n-----\n- [ ] #1 One\n- [x] #2 Two\n\nDefinition of Done:\n-----\nNo Definition of Done items defined\n\nImplementation Notes:\n-----\nn\n";
        let task = task(output).unwrap();
        assert_eq!((ui::text(&task, "id"), ui::text(&task, "title"), ui::text(&task, "status")), ("TASK-7", "Имя - с дефисом", "To Do"));
        assert_eq!((ui::text(&task, "assignee"), ui::text(&task, "dependencies")), ("@me", "TASK-1, TASK-2"));
        assert_eq!(ui::text(&task, "description"), "First line\n\n---\nStatus: not a field");
        assert_eq!(ui::text(&task, "criteria"), "- [ ] #1 One\n- [x] #2 Two");
        assert!(task["done"].is_null() && ui::text(&task, "notes") == "n" && ui::text(&task, "file").ends_with("X.md"));
        assert!(super::task("Task not found").is_none());
    }

    #[test]
    fn new_ids_are_found() {
        assert_eq!(created("Created task TASK-7\nFile: x").as_deref(), Some("TASK-7"));
        assert_eq!(created("File: /p/x-1.md\n\nTask task-8.2 - A\n").as_deref(), Some("task-8.2"));
        assert_eq!(created("Done."), None);
    }

    #[test]
    fn ids_never_look_like_options() {
        assert!(is_id("TASK-1") && is_id("back-1.2") && !is_id("--plain") && !is_id("") && !is_id("a b") && !is_id("../x"));
    }

    #[test]
    fn a_wrong_path_is_not_replaced_by_another_program() {
        assert_eq!(find("/no/such/folder/backlog"), None);
        assert_eq!(find("no-such-program-anywhere"), None);
    }

    #[test]
    fn the_launcher_of_npm_is_looked_through() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(behind_launcher(folder.path()), None);
        let name = if cfg!(target_arch = "aarch64") { "backlog.md-windows-arm64" } else { "backlog.md-windows-x64" };
        let native = folder.path().join("node_modules").join("backlog.md").join("node_modules").join(name);
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(native.join("backlog.exe"), "").unwrap();
        assert_eq!(behind_launcher(folder.path()), Some(Program { file: native.join("backlog.exe"), first: None }));
    }
}
