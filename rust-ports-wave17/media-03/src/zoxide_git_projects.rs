//! The Git repositories among the folders zoxide remembers, most used first.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HELP: &str = "https://github.com/ajeetdsouza/zoxide#installation";
/// Rows in one view.
const MOST: usize = 100;

struct Projects {
    preferences: Value,
}

/// How well `word` fits `text` as a subsequence; `None` when it does not. Letters at the start of
/// a word and letters in a row count more.
fn fit(text: &[char], word: &[char]) -> Option<i64> {
    let (mut score, mut at, mut last) = (0i64, 0usize, None::<usize>);
    for wanted in word {
        let found = at + text.get(at..)?.iter().position(|c| c == wanted)?;
        let begins = found == 0 || !text[found - 1].is_alphanumeric();
        let gap = last.map_or(0, |last| found - last - 1);
        score += 16 + if begins { 8 } else { 0 };
        score += if last.is_some() && gap == 0 { 12 } else { -i64::try_from(gap.min(8)).unwrap_or(8) };
        last = Some(found);
        at = found + 1;
    }
    Some(score)
}

/// The best fit of `word` in `text`, whichever of its letters it starts at.
fn best(text: &[char], word: &[char]) -> Option<i64> {
    let first = word.first()?;
    text.iter().enumerate().filter(|(_, c)| *c == first).filter_map(|(at, _)| fit(&text[at..], word).map(|s| s + if at == 0 || !text[at - 1].is_alphanumeric() { 8 } else { 0 })).max()
}

/// The places in `paths` that fit every word of the query, best first. Among equals the order of
/// zoxide stays.
fn search(paths: &[Value], query: &str) -> Vec<usize> {
    let words: Vec<Vec<char>> = query.to_lowercase().split_whitespace().map(|word| word.chars().collect()).collect();
    let mut hits: Vec<(i64, usize)> = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let text: Vec<char> = path.as_str()?.to_lowercase().chars().collect();
            let scores: Option<Vec<i64>> = words.iter().map(|word| best(&text, word)).collect();
            Some((scores?.iter().sum(), index))
        })
        .collect();
    hits.sort_by_key(|(score, index)| (-score, *index));
    hits.into_iter().map(|(_, index)| index).collect()
}

/// An application chosen in the settings, as a path to it.
async fn application(ctx: &ExtensionContext, value: &Value) -> Result<Option<String>, Fault> {
    let raw = value.as_str().unwrap_or_default().trim();
    let path = if raw.is_empty() { text(value, "path").trim() } else { raw };
    let name = if raw.is_empty() { text(value, "name").trim() } else { raw };
    if path.starts_with("shell:AppsFolder\\") || (Path::new(path).is_absolute() && Path::new(path).exists()) {
        return Ok(Some(path.to_owned()));
    }
    if name.is_empty() && path.is_empty() {
        return Ok(None);
    }
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let wanted = last.trim_end_matches(".app").trim_end_matches(".exe").trim_end_matches(".lnk").to_lowercase();
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let found = kit::array(&apps).iter().find(|app| text(app, "name").to_lowercase() == wanted && !text(app, "path").is_empty());
    match found {
        Some(app) => Ok(Some(text(app, "path").to_owned())),
        None => Err(Fault::setup("Application Not Found", format!("{} was not found. Choose an installed application in the extension settings.", ui::clean_line(last, 100)))),
    }
}

