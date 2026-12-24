//! Get SSH Key: copy a public key from `~/.ssh`. Only `*.pub` files are ever opened.
use crate::home;
use serde_json::{json, Value};
use std::{io::Read, path::Path};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MAX_KEY: u64 = 64 * 1024;
const MAX_ROWS: usize = 200;

#[derive(Debug, PartialEq)]
struct Key {
    file: String,
    path: String,
    kind: String,
}

fn is_public(name: &str) -> bool {
    name.len() > 4 && name.ends_with(".pub")
}

/// Reads one public key. A private key saved under a `.pub` name is refused.
fn read_key(path: &Path) -> Result<String, String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !is_public(name) {
        return Err("That is not a public key file".into());
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_KEY + 1).read_to_string(&mut text))
        .map_err(|_| format!("{name} could not be read"))?;
    if text.len() as u64 > MAX_KEY {
        return Err(format!("{name} is too large to be a public key"));
    }
    if text.contains("PRIVATE KEY") {
        return Err(format!("{name} contains a private key, so it was not copied"));
    }
    match text.trim() {
        "" => Err(format!("{name} is empty")),
        key => Ok(key.to_owned()),
    }
}

fn scan(folder: &Path) -> Result<Vec<Key>, String> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("The .ssh folder could not be opened".into()),
    };
    let mut keys: Vec<Key> = entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let path = entry.path();
            if !is_public(&file) || !path.is_file() {
                return None;
            }
            // "ssh-ed25519 AAAA..." names its own type; other formats stay unlabelled.
            let kind = read_key(&path)
                .ok()
                .and_then(|text| text.split_whitespace().next().map(str::to_owned))
                .filter(|word| word.contains('-') && !word.starts_with('-'))
                .map(|word| ui::clean_line(&word, 60))
                .unwrap_or_default();
            Some(Key { file, path: path.to_string_lossy().into_owned(), kind })
        })
        .collect();
    keys.sort_by_key(|key| key.file.to_lowercase());
    Ok(keys)
}

async fn keys() -> Result<Vec<Key>, String> {
    tokio::task::spawn_blocking(|| scan(&home().ok_or("Your home folder could not be found")?.join(".ssh")))
        .await
        .map_err(|_| "The .ssh folder could not be read".to_owned())?
}

/// Copies the key called `file`, looked up again so that only listed files can be read.
async fn copy(ctx: &ExtensionContext, file: String) -> CoreResult {
    let found = match keys().await {
        Ok(keys) => keys.into_iter().find(|key| key.file == file),
        Err(error) => return Ok(sdk::no_view(&error)),
    };
    let Some(key) = found else {
        return Ok(sdk::no_view(&format!("{file} is no longer in your .ssh folder")));
    };
    let read = tokio::task::spawn_blocking(move || read_key(Path::new(&key.path)))
        .await
        .map_err(|_| "The key could not be read".to_owned())?;
    match read {
        Ok(text) => {
            ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
            Ok(sdk::no_view(&format!("Copied {file}")))
        }
        Err(error) => Ok(sdk::no_view(&error)),
    }
}

async fn list(state: &mut Value) -> Value {
    let found = keys().await;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = match found {
        Err(error) => vec![ui::empty("List.EmptyView", "Could not list your SSH keys", &error, &[refresh])],
        Ok(keys) if keys.is_empty() => vec![ui::empty(
            "List.EmptyView",
            "No public keys",
            "There are no .pub files in the .ssh folder of your home folder. Create a key with ssh-keygen.",
            &[refresh],
        )],
        Ok(keys) => {
            let title = format!("SSH Keys ({})", keys.len());
            let rows = keys
                .iter()
                .take(MAX_ROWS)
                .map(|key| {
                    let ids = vec![
                        view.action("Copy SSH Key", "copy", key.file.as_str()),
                        view.action(
                            if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" },
                            "reveal",
                            key.path.as_str(),
                        ),
                        refresh.clone(),
                    ];
                    let mut row =
                        ui::list_item(&key.file, &ui::clean_line(&key.file, 200), &key.path, Some(&key.kind), ids);
                    row["props"]["icon"] = json!("Key");
                    row
                })
                .collect();
            vec![ui::section(&title, rows)]
        }
    };
    let mut reply = view.finish(
        state,
        "SSH Keys",
        ui::node("List", json!({"searchBarPlaceholder": "Filter keys"}), rows),
    );
    reply["refreshMs"] = Value::Null;
    reply
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("index", "extension:run-command") => match keys().await {
            Err(error) => Ok(sdk::no_view(&error)),
            Ok(keys) => match keys.as_slice() {
                [] => Ok(sdk::no_view("No public SSH keys found in your .ssh folder")),
                [only] => copy(ctx, only.file.clone()).await,
                _ => {
                    ctx.host("host.window.launchCommand", json!({"commandName": "list"})).await?;
                    Ok(sdk::no_view("Choose a key to copy"))
                }
            },
        },
        ("list", "extension:run-command" | "extension:refresh-session") => Ok(list(state).await),
        ("list", "extension:invoke-action") => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => copy(ctx, data.as_str().unwrap_or_default().to_owned()).await,
            Some((verb, data)) if verb == "reveal" => {
                ui::checked(
                    ctx.host("host.shell.reveal", json!({"path": data})).await?,
                    "Tezbar could not show the file",
                )?;
                Ok(sdk::unchanged())
            }
            _ => Ok(list(state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(folder.path().join(name), text).unwrap();
        }
        folder
    }

    #[test]
    fn only_public_files_are_listed() {
        let folder = folder(&[
            ("id_rsa", "-----BEGIN OPENSSH PRIVATE KEY-----"),
            ("id_rsa.pub", "ssh-rsa AAAA me@host\n"),
            ("ключ.pub", "ecdsa-sha2-nistp256 BBBB"),
            ("config", "Host *"),
            (".pub", "x"),
        ]);
        std::fs::create_dir(folder.path().join("folder.pub")).unwrap();
        let keys = scan(folder.path()).unwrap();
        let rows: Vec<_> = keys.iter().map(|k| (k.file.as_str(), k.kind.as_str())).collect();
        assert_eq!(rows, [("id_rsa.pub", "ssh-rsa"), ("ключ.pub", "ecdsa-sha2-nistp256")]);
        assert_eq!(scan(&folder.path().join("missing")).unwrap(), []);
    }

    #[test]
    fn private_empty_and_oversized_files_are_refused() {
        let big = "x".repeat(MAX_KEY as usize + 5);
        let folder = folder(&[
            ("ok.pub", "ssh-ed25519 AAAA you\r\n"),
            ("secret.pub", "-----BEGIN RSA PRIVATE KEY-----\nabc"),
            ("empty.pub", " \n"),
            ("big.pub", &big),
            ("id_rsa", "ssh-rsa AAAA"),
        ]);
        let read = |name: &str| read_key(&folder.path().join(name));
        assert_eq!(read("ok.pub").unwrap(), "ssh-ed25519 AAAA you");
        assert!(read("secret.pub").unwrap_err().contains("private key"));
        assert!(read("empty.pub").unwrap_err().contains("empty"));
        assert!(read("big.pub").unwrap_err().contains("too large"));
        assert!(read("id_rsa").unwrap_err().contains("not a public key"));
    }
}
