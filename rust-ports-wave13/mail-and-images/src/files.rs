//! Shared by the lane: confirmations, notices and files that are safe to write.
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Asks before something leaves the computer or is lost. Anything but a clear yes is a no.
pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": title, "detail": detail, "type": "warning",
                   "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0}),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1))
}

/// Adds a one-line notice to a reply. The app shows the message, or the title when it is empty.
pub fn notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": text,
        "message": "",
    }]);
    reply
}

/// The app hides the text of a failed action, so a view command reports it as a notice.
pub fn explain(op: &str, result: CoreResult) -> CoreResult {
    match result {
        Err(reason) if op == "extension:invoke-action" => Ok(notice(sdk::unchanged(), &reason, false)),
        other => other,
    }
}

pub fn size(bytes: u64) -> String {
    match bytes {
        1_048_576.. => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        1024.. => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{bytes} B"),
    }
}

/// A file name from outside, without folders, reserved names or characters Windows refuses.
pub fn safe_name(raw: &str, fallback: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c) && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let clean = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if clean.is_empty() {
        return fallback.to_owned();
    }
    let (stem, extension) = match clean.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && extension.chars().count() <= 10 => (stem, format!(".{extension}")),
        _ => (clean, String::new()),
    };
    let stem: String = stem.chars().take(100).collect();
    let device = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| device.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    format!("{}{stem}{extension}", if reserved { "_" } else { "" })
}

/// The user's Downloads folder. The test build only accepts a folder named by the test.
pub fn downloads() -> Result<PathBuf, String> {
    #[cfg(feature = "fixture-network")]
    let folder = std::env::var_os("TEZBAR_PORT_DOWNLOADS").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    let folder = dirs::download_dir();
    folder.filter(|f| f.is_dir()).ok_or_else(|| "Could not find your Downloads folder".into())
}

/// Saves without replacing anything, and marks the file as coming from the internet.
pub async fn save_new(folder: PathBuf, name: String, bytes: Vec<u8>) -> Result<PathBuf, String> {
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&name);
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let extension = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        for attempt in 0..1000 {
            let file = match attempt {
                0 => folder.join(&name),
                n => folder.join(format!("{stem} ({n}){extension}")),
            };
            match std::fs::File::options().write(true).create_new(true).open(&file) {
                Ok(mut open) => {
                    if open.write_all(&bytes).is_err() {
                        drop(open);
                        let _ = std::fs::remove_file(&file);
                        return Err("The file could not be saved. Check the free space on your disk.".to_owned());
                    }
                    drop(open);
                    #[cfg(windows)]
                    {
                        let mut mark = file.clone().into_os_string();
                        mark.push(":Zone.Identifier");
                        let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
                    }
                    return Ok(file);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err("The file could not be saved to that folder".to_owned()),
            }
        }
        Err("There are too many files with that name already".to_owned())
    })
    .await
    .map_err(|_| "Saving the file was interrupted")?
}

pub async fn reveal(ctx: &ExtensionContext, path: &Path) -> Result<(), String> {
    ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside_cannot_leave_the_folder() {
        for (raw, wanted) in [
            ("..\\..\\evil.exe", "evil.exe"),
            ("/etc/passwd", "passwd"),
            ("a:b?.txt", "ab.txt"),
            ("...", "file"),
            ("", "file"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("COMÉ.txt", "COMÉ.txt"),
            ("отчёт 🙂.pdf", "отчёт 🙂.pdf"),
            ("x\u{202e}gpj.exe", "xgpj.exe"),
        ] {
            assert_eq!(safe_name(raw, "file"), wanted, "{raw}");
        }
        assert!(safe_name(&"я".repeat(5000), "file").chars().count() <= 100);
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!([size(12), size(2048), size(3 << 20)], ["12 B", "2.0 KB", "3.0 MB"]);
    }

    #[tokio::test]
    async fn saving_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let first = save_new(folder.path().into(), "a.txt".into(), b"1".to_vec()).await.unwrap();
        let second = save_new(folder.path().into(), "a.txt".into(), b"2".to_vec()).await.unwrap();
        assert_eq!(std::fs::read(first).unwrap(), b"1");
        assert_eq!(second.file_name().unwrap(), "a (1).txt");
    }
}
