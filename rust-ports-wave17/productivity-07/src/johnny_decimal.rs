//! Johnny.Decimal: folders for areas, categories and IDs, three levels below one root folder.
use crate::kit::{self, array, heading, text, After, App, Fault, Page, Row, Setup, View, ROWS};
use serde_json::{json, Value};
use std::{cmp::Ordering, path::{Path, PathBuf}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// A root folder that was chosen by mistake may hold a whole disk.
const FOLDERS: usize = 20_000;

/// Digits by their value, so `9` comes before `10`; letters without regard to case.
fn natural(a: &str, b: &str) -> Ordering {
    fn next(rest: &mut &str) -> Option<(bool, String)> {
        let digit = rest.chars().next()?.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digit).unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        *rest = after;
        Some((digit, if digit { part.trim_start_matches('0').to_owned() } else { part.to_lowercase() }))
    }
    let (mut left, mut right) = (a, b);
    loop {
        let order = match (next(&mut left), next(&mut right)) {
            (None, None) => return a.cmp(b),
            (None, _) => Ordering::Less,
            (_, None) => Ordering::Greater,
            (Some((true, x)), Some((true, y))) => x.len().cmp(&y.len()).then_with(|| x.cmp(&y)),
            (Some((_, x)), Some((_, y))) => x.cmp(&y),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

fn unreadable(folder: &Path) -> Fault {
    Fault::setup("Folder Not Found", format!("{} cannot be read. Choose your Johnny.Decimal folder in the settings.", folder.display()), None)
}

/// The folders exactly `level` below `root`. `true` when some were left out.
fn folders(root: &Path, level: usize) -> Result<(Vec<PathBuf>, bool), Fault> {
    let inside = |folder: &Path| -> std::io::Result<Vec<PathBuf>> {
        let entries = std::fs::read_dir(folder)?.filter_map(Result::ok);
        Ok(entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect())
    };
    let mut found = inside(root).map_err(|_| unreadable(root))?;
    let mut cut = false;
    for _ in 1..level {
        let mut below = vec![];
        for folder in &found {
            // One folder without access does not hide the others.
            below.extend(inside(folder).unwrap_or_default());
            if below.len() > FOLDERS {
                cut = true;
                break;
            }
        }
        found = below;
    }
    cut |= found.len() > FOLDERS;
    found.truncate(FOLDERS);
    found.sort_by(|a, b| natural(&shown(a), &shown(b)).then_with(|| a.cmp(b)));
    Ok((found, cut))
}

fn shown(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// The names of all folders down to the third level, each level two spaces further in.
fn tree(folder: &Path, level: usize, out: &mut String) -> Result<(), Fault> {
    let entries = std::fs::read_dir(folder).map_err(|_| unreadable(folder))?.filter_map(Result::ok);
    let mut inside: Vec<PathBuf> = entries.map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    inside.sort_by(|a, b| natural(&shown(a), &shown(b)));
    for path in inside {
        out.push_str(&"  ".repeat(level));
        out.push_str(&shown(&path));
        out.push('\n');
        if out.len() > 20_000_000 {
            return Err(Fault::titled("Too Many Folders", "This folder is too large for a Johnny.Decimal system."));
        }
        if level < 2 {
            tree(&path, level + 1, out)?;
        }
    }
    Ok(())
}

fn root_folder(setup: &Setup) -> Result<PathBuf, Fault> {
    setup.path("rootFolder").ok_or_else(|| Fault::setup("Choose Your Folder", "Choose the location of your Johnny.Decimal system in the settings.", None))
}

async fn rebuild(setup: &Setup) -> Result<PathBuf, Fault> {
    let root = root_folder(setup)?;
    let index = setup.path("indexFilePath").unwrap_or_else(|| root.join("index.md"));
    let work = move || {
        // The old index is replaced only when the whole tree could be read.
        let mut text = String::new();
        tree(&root, 0, &mut text)?;
        std::fs::write(&index, text).map_err(|_| Fault::setup("Index Not Saved", format!("{} cannot be written to.", index.display()), None))?;
        Ok(index)
    };
    kit::blocking(work).await?
}

struct Folders(Setup);

impl Folders {
    /// Title, placeholder and level.
    fn kind(&self) -> (&'static str, &'static str, usize) {
        match self.0.command.as_str() {
            "search-areas" => ("Areas", "Search Johnny.Decimal Areas...", 1),
            "search-categories" => ("Categories", "Search Johnny.Decimal Categories...", 2),
            _ => ("IDs", "Search Johnny.Decimal IDs...", 3),
        }
    }
}

impl App for Folders {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": text(payload, "searchText")})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["searching"] == true && screen["folders"].is_array() {
            return Ok(());
        }
        let (root, level) = (root_folder(&self.0)?, self.kind().2);
        let (found, cut) = kit::blocking(move || folders(&root, level)).await??;
        screen["folders"] = found.iter().map(|path| json!([shown(path), path.to_string_lossy()])).collect();
        screen["cut"] = json!(cut);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (title, hint, _) = self.kind();
        let query = text(screen, "query").to_lowercase();
        let fits: Vec<&Value> = array(&screen["folders"]).iter().filter(|f| f[0].as_str().is_some_and(|name| name.to_lowercase().contains(&query))).collect();
        let again = kit::refresh(view);
        let rows: Vec<Value> = fits.iter().take(ROWS).map(|folder| {
            let (name, path) = (folder[0].as_str().unwrap_or_default(), folder[1].as_str().unwrap_or_default());
            let label = if cfg!(windows) { "Open in Explorer" } else { "Open in Finder" };
            Row { id: path, title: name, icon: kit::icon("folder", "blue"), actions: vec![view.action(label, "folder", path), again.clone()], ..Row::default() }.build()
        }).collect();
        let mut children = vec![];
        if rows.is_empty() {
            let message = if query.is_empty() { "The Johnny.Decimal folder has no folders at this level." } else { "No folder at this level has this in its name." };
            children.push(ui::empty("List.EmptyView", "No Folders", message, &[again]));
        } else {
            let more = if screen["cut"] == true { " – some folders were left out, there are too many" } else { "" };
            children.push(ui::section(&(heading(title, rows.len(), fits.len()) + more), rows));
        }
        Page::new(title, kit::list(children, kit::searchable(screen, json!({"searchBarPlaceholder": hint}))))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let path = data.as_str().unwrap_or_default();
        if !Path::new(path).is_dir() {
            return Err(Fault::titled("Folder Not Found", "It was moved or deleted. Refresh the list."));
        }
        ui::checked(sdk::open(ctx, path).await?, "Tezbar could not open the folder")?;
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let setup = Setup::new(command, op, payload, state);
    if command != "rebuild-index" {
        return kit::serve(&Folders(setup), ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let index = rebuild(&setup).await?;
    Ok(sdk::no_view(&format!("Index saved to {}", index.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_sort_by_value() {
        let mut names = ["10-19 Life", "9 Old", "20-29 работа", "10-19 life B", "010 x", "a", "11.02", "11.10", "11.2"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["9 Old", "010 x", "10-19 Life", "10-19 life B", "11.02", "11.2", "11.10", "20-29 работа", "a"]);
        assert_eq!(natural("", "a"), Ordering::Less);
        assert_eq!(natural("я 2", "Я 10"), Ordering::Less);
        assert_eq!(natural(&"9".repeat(80), &"8".repeat(80)), Ordering::Greater);
    }

    #[test]
    fn three_levels_are_found_and_written() {
        let root = tempfile::tempdir().unwrap();
        for folder in ["10-19 Дом/11 Bills/11.01 Power/deeper", "10-19 Дом/11 Bills/11.10 Gas", "10-19 Дом/2 First", "20-29 Work"] {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        std::fs::write(root.path().join("note.txt"), "").unwrap();
        let level = |n| folders(root.path(), n).unwrap().0.iter().map(|p| shown(p)).collect::<Vec<_>>();
        assert_eq!(level(1), ["10-19 Дом", "20-29 Work"]);
        assert_eq!(level(2), ["2 First", "11 Bills"]);
        assert_eq!(level(3), ["11.01 Power", "11.10 Gas"]);
        let mut out = String::new();
        tree(root.path(), 0, &mut out).unwrap();
        assert_eq!(out, "10-19 Дом\n  2 First\n  11 Bills\n    11.01 Power\n    11.10 Gas\n20-29 Work\n");
        assert!(folders(&root.path().join("none"), 1).unwrap_err().settings);
    }
}
