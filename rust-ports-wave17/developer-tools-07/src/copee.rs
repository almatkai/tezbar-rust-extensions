//! Text as a file on the clipboard.
use crate::{kit, places};
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// What this extension wrote where, so that it replaces only its own files without asking.
const STORE: &str = "written";

/// The file from the settings. A name is only a name: it cannot lead to another folder.
fn target(name: &str, folder: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let device = name.split('.').next().unwrap_or_default().trim().to_uppercase();
    let numbered = |stem: &str| device.strip_prefix(stem).is_some_and(|rest| rest.len() == 1 && rest.bytes().all(|b| b.is_ascii_digit()));
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    let odd = |c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    if name.is_empty() || name.len() > 200 || name.trim_matches('.').is_empty() || name.ends_with('.') || name.contains(odd) || reserved {
        return Err(format!("“{}” cannot be the name of a file. Change the file name in the extension settings.", ui::clean_line(name, 100)));
    }
    let folder = match folder.trim() {
        "" | "/" | "\\" => std::env::temp_dir(),
        typed => places::expand(typed),
    };
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(format!("There is no folder “{}”. Change it in the extension settings.", ui::clean_line(&folder.to_string_lossy(), 200)));
    }
    Ok(folder.join(name))
}

fn mark(content: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    format!("{}-{:x}", content.len(), hasher.finish())
}

/// Whether the file holds something that this extension did not write there.
async fn foreign(ctx: &ExtensionContext, path: &Path) -> Result<bool, String> {
    let known = kit::saved(ctx, STORE).await?;
    let path = path.to_path_buf();
    let check = move || match std::fs::read(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("The file could not be written: {error}")),
        Ok(content) => {
            let (path, mark) = (path.to_string_lossy(), mark(&content));
            Ok(!content.is_empty() && !known.iter().any(|row| row["path"] == *path && row["mark"] == mark.as_str()))
        }
    };
    tokio::task::spawn_blocking(check).await.map_err(|error| error.to_string())?
}

async fn write(ctx: &ExtensionContext, path: &Path, content: String) -> Result<(), String> {
    let row = json!({"path": path.to_string_lossy(), "mark": mark(content.as_bytes())});
    tokio::fs::write(path, content).await.map_err(|error| format!("The file could not be written: {error}"))?;
    kit::change(ctx, STORE, move |rows| {
        rows.retain(|old| old["path"] != row["path"]);
        rows.insert(0, row);
        rows.truncate(20);
        Ok(())
    })
    .await
}

async fn selection(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await?;
    Ok(reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (content, source) = match command {
        "copy-text-as-file" => (selection(ctx).await?, "Select some text first."),
        _ => (kit::clipboard(ctx).await?, "Copy some text first."),
    };
    if content.trim().is_empty() {
        return Err(format!("No text found. {source}"));
    }
    let path = target(&kit::pref(payload, "fileName"), &kit::pref(payload, "fileDirectory"))?;
    if foreign(ctx, &path).await? {
        let message = format!("{} holds something else already. Its content will be lost.", path.display());
        if !kit::confirm(ctx, "Replace This File?", &message, "Replace").await? {
            return Ok(sdk::no_view("Nothing Was Changed"));
        }
    }
    write(ctx, &path, content).await?;
    ui::checked(ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?, "The file was saved, but Tezbar could not put it on the clipboard")?;
    if command == "paste-file-from-clipboard" {
        ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, "The file is on the clipboard, but Tezbar could not paste it")?;
        return Ok(sdk::no_view("File Pasted"));
    }
    if payload["preferences"]["openInFinder"] == true {
        ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The file was copied, but its folder could not be opened")?;
    }
    Ok(sdk::no_view("File Copied to Clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_name_is_a_file_name() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().to_str().unwrap();
        for good in ["copied-text.txt", " Заметка 🚀.md ", ".hidden", "com10.txt", "a b"] {
            assert_eq!(target(good, folder), Ok(temp.path().join(good.trim())));
        }
        for bad in ["", "..", "../x.txt", "a/b", "a\\b", "C:x", "nul.txt", "COM1", "lpt9.log", "x.", "a\nb", &"x".repeat(300)] {
            assert!(target(bad, folder).is_err(), "{bad}");
        }
    }

    #[test]
    fn no_folder_means_the_temporary_one() {
        for folder in ["", " ", "/", "\\"] {
            assert_eq!(target("a.txt", folder), Ok(std::env::temp_dir().join("a.txt")));
        }
        assert!(target("a.txt", "relative").is_err());
        assert!(target("a.txt", "~/no such folder of Tezbar").unwrap_err().contains("There is no folder"));
    }

    #[test]
    fn a_mark_changes_with_the_content() {
        assert_eq!(mark(b"abc"), mark(b"abc"));
        assert_ne!(mark(b"abc"), mark(b"abd"));
    }
}
