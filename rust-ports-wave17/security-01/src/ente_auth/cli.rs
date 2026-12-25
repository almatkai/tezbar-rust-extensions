//! Exports with Ente's command line program. An export is a text file with one `otpauth://` link
//! per line, in a folder that the user chose. The program was rewritten in version 0.4, so there
//! are two ways to ask it.
use crate::{
    otp::{self, Entry},
    shared::{self, list},
    tools::{self, Output, Setup},
};
use serde_json::Value;
use std::{fs, io::ErrorKind, path::{Path, PathBuf}, time::Duration};
use tezbar_port_kit::ui;

const USUAL: &str = "/usr/local/bin/ente";
const LARGEST: u64 = 16 * 1024 * 1024;
pub const MISSING: &str = "The Ente command line program was not found. Install it, or choose its path in the extension settings.";
const NO_ACCOUNT: &str = "The Ente program has no account for Auth. Add one in a terminal with ente account and choose the app auth.";

fn unquoted(text: &str) -> &str {
    let text = text.trim();
    let inside = |quote| text.strip_prefix(quote)?.strip_suffix(quote);
    inside('"').or_else(|| inside('\'')).unwrap_or(text)
}

/// The file of the export, in the chosen folder or `Documents/ente`.
pub fn file(payload: &Value) -> Result<PathBuf, String> {
    let chosen = shared::preference(payload, "exportPath");
    let folder = match unquoted(&chosen) {
        "" => tools::home().ok_or("The home folder was not found")?.join("Documents").join("ente"),
        chosen => tools::expanded(chosen),
    };
    if folder.is_absolute() { Ok(folder.join("ente_auth.txt")) } else { Err("The export folder in the extension settings is not a full path".into()) }
}

fn program(payload: &Value) -> Option<PathBuf> {
    let chosen = shared::preference(payload, "cliPath");
    match unquoted(&chosen) {
        "" | USUAL => tools::find("ente", &tools::folders()),
        chosen => {
            let path = tools::expanded(chosen);
            // Many people choose the folder of the program.
            if path.is_dir() { tools::find("ente", &[path]) } else { Some(path).filter(|path| path.is_absolute() && tools::runnable(path)) }
        }
    }
}

async fn run(program: &Path, args: &[&str]) -> Result<Output, String> {
    tools::run(program, args, Setup::default(), Duration::from_secs(60)).await
}

/// `Err` with what the program said, when it failed.
async fn succeed(program: &Path, args: &[&str]) -> Result<String, String> {
    let output = run(program, args).await?;
    if output.ok { Ok(output.stdout) } else { Err(format!("The Ente program reported: {}", output.reason("no reason"))) }
}

/// Whether the text of a version names 0.4 or later.
fn modern(text: &str) -> bool {
    let start = text.find(|c: char| c.is_ascii_digit()).unwrap_or(text.len());
    let mut parts = text[start..].split('.').map(|part| part.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(major), Some(minor)) => (major, minor) >= (0, 4),
        // Unknown versions are taken for new ones.
        _ => true,
    }
}

fn account(text: &str) -> Option<String> {
    let all: Value = serde_json::from_str(text).ok()?;
    let auth = list(&all).iter().find(|account| list(&account["apps"]).iter().any(|app| app == "auth"))?;
    // An address that starts with a dash would be taken for an option.
    Some(ui::text(auth, "email").to_owned()).filter(|email| !email.is_empty() && !email.starts_with('-'))
}

/// The email address and the export folder of the Auth account in the list of the old program.
fn old_account(text: &str) -> Option<(String, String)> {
    let blocks = text.split("====").map(|block| {
        let value = |name: &str| block.lines().filter_map(|line| line.split_once(':')).find(|(key, _)| key.trim() == name).map(|(_, value)| value.trim().to_owned());
        (value("Email"), value("App"), value("ExportDir"))
    });
    blocks.into_iter().find_map(|(email, app, folder)| {
        let email = email.filter(|email| !email.is_empty() && !email.starts_with('-'))?;
        app.is_some_and(|app| app.eq_ignore_ascii_case("auth")).then(|| (email, folder.unwrap_or_default()))
    })
}

fn removed(path: &Path) -> Result<bool, String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("The export file could not be deleted".into()),
    }
}

/// Deletes the export for good: in a trash folder it would still be readable. `false`: there was
/// none.
pub async fn delete(file: PathBuf) -> Result<bool, String> {
    shared::blocking(move || removed(&file)).await
}

