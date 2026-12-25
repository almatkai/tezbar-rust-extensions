//! A picture of a whole web page, taken by an installed browser that stays hidden.
mod devtools;

use crate::{
    browsers::{self, Kind, BROWSERS},
    play::put,
    shared,
};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use url::Url;

const TITLE: &str = "Full Page Screenshot";

/// The typed address, with https if no protocol is given.
fn address(typed: &str) -> Result<Url, &'static str> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Enter the address of a website");
    }
    let whole = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let bad = "This is not the address of a website";
    let url = Url::parse(&whole).map_err(|_| bad)?;
    let usable = matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty());
    if usable { Ok(url) } else { Err(bad) }
}

/// `example.org_1798027200000.png`; the host may hold characters that file names cannot.
fn file_name(url: &Url, ms: i64) -> String {
    let host = url.host_str().unwrap_or("page");
    let host: String = host.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-') { c } else { '-' }).take(100).collect();
    format!("{}_{ms}.png", host.trim_matches(['.', '-']))
}

fn folder(chosen: &str) -> Result<PathBuf, String> {
    let chosen = chosen.trim();
    let home = || browsers::home().ok_or("The home folder could not be found");
    let folder = match chosen.strip_prefix('~') {
        _ if chosen.is_empty() => desktop()?,
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => home()?.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(chosen),
    };
    if folder.is_absolute() && folder.is_dir() {
        Ok(folder)
    } else {
        Err(format!("The folder {} does not exist. Choose another one in the settings.", folder.display()))
    }
}

#[cfg(not(feature = "fixture-network"))]
fn desktop() -> Result<PathBuf, String> {
    // The desktop may have been moved, for example to OneDrive.
    dirs::desktop_dir().ok_or_else(|| "The desktop folder could not be found".into())
}

#[cfg(feature = "fixture-network")]
fn desktop() -> Result<PathBuf, String> {
    browsers::home().map(|home| home.join("Desktop")).ok_or_else(|| "The desktop folder could not be found".into())
}

#[cfg(not(feature = "fixture-network"))]
fn browser() -> Option<PathBuf> {
    BROWSERS.iter().filter(|browser| browser.kind == Kind::Chromium).find_map(|browser| browser.executable())
}

/// Test builds start only the program that the test names.
#[cfg(feature = "fixture-network")]
fn browser() -> Option<PathBuf> {
    let _ = BROWSERS.iter().filter(|browser| browser.kind == Kind::Chromium).find_map(|browser| browser.executable());
    std::env::var_os("TEZBAR_W17_BROWSER").map(PathBuf::from).filter(|path| path.is_absolute())
}

/// Writes the whole file or nothing, and never over another file.
fn save(folder: &Path, name: &str, png: &[u8]) -> std::io::Result<PathBuf> {
    let path = folder.join(name);
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(png)?;
    file.persist_noclobber(&path)?;
    Ok(path)
}

fn form(state: &mut Value, wrong: Option<&str>) -> Value {
    let mut view = View::default();
    let submit = view.submit("Take Screenshot", "take", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let mut props = json!({
        "id": "website", "title": "Website URL", "placeholder": "example.org", "defaultValue": ui::text(state, "website"),
    });
    if let Some(wrong) = wrong {
        props["error"] = json!(wrong);
    }
    let field = ui::node("Form.TextField", props, vec![]);
    view.finish(state, TITLE, ui::node("Form", json!({"actionIds": [submit, settings], "focusedFieldId": "website"}), vec![field]))
}

async fn take(state: &mut Value, chosen: &str, url: &Url) -> CoreResult {
    let folder = folder(chosen)?;
    let browser = browser().ok_or("No suitable browser was found. Install Chrome, Edge, Brave, Chromium or Vivaldi.")?;
    let picture = devtools::capture(&browser, url.as_str()).await?;
    let name = file_name(url, chrono::Utc::now().timestamp_millis());
    let target = folder.clone();
    let path = tokio::task::spawn_blocking(move || save(&target, &name, &picture.png))
        .await
        .map_err(|_| "Saving was interrupted")?
        .map_err(|_| format!("The picture could not be saved in {}", folder.display()))?;
    let path = path.to_string_lossy().into_owned();
    let mut view = View::default();
    let actions = [
        view.action("Show in Folder", "reveal", path.as_str()),
        view.action("Take Another Screenshot", "another", Value::Null),
        view.action("Copy File Path", "copy", path.as_str()),
    ];
    let back = view.callback("another", Value::Null);
    let mut markdown = format!("# Screenshot saved\n\n{}\n", ui::escape_markdown(url.as_str()));
    for note in picture.notes {
        markdown.push_str(&format!("\n> {note}\n"));
    }
    let facts = shared::labels("Detail", &[("File", path)]);
    let mut root = shared::detail(&markdown, &actions, facts);
    put(&mut root["props"], "backActionId", back);
    put(state, "website", "");
    Ok(shared::with_notice(view.finish(state, TITLE, root), "Screenshot saved", true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"website": ""});
            Ok(form(state, None))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => match (verb.as_str(), data.as_str().unwrap_or_default()) {
                ("settings", _) => shared::open_settings(ctx).await,
                ("copy", path) => ui::copy_text(ctx, path, "Path copied").await,
                ("reveal", path) => {
                    let shown = ctx.host("host.shell.reveal", json!({"path": path})).await?;
                    ui::checked(shown, "The folder could not be opened").map(|_| sdk::unchanged())
                }
                ("take", _) => {
                    put(state, "website", ui::bounded(ui::text(&payload["formValues"], "website"), 4000));
                    match address(ui::text(state, "website")) {
                        Ok(url) => {
                            let chosen = ui::text(&payload["preferences"], "outputDirectory");
                            // The form stays open after a failure, with the address still in it.
                            match take(state, chosen, &url).await {
                                Ok(done) => Ok(done),
                                Err(reason) => Ok(shared::with_notice(form(state, Some(&reason)), &reason, false)),
                            }
                        }
                        Err(wrong) => Ok(form(state, Some(wrong))),
                    }
                }
                _ => Ok(form(state, None)),
            },
            None => Ok(form(state, None)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for (typed, url) in [
            (" example.org/a b ", "https://example.org/a%20b"),
            ("http://localhost:3000", "http://localhost:3000/"),
            ("httpbin.org", "https://httpbin.org/"),
            ("пример.рф", "https://xn--e1afmkfd.xn--p1ai/"),
        ] {
            assert_eq!(address(typed).unwrap().as_str(), url);
        }
        for bad in ["", "  ", "file:///etc/passwd", "chrome://settings", "javascript://x", "https://", "🎉 🎉"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn file_names_fit_every_system() {
        assert_eq!(file_name(&address("https://example.org:8080/x?y").unwrap(), 5), "example.org_5.png");
        assert_eq!(file_name(&address("http://[::1]/").unwrap(), 5), "1_5.png");
    }

    #[test]
    fn files_are_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        assert!(save(folder.path(), "a.png", b"one").is_ok());
        assert!(save(folder.path(), "a.png", b"two").is_err());
        assert_eq!(std::fs::read(folder.path().join("a.png")).unwrap(), b"one");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_missing_folder_is_named() {
        assert!(super::folder("/no/such/folder").unwrap_err().contains("does not exist"));
        assert!(super::folder("relative").is_err());
    }
}