/// The folders zoxide knows, in its order.
async fn known() -> Result<Vec<PathBuf>, Fault> {
    let Some(program) = files::program("zoxide") else {
        let how = if cfg!(windows) { "winget install ajeetdsouza.zoxide" } else { "brew install zoxide" };
        return Err(Fault::titled("zoxide Is Not Installed", format!("This command lists the folders that zoxide remembers. Install it with \"{how}\", set it up in your shell, and visit some projects.")).page("Installation Guide", HELP));
    };
    let work = files::command(&program).args(["query", "-l"]).output();
    let output = tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .map_err(|_| Fault::titled("zoxide Did Not Answer", "zoxide took too long to list its folders. Try again."))?
        .map_err(|_| Fault::titled("zoxide Did Not Start", "zoxide could not be started. Check that it runs in a terminal."))?;
    if !output.status.success() {
        let said = ui::clean_line(&String::from_utf8_lossy(&output.stderr), 300);
        if said.contains("no match found") {
            return Ok(vec![]);
        }
        return Err(Fault::titled("zoxide Reported a Problem", if said.is_empty() { "zoxide could not list its folders.".into() } else { said }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().map(str::trim).filter(|line| !line.is_empty()).map(PathBuf::from).collect())
}

impl App for Projects {
    fn home(&self) -> Value {
        json!({"search": kit::LOCAL})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let folders = known().await?;
        let projects = kit::blocking(move || Ok(folders.into_iter().filter(|folder| folder.join(".git").is_dir()).map(|folder| json!(folder.to_string_lossy())).collect())).await?;
        kit::shelve(screen, projects);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let projects = kit::shelved(screen);
        let again = kit::refresh(view);
        let hits = search(&projects, text(screen, "query"));
        let mut rows = vec![];
        for path in hits.iter().take(MOST).filter_map(|index| projects.get(*index)?.as_str()) {
            let name = files::name(Path::new(path));
            let mut actions = vec![view.action("Open Project", "launch", json!({"path": path, "with": "application"}))];
            if !self.preferences["alternativeApplication"].is_null() {
                actions.push(view.action("Open in Alternative Application", "launch", json!({"path": path, "with": "alternativeApplication"})));
                kit::key(view, &["cmd"], "o");
            }
            actions.push(kit::copy(view, "Copy Path", path, "Copied the path"));
            actions.push(kit::copy(view, "Copy Repository Name", &name, "Copied the name"));
            actions.push(again.clone());
            rows.push(kit::row(path, &name, path, "raycast-folder", &[], actions));
        }
        if rows.is_empty() {
            let (title, message) = if projects.is_empty() {
                ("No Projects Yet", "zoxide remembers no folder with a Git repository. Visit your projects in a terminal, then refresh.")
            } else {
                ("No Matching Project", "Try other letters of the folder name.")
            };
            rows.push(ui::empty("List.EmptyView", title, message, &[again]));
        }
        ("Git Projects".into(), ui::node("List", kit::searched(screen, "Search projects"), rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        if verb != "launch" {
            return Ok(After::Redraw);
        }
        let path = text(&data, "path");
        let Some(app) = application(ctx, &self.preferences[text(&data, "with")]).await? else {
            return Err(Fault::setup("No Application Chosen", "Choose the application for your projects in the extension settings."));
        };
        if !Path::new(path).is_dir() {
            return Err(Fault::titled("Folder Not Found", "This project is no longer there. Refresh the list."));
        }
        let mut target = path.to_owned();
        if cfg!(windows) && target.ends_with('\\') {
            // `"C:\"` would escape its own closing quote.
            target.push('.');
        }
        let reply = ctx.host("host.shell.openWithApp", json!({"path": target, "appPath": app})).await?;
        ui::checked(reply, "Tezbar could not open the project")?;
        Ok(After::Said(format!("Opened {}", files::name(Path::new(path))), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Projects { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_filters_and_the_best_fit_comes_first() {
        let paths = [json!("/home/me/dotfiles"), json!("/work/tezbar"), json!("/work/tz/bar-app"), json!("/work/Проект")];
        assert_eq!(search(&paths, ""), [0, 1, 2, 3]);
        assert_eq!(search(&paths, "tezbar"), [1]);
        assert_eq!(search(&paths, "tzb"), [2, 1]);
        assert_eq!(search(&paths, "work app"), [2]);
        assert_eq!(search(&paths, "ПРО"), [3]);
        assert!(search(&paths, "🎬").is_empty());
    }
}
