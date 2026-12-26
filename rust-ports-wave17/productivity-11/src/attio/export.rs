//! Tables of the loaded rows as files in Downloads.
use crate::kit::{self, After, Fault, View};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

/// The user's Downloads folder. The test build only takes a folder named by the test.
fn downloads() -> Result<PathBuf, String> {
    let folder = if cfg!(feature = "fixture-network") { std::env::var_os("TEZBAR_PORT_DOWNLOADS").map(PathBuf::from) } else { dirs::download_dir() };
    folder.filter(|folder| folder.is_dir()).ok_or_else(|| "Your Downloads folder was not found".into())
}

/// Writes a new file into Downloads, readable only by the user. A file that exists already is never touched;
/// the new one gets a number then.
pub async fn write(name: &str, ending: &str, content: &str) -> Result<String, String> {
    let folder = downloads()?;
    for attempt in 1..100 {
        let number = if attempt == 1 { String::new() } else { format!("-{attempt}") };
        let path = folder.join(format!("{name}{number}.{ending}"));
        match create(&path).await {
            Ok(mut file) => {
                let written = async {
                    file.write_all(content.as_bytes()).await?;
                    file.flush().await
                };
                if let Err(error) = written.await {
                    // Only the half-written file that was made a moment ago.
                    let removed = tokio::fs::remove_file(&path).await.is_ok();
                    return Err(format!("The file could not be written: {error}{}", if removed { "" } else { ". An incomplete file is left in Downloads" }));
                }
                return Ok(path.to_string_lossy().into_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("The file could not be created: {error}")),
        }
    }
    Err("There are too many files with this name in Downloads".into())
}

async fn create(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await
}

/// A part of a file name: small letters, digits and underscores.
pub fn file_part(raw: &str) -> String {
    let mapped: String = raw.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let part = mapped.split('_').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_");
    if part.is_empty() { "attio".into() } else { part.chars().take(80).collect() }
}

fn csv(cell: &str) -> String {
    if cell.contains(['"', ',', '\n', '\r']) { format!("\"{}\"", cell.replace('"', "\"\"")) } else { cell.to_owned() }
}

fn table(kind: &str, columns: &[String], rows: &[Vec<String>]) -> String {
    let lines = std::iter::once(columns).chain(rows.iter().map(Vec::as_slice));
    let join = |line: &[String], change: &dyn Fn(&str) -> String, between: &str| line.iter().map(|cell| change(cell)).collect::<Vec<_>>().join(between);
    let flat = |cell: &str| cell.replace(['\n', '\r', '\t'], " ");
    match kind {
        "csv" => lines.map(|line| join(line, &csv, ",")).collect::<Vec<_>>().join("\n"),
        "md" => {
            let mut lines: Vec<String> = lines.map(|line| format!("| {} |", join(line, &|cell| flat(cell).replace('|', "\\|"), " | "))).collect();
            lines.insert(1, format!("| {} |", vec!["---"; columns.len()].join(" | ")));
            lines.join("\n")
        }
        _ => lines.map(|line| join(line, &flat, "\t")).collect::<Vec<_>>().join("\n"),
    }
}

/// The actions of a list that can be exported.
pub fn actions(screen: &Value, view: &mut View) -> Vec<String> {
    let kinds = [("Export as CSV", "csv"), ("Export as Markdown", "md"), ("Export as Plain Text", "txt")];
    let mut ids: Vec<String> = kinds.into_iter().map(|(title, kind)| view.action(title, "export", json!(kind))).collect();
    if screen["saved"].is_string() {
        ids.push(view.action("Show Exported File in Folder", "reveal", screen["saved"].clone()));
    }
    ids
}

pub async fn save(screen: &mut Value, name: &str, kind: &str, columns: Vec<String>, rows: Vec<Vec<String>>) -> Result<After, Fault> {
    let name = format!("{}-{}", file_part(name), chrono::Local::now().format("%Y%m%d%H%M"));
    let path = write(&name, if matches!(kind, "csv" | "md") { kind } else { "txt" }, &table(kind, &columns, &rows)).await?;
    screen["saved"] = json!(path);
    Ok(After::Said(format!("Exported {}", kit::count(rows.len(), "Row")), path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_keep_their_columns() {
        let columns = ["Name".to_owned(), "Note".to_owned()];
        let rows = [vec!["Анна, \"A\"".to_owned(), "a|b\nc".to_owned()]];
        assert_eq!(table("csv", &columns, &rows), "Name,Note\n\"Анна, \"\"A\"\"\",\"a|b\nc\"");
        assert_eq!(table("md", &columns, &rows), "| Name | Note |\n| --- | --- |\n| Анна, \"A\" | a\\|b c |");
        assert_eq!(table("txt", &columns, &rows), "Name\tNote\nАнна, \"A\"\ta|b c");
    }

    #[test]
    fn file_names_are_plain() {
        assert_eq!(file_part("../Hooks.Example.com"), "hooks_example_com");
        assert_eq!(file_part("пример"), "attio");
    }
}
