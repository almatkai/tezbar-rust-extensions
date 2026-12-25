//! The Excel files changed last in the folders the user chose.
use crate::{kit, places};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MOST_FILES: usize = 5000;
const MOST_FOLDERS: usize = 50_000;
const LONGEST: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Sheet {
    path: String,
    changed: i64,
    size: u64,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Found {
    sheets: Vec<Sheet>,
    /// Folders that do not exist or cannot be opened.
    missing: Vec<String>,
    /// The search ended before it saw everything.
    cut: bool,
}

/// Excel keeps `~$name.xlsx` beside a file while it is open.
fn is_sheet(name: &str) -> bool {
    let lower = name.to_lowercase();
    !name.starts_with("~$") && [".xls", ".xlsx", ".xlsm"].iter().any(|end| lower.len() > end.len() && lower.ends_with(end))
}

fn folders(typed: &str) -> Vec<PathBuf> {
    typed.split(',').map(places::expand).filter(|p| !p.as_os_str().is_empty()).collect()
}

fn find(roots: Vec<PathBuf>) -> Found {
    let (started, mut found, mut seen) = (Instant::now(), Found::default(), HashSet::new());
    let mut waiting = vec![];
    for root in roots.into_iter().rev() {
        // Without this a folder and its subfolder would list the same files twice.
        match root.canonicalize().ok().filter(|_| root.is_absolute() && std::fs::read_dir(&root).is_ok()) {
            Some(real) => waiting.push((root, real)),
            None => found.missing.push(root.display().to_string()),
        }
    }
    found.missing.reverse();
    while let Some((folder, real)) = waiting.pop() {
        if !seen.insert(real.clone()) {
            continue;
        }
        if seen.len() > MOST_FOLDERS || found.sheets.len() >= MOST_FILES || started.elapsed() > LONGEST {
            found.cut = true;
            break;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            if kind.is_dir() {
                // Links to folders are not followed, so the search cannot go round in a circle.
                waiting.push((entry.path(), real.join(&name)));
            } else if is_sheet(&name.to_string_lossy()) {
                let Some(data) = std::fs::metadata(entry.path()).ok().filter(std::fs::Metadata::is_file) else { continue };
                let changed = data.modified().map_or(0, |time| DateTime::<Local>::from(time).timestamp());
                found.sheets.push(Sheet { path: entry.path().display().to_string(), changed, size: data.len() });
            }
        }
    }
    found.sheets.sort_by(|a, b| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    found
}

fn size(bytes: u64) -> String {
    let (mut whole, mut rest, mut unit) = (bytes, 0, "bytes");
    for next in ["KB", "MB", "GB"] {
        if whole < 1024 {
            break;
        }
        (rest, whole, unit) = (whole % 1024 * 10 / 1024, whole / 1024, next);
    }
    if unit == "bytes" { format!("{whole} {unit}") } else { format!("{whole}.{rest} {unit}") }
}

fn date(seconds: i64) -> String {
    let time = DateTime::from_timestamp(seconds, 0).filter(|_| seconds > 0);
    time.map_or(String::new(), |t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
}

fn draw(state: &mut Value, query: &str) -> Value {
    let found: Found = serde_json::from_value(state["found"].clone()).unwrap_or_default();
    let mut view = View::default();
    let common = [view.action("Refresh", "reload", Value::Null), view.action("Choose Folders", "settings", Value::Null)];
    let shown: Vec<&Sheet> = found.sheets.iter().filter(|sheet| kit::matches(query, &sheet.path)).collect();
    let mut rows = vec![];
    for (index, sheet) in shown.iter().take(kit::PAGE).enumerate() {
        let path = Path::new(&sheet.path);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = path.parent().unwrap_or(path).display().to_string();
        let mut actions = vec![
            view.action("Open", "file", sheet.path.as_str()),
            view.action("Show in Folder", "reveal", sheet.path.as_str()),
            view.action("Copy Path", "copy", sheet.path.as_str()),
        ];
        actions.extend(common.iter().cloned());
        rows.push(kit::row(&format!("f{index}"), &name, &folder, "Document", &[&size(sheet.size), &date(sheet.changed)], actions));
    }
    let missing = found.missing.join(", ");
    let mut head = if shown.len() > kit::PAGE {
        format!("Newest {} of {}", kit::PAGE, shown.len())
    } else {
        kit::plural(shown.len(), "file", "files")
    };
    if found.cut {
        head.push_str(" · Not every folder was searched; choose smaller ones");
    }
    if !missing.is_empty() {
        head.push_str(&format!(" · Cannot open {missing}"));
    }
    let root = if state["configured"] == false {
        kit::nothing("No folders chosen", "List the folders to search in the extension settings, separated by commas.", &[common[1].clone(), common[0].clone()])
    } else if !rows.is_empty() {
        ui::section(&head, rows)
    } else if !found.sheets.is_empty() {
        kit::nothing("Nothing found", "No file name or folder has these words.", &common)
    } else if !missing.is_empty() {
        kit::nothing("The folder cannot be opened", &format!("{missing} does not exist, is not a full path, or is closed to Tezbar."), &common)
    } else {
        kit::nothing("No Excel files", "The chosen folders have no .xlsx, .xlsm or .xls files.", &common)
    };
    let reply = view.finish(state, "Recent Excel Files", kit::list("Search by name or folder", vec![root]));
    if let Some(state) = state.as_object_mut() {
        state.insert("query".into(), json!(query));
    }
    reply
}

async fn load(payload: &Value, state: &mut Value) -> Result<(), String> {
    let argument = ui::text(&payload["argumentValues"], "folderPath").trim().to_owned();
    // A folder typed with the command replaces the ones in the settings.
    let roots = if argument.is_empty() { folders(ui::text(&payload["preferences"], "directories")) } else { vec![places::expand(&argument)] };
    let configured = !roots.is_empty();
    let found = kit::blocking(move || find(roots)).await?;
    if let Some(state) = state.as_object_mut() {
        state.insert("configured".into(), json!(configured));
        state.insert("found".into(), json!(found));
    }
    Ok(())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    match op {
        "extension:run-command" => {
            *state = json!({});
            load(payload, state).await?;
            Ok(draw(state, ""))
        }
        "extension:search-text-changed" => Ok(draw(state, &ui::bounded(ui::text(payload, "searchText"), 300))),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            let path = data.as_str().unwrap_or_default();
            if matches!(verb.as_str(), "file" | "reveal") && !Path::new(path).is_file() {
                return Err("This file was moved or deleted. Refresh the list.".into());
            }
            match verb.as_str() {
                "file" => kit::open_file(ctx, path).await,
                "reveal" => kit::reveal(ctx, path).await,
                "copy" => ui::copy_text(ctx, path, "Path copied").await,
                "settings" => kit::open_settings(ctx).await,
                "reload" => {
                    load(payload, state).await?;
                    Ok(draw(state, &query))
                }
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_excel_files_count() {
        for good in ["a.xlsx", "Отчёт 🚀.XLS", "b.xlsm"] {
            assert!(is_sheet(good), "{good}");
        }
        for wrong in ["", ".xlsx", "~$a.xlsx", "a.xlsx.tmp", "a.csv", "xlsx"] {
            assert!(!is_sheet(wrong), "{wrong}");
        }
    }

    #[test]
    fn nested_folders_give_each_file_once() {
        let temp = tempfile::tempdir().unwrap();
        let deep = temp.path().join("папка").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("a.xlsx"), "1").unwrap();
        std::fs::write(temp.path().join("b.xls"), "22").unwrap();
        let gone = temp.path().join("gone");
        let found = find(vec![temp.path().into(), deep, gone.clone(), PathBuf::from("relative")]);
        assert_eq!((found.sheets.len(), found.cut), (2, false));
        assert_eq!(found.missing, [gone.display().to_string(), "relative".into()]);
    }

    #[test]
    fn typed_folders_are_split() {
        assert_eq!(folders(" ~/a , ,~/b c").len(), 2);
        assert!(folders("").is_empty());
    }

    #[test]
    fn sizes_and_dates_are_short() {
        assert_eq!([0, 1023, 1536, 5 << 20].map(size), ["0 bytes", "1023 bytes", "1.5 KB", "5.0 MB"]);
        assert_eq!((date(0), date(i64::MAX), date(86_400 * 365).len()), (String::new(), String::new(), 16));
        assert!(size(u64::MAX).ends_with("GB"));
    }
}
