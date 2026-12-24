//! Commands a project defines for itself, and running one of them while watching its output.
use crate::{git, places, process};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Notify;

const LONGEST: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub name: String,
    pub program: &'static str,
    pub arguments: Vec<String>,
    pub source: &'static str,
}

impl Script {
    pub fn command(&self) -> String {
        std::iter::once(self.program).chain(self.arguments.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }
}

fn package_scripts(folder: &Path) -> Vec<Script> {
    let data: Value = git::small_file(&folder.join("package.json")).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let locks = [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lockb", "bun"), ("bun.lock", "bun")];
    let program = locks.iter().find(|(file, _)| folder.join(file).exists()).map_or("npm", |(_, program)| program);
    data["scripts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| Script { name: name.clone(), program, arguments: vec!["run".into(), name.clone()], source: "package.json" })
        .collect()
}

/// A name that can only be a target, never an option.
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['.', '-', '_']) && name.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c))
}

/// Lines such as `build: other` that start a rule; `name := value` sets a variable.
fn make_targets(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(_, rest)| !rest.trim_start_matches(':').starts_with('='))
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// Recipes such as `deploy target='x': build`. One that needs a parameter cannot be run from a list.
fn just_recipes(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.starts_with([' ', '\t', '#', '[']) && !line.contains(":="))
        .filter_map(|line| {
            let (head, _) = line.split_once(':')?;
            let mut words = head.split_whitespace();
            let name = words.next()?.trim_start_matches('@');
            words.all(|word| word.contains('=') || word.starts_with('*')).then(|| name.to_owned())
        })
        .collect()
}

/// The keys one level below `tasks:`.
fn task_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut indent = None;
    for line in text.lines().skip_while(|line| line.trim_end() != "tasks:").skip(1) {
        let content = line.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let depth = line.len() - content.len();
        if depth == 0 {
            break;
        }
        if depth == *indent.get_or_insert(depth) {
            names.extend(content.split_once(':').map(|(name, _)| name.trim_matches(['"', '\'']).to_owned()));
        }
    }
    names
}

pub fn list(project: &str) -> Vec<Script> {
    let folder = Path::new(project);
    let mut found = package_scripts(folder);
    type Reader = fn(&str) -> Vec<String>;
    let sources: [(&[&'static str], &'static str, Reader); 3] = [
        (&["Makefile", "makefile"], "make", make_targets),
        (&["justfile", "Justfile", ".justfile"], "just", just_recipes),
        (&["Taskfile.yml", "Taskfile.yaml"], "task", task_names),
    ];
    for (files, program, read) in sources {
        let Some((source, text)) = files.iter().find_map(|file| Some((*file, git::small_file(&folder.join(file))?))) else { continue };
        let mut seen = std::collections::HashSet::new();
        found.extend(
            read(&text)
                .into_iter()
                .filter(|name| plain(name) && seen.insert(name.clone()))
                .map(|name| Script { name: name.clone(), program, arguments: vec![name], source }),
        );
    }
    found
}

#[derive(Default)]
pub struct Run {
    tail: process::Tail,
    end: Mutex<Option<Result<i32, String>>>,
    stop: Notify,
}

impl Run {
    pub fn output(&self) -> String {
        self.tail.text()
    }

    /// `None` while the script is running.
    pub fn end(&self) -> Option<Result<i32, String>> {
        self.end.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }
}

static RUNS: Mutex<Option<HashMap<u64, Arc<Run>>>> = Mutex::new(None);

pub fn find(id: u64) -> Option<Arc<Run>> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&id).cloned()
}

/// Starts a script. It ends with the command's window at the latest.
pub fn start(ctx: &ExtensionContext, project: &str, script: &Script) -> Result<u64, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let program = places::program(script.program)
        .ok_or_else(|| format!("{} was not found. Install it, then restart Tezbar.", script.program))?;
    let run = Arc::new(Run::default());
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (state, folder, arguments) = (run.clone(), project.to_owned(), script.arguments.clone());
    ctx.spawn(async move {
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let work = process::follow(&program, &arguments, Path::new(&folder), LONGEST, state.tail.clone());
        let end = tokio::select! {
            end = work => end,
            _ = state.stop.notified() => Err("Stopped".into()),
        };
        *state.end.lock().unwrap_or_else(|e| e.into_inner()) = Some(end);
    })?;
    let mut runs = RUNS.lock().unwrap_or_else(|e| e.into_inner());
    let runs = runs.get_or_insert_with(HashMap::new);
    if runs.len() >= 20 {
        runs.retain(|_, run| run.end().is_none());
    }
    runs.insert(id, run);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_read_from_each_file() {
        let make = make_targets("CC := gcc\nbuild: deps\n\tgcc x:y\n.PHONY: build\nall::\nключ:\n");
        assert_eq!(make.into_iter().filter(|n| plain(n)).collect::<Vec<_>>(), ["build", "all", "ключ"]);
        let just = just_recipes("set shell := ['a']\nx := '1'\n# note: x\ntest *args: build\ndeploy env:\nrun port='1':\n  echo a:b\n@quiet:\n");
        assert_eq!(just, ["test", "run", "quiet"]);
        let tasks = task_names("version: '3'\ntasks:\n  # c\n  build:\n    cmds: [x]\n    deps: [y]\n\n  'lint': echo\nvars:\n  A: 1\n");
        assert_eq!(tasks, ["build", "lint"]);
    }

    #[test]
    fn package_scripts_use_the_projects_package_manager() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("package.json"), r#"{"scripts": {"dev": "vite", "test:unit": "x"}}"#).unwrap();
        let project = temp.path().to_str().unwrap();
        assert_eq!(list(project)[0].command(), "npm run dev");
        std::fs::write(temp.path().join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(list(project)[1].command(), "pnpm run test:unit");
        std::fs::write(temp.path().join("package.json"), "{").unwrap();
        assert!(list(project).is_empty());
    }
}