/// Writes a new export and only then replaces the last one.
pub async fn export(payload: &Value, file: &Path) -> Result<(), String> {
    let program = program(payload).ok_or(MISSING)?;
    let folder = file.parent().ok_or("The export folder is not valid")?.to_owned();
    let made = folder.clone();
    shared::blocking(move || fs::create_dir_all(&made).map_err(|_| "The export folder could not be created. Check it in the extension settings.".into())).await?;
    let version = run(&program, &["--version"]).await?;
    let version = if version.ok { version } else { run(&program, &["version"]).await? };
    let into = folder.to_str().ok_or("The export folder has a name that cannot be given to the Ente program")?;
    if !modern(&version.stdout) {
        let (email, now) = old_account(&succeed(&program, &["account", "list"]).await?).ok_or(NO_ACCOUNT)?;
        if tools::expanded(unquoted(&now)) != folder {
            succeed(&program, &["account", "update", "--app", "auth", "--email", &email, "--dir", into]).await?;
        }
        return succeed(&program, &["export"]).await.map(|_| ());
    }
    let email = account(&succeed(&program, &["account", "list", "--json"]).await?).ok_or(NO_ACCOUNT)?;
    let fresh = folder.join("ente_auth.txt.tmp");
    // The program does not overwrite files.
    delete(fresh.clone()).await?;
    let target = fresh.to_str().ok_or("The export folder is not valid")?;
    let result = succeed(&program, &["auth", "export", "--plaintext", "--no-input", "--output", target, "--account", &email]).await;
    let (from, to) = (fresh.clone(), file.to_owned());
    let done = match result {
        Ok(_) => shared::blocking(move || fs::rename(from, to).map_err(|_| "The Ente program did not write an export".into())).await,
        Err(reason) => Err(reason),
    };
    if done.is_err() {
        // Nothing half-finished with secrets may stay.
        let _ = delete(fresh).await;
    }
    done
}

/// The entries of an export and how many lines were not usable. `None`: there is no export.
pub async fn entries(file: PathBuf) -> Result<Option<(Vec<Entry>, usize)>, String> {
    shared::blocking(move || {
        let about = match fs::metadata(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            about => about.map_err(|_| "The export could not be read")?,
        };
        if about.len() > LARGEST {
            return Err("The export file is too large".into());
        }
        let text = fs::read_to_string(&file).map_err(|_| "The export could not be read")?;
        Ok(Some(parse(&text)))
    })
    .await
}

fn parse(text: &str) -> (Vec<Entry>, usize) {
    let (mut found, mut odd) = (vec![], 0);
    for line in text.trim_start_matches('\u{feff}').lines().filter(|line| !line.trim().is_empty()) {
        match otp::read(line) {
            Ok(entry) => found.extend(entry),
            Err(_) => odd += 1,
        }
    }
    (found, odd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_choose_the_way_to_ask() {
        assert_eq!(["ente 0.4.5", "ente 1.0", "", "unknown", "Version v0.3.0", "0.2"].map(modern), [true, true, true, true, false, false]);
    }

    #[test]
    fn the_account_for_auth_is_found() {
        let all = json!([{"email": "a@b.c", "apps": ["photos"]}, {"email": "d@e.f", "apps": ["photos", "auth"]}]).to_string();
        assert_eq!(account(&all).as_deref(), Some("d@e.f"));
        for bad in ["", "[]", "{}", "[5]", r#"[{"email": "--x", "apps": ["auth"]}]"#] {
            assert_eq!(account(bad), None);
        }
        let old = "Configured accounts: 2\n====================================\nEmail:     a@b.c\nID:        1\nApp:       photos\nExportDir: /x\n====================================\nEmail:     d@e.f\nID:        2\nApp:       auth\nExportDir: C:\\Экспорт\n====================================\n";
        assert_eq!(old_account(old), Some(("d@e.f".into(), "C:\\Экспорт".into())));
        assert_eq!(old_account("Configured accounts: 0\n"), None);
    }

    #[test]
    fn exports_are_read_line_by_line() {
        let (found, odd) = parse("\u{feff}otpauth://totp/A:b?secret=MFRGG\r\n\nnonsense\notpauth://hotp/A:b?secret=MFRGG&counter=1\n");
        assert_eq!((found.len(), odd, found[0].issuer.as_str()), (1, 1, "A"));
        assert_eq!(parse(""), (vec![], 0));
    }

    #[test]
    fn paths_may_have_quotes() {
        assert_eq!([" \"/a b\" ", "'x'", "\"x", "x"].map(unquoted), ["/a b", "x", "\"x", "x"]);
        assert!(file(&json!({"preferences": {"exportPath": "relative/folder"}})).is_err());
        let folder = std::env::temp_dir();
        assert_eq!(file(&json!({"preferences": {"exportPath": folder}})), Ok(folder.join("ente_auth.txt")));
    }
}
