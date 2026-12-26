//! Watchkey: secrets in the system's own store, behind Touch ID, Apple Watch or Windows Hello, by
//! way of the `watchkey` program. A secret goes to the program through its input and comes back
//! through its output. It is never an argument, never shown and never kept here.
use crate::kit::{self, entry, line, text, After, App, Fault, Page, Row, View};
use crate::places;
use crate::process::{Job, Output};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const REPOSITORY: &str = if cfg!(windows) { "Etheirystech/watchkey-win" } else { "Etheirystech/watchkey" };
const INSTALL: &str = if cfg!(windows) {
    "git clone https://github.com/Etheirystech/watchkey-win.git && cd watchkey-win && cargo build --release"
} else {
    "git clone https://github.com/Etheirystech/watchkey.git && cd watchkey && sudo make install"
};
const LOCK: &str = if cfg!(windows) { "Windows Hello" } else { "Touch ID or Apple Watch" };
/// Long enough for somebody to answer the question of the system.
const PATIENCE: u64 = 120;
const UPDATE: &str = "watchkey-latest";

struct Watchkey;

fn program() -> Option<PathBuf> {
    let usual = if cfg!(windows) {
        vec![places::local_data().join("watchkey").join("watchkey.exe"), places::program_files().join("watchkey").join("watchkey.exe")]
    } else {
        vec!["/usr/local/bin/watchkey".into(), "/opt/homebrew/bin/watchkey".into()]
    };
    places::find("watchkey", &usual)
}

fn missing() -> Fault {
    let message = format!("This extension needs the program watchkey, which keeps secrets behind {LOCK}. Follow the instructions on its page, then check again.");
    Fault::titled("watchkey Not Found", message).with("Open GitHub Page", "open", format!("https://github.com/{REPOSITORY}")).with("Copy Install Command", "copy", json!({"text": INSTALL, "said": "Install command copied"}))
}

/// Runs watchkey. `secret` goes to its input and is cut out of whatever it says.
async fn run(args: &[&str], secret: &str, seconds: u64) -> Result<Output, Fault> {
    let program = program().ok_or_else(missing)?;
    let output = Job::new(&program, args, &places::home()).input(secret).seconds(seconds).run().await?;
    if output.success {
        return Ok(output);
    }
    let reason = output.reason();
    let reason = if secret.trim().is_empty() { reason } else { reason.replace(secret.trim(), "•••") };
    Err(Fault::titled("watchkey Refused", format!("watchkey could not do this: {reason}")))
}

/// The names of watchkey's entries in what `security dump-keychain` writes. That holds no secrets.
fn names_in(dump: &str) -> Vec<String> {
    let value = |line: &str, field: &str| {
        let rest = line.trim_start().strip_prefix(&format!("\"{field}\"<blob>=\""))?;
        rest.rfind('"').map(|end| rest[..end].to_owned()).filter(|value| !value.is_empty())
    };
    let one = |block: &str| {
        let find = |field: &str| block.lines().find_map(|line| value(line, field));
        find("svce").filter(|_| find("acct").as_deref() == Some("watchkey"))
    };
    let mut names: Vec<String> = dump.split("keychain:").filter_map(one).collect();
    names.sort_unstable();
    names.dedup();
    names
}

async fn names() -> Result<Vec<String>, Fault> {
    let trouble = match run(&["list"], "", 30).await {
        Ok(output) => return Ok(output.stdout().lines().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()),
        Err(fault) => fault,
    };
    // Older versions for the Mac cannot list. The names are also in the keychain's own table.
    let security = (cfg!(target_os = "macos") && trouble.title != missing().title).then(|| places::find("security", &["/usr/bin/security".into()])).flatten();
    let Some(security) = security else { return Err(trouble) };
    let output = Job::new(&security, &["dump-keychain"], &places::home()).run().await?;
    if output.success { Ok(names_in(&output.stdout())) } else { Err(trouble) }
}

/// The first `1.2.3` in what a program says about itself.
fn version(said: &str) -> String {
    let start = |word: &&str| word.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit()) && word.contains('.');
    said.split_whitespace().find(start).unwrap_or_default().trim_start_matches('v').to_owned()
}

/// A newer version of watchkey, asked for at most four times a day. No answer is no reason to wait.
async fn newer(ctx: &ExtensionContext) -> Option<String> {
    let installed = version(&run(&["--version"], "", 5).await.ok()?.stdout());
    let kept = kit::remembered(ctx, UPDATE).await;
    let fresh = kept["at"].as_i64().is_some_and(|at| (0..6 * 3_600_000).contains(&(kit::now() - at)));
    let latest = if fresh {
        text(&kept, "version").to_owned()
    } else {
        let request = web::Request::get(format!("https://api.github.com/repos/{REPOSITORY}/releases/latest")).header("Accept", "application/vnd.github+json");
        let answer = tokio::time::timeout(Duration::from_secs(3), request.json()).await.ok()?.ok()?;
        let latest = version(text(&answer, "tag_name"));
        kit::remember(ctx, UPDATE, json!({"at": kit::now(), "version": latest})).await.ok()?;
        latest
    };
    (!latest.is_empty() && latest != installed).then(|| line(&latest))
}

fn update_action(screen: &Value, view: &mut View) -> Option<(String, String)> {
    let latest = text(screen, "latest");
    let url = format!("https://github.com/{REPOSITORY}/releases/latest");
    (!latest.is_empty()).then(|| (format!("watchkey {latest} is available"), view.action("Open watchkey Releases", "open", url)))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let (command, name) = (text(screen, "command"), text(screen, "name"));
    let import = command == "import-key";
    let (title, button) = match command {
        "import-key" => ("Import Key", "Import Key"),
        "update-key" => ("Update Key", "Update Key"),
        _ => ("Set Key", "Store Key"),
    };
    let mut fields = vec![];
    if command == "update-key" {
        fields.push(kit::describe("Key Name", &line(name)));
    } else {
        fields.push(kit::input("service", "Key Name", screen, "", "DOPPLER_TOKEN_DEV"));
    }
    if import {
        fields.push(kit::describe("", "The service name of an item that is already in the keychain. watchkey takes over its secret."));
    } else {
        fields.push(kit::field("PasswordField", "value", if command == "update-key" { "New Value" } else { "Value" }, screen, json!(""), json!({"placeholder": "The secret"})));
    }
    let mut ids = vec![view.submit(button, "store", json!({"name": name}))];
    if let Some((news, id)) = update_action(screen, view) {
        fields.push(kit::describe("Update", &news));
        ids.push(id);
    }
    Page::new(title, kit::form(fields, ids))
}

fn keys(screen: &Value, view: &mut View) -> Page {
    let command = text(screen, "command");
    let (rows, more) = kit::matching(screen, |row| row.as_str().unwrap_or_default().to_owned());
    let build = |row: &Value| {
        let name = row.as_str().unwrap_or_default();
        let main = match command {
            "delete-key" => kit::danger(view, "Delete Key", "delete", name),
            "update-key" => view.action("Update Key", "push", json!({"view": "form", "command": "update-key", "name": name, "latest": ""})),
            _ => view.action("Copy to Clipboard", "get", name),
        };
        let actions = vec![main, kit::refresh(view)];
        Row { id: name, title: name, icon: json!({"source": "🔑"}), actions, ..Row::default() }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [kit::refresh(view)];
    let mut children = kit::rows_or(rows, "No Keys", "No key matches. Set Key stores a new one.", &ids);
    if let Some((news, id)) = update_action(screen, view).filter(|_| children[0]["type"] == "List.Item") {
        let row = Row { id: "update", title: &news, icon: json!({"source": "⬆"}), actions: vec![id], ..Row::default() }.build();
        children = vec![ui::section("Keys", children), ui::section("Update", vec![row])];
    }
    let title = match command {
        "delete-key" => "Delete Key",
        "update-key" => "Update Key",
        _ => "Get Key",
    };
    Page::new(title, kit::list(children, kit::searched("Search keys", screen, more)))
}

impl App for Watchkey {
    fn home(&self, payload: &Value) -> Value {
        let command = text(payload, "command");
        match command {
            "set-key" | "import-key" => json!({"view": "form", "command": command}),
            _ => json!({"view": "keys", "command": command, "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"] == "form" {
            program().ok_or_else(missing)?;
        }
        let ask = screen["latest"].is_null();
        let latest = async { if ask { newer(ctx).await } else { None } };
        if screen["view"] == "keys" {
            let (rows, latest) = tokio::join!(names(), latest);
            screen["rows"] = rows?.into();
            if ask {
                screen["latest"] = json!(latest.unwrap_or_default());
            }
        } else if ask {
            screen["latest"] = json!(latest.await.unwrap_or_default());
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["view"] == "form" { form(screen, view) } else { keys(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "get" => {
                let name = data.as_str().unwrap_or_default();
                let output = run(&["get", name], "", PATIENCE).await?.exact();
                let secret = output.trim();
                if secret.is_empty() {
                    return Err(Fault::titled("Nothing Copied", format!("watchkey gave no value for “{}”.", line(name))));
                }
                kit::keep(ctx, secret).await?;
                kit::said("Copied to Clipboard", line(name))
            }
            "delete" => {
                let name = data.as_str().unwrap_or_default();
                if !kit::confirm(ctx, &format!("Delete “{}”?", line(name)), "The secret is removed from the store of this computer. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                run(&["delete", name], "", PATIENCE).await?;
                Ok(After::Changed("Key Deleted".into(), line(name)))
            }
            "store" => store(ctx, text(&data, "name"), payload, screen).await,
            _ => Err(Fault::unknown()),
        }
    }
}

async fn store(ctx: &ExtensionContext, known: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload, &["value"]);
    let import = text(screen, "command") == "import-key";
    let name = if known.is_empty() { entry(payload, "service") } else { known };
    let value = text(&payload["formValues"], "value");
    let mut errors = vec![];
    if name.is_empty() {
        errors.push(("service".into(), "Enter a name".into()));
    } else if name.starts_with('-') || name.chars().any(char::is_control) || name.len() > 500 {
        errors.push(("service".into(), "A name cannot start with a dash or hold line breaks".into()));
    }
    if !import && value.is_empty() {
        errors.push(("value".into(), "Enter the secret".into()));
    }
    kit::check(screen, errors)?;
    if import {
        run(&["set", name, "--import"], "", PATIENCE).await?;
        return Ok(After::Done("Key Imported".into(), line(name)));
    }
    // Storing under a name that is in use replaces the old secret without a word.
    if known.is_empty() && names().await.is_ok_and(|names| names.iter().any(|one| one == name)) && !kit::confirm(ctx, &format!("Replace “{}”?", line(name)), "There is a key with this name already. Its old secret will be lost.", "Replace").await? {
        return Ok(After::Stay);
    }
    run(&["set", name], value, PATIENCE).await?;
    Ok(After::Done(if known.is_empty() { "Key Stored" } else { "Key Updated" }.into(), line(name)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Watchkey, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_entries_of_watchkey_are_listed() {
        let entry = |account: &str, service: &str| format!("keychain: \"/srv/login.keychain-db\"\nclass: \"genp\"\nattributes:\n    \"acct\"<blob>=\"{account}\"\n    \"svce\"<blob>=\"{service}\"\n");
        let dump = [entry("watchkey", "B_TOKEN"), entry("somebody", "Mail"), entry("watchkey", "A \"x\""), entry("watchkey", "B_TOKEN"), "keychain: \"x\"\n    \"svce\"<blob>=<NULL>\n    \"acct\"<blob>=\"watchkey\"\n".into()].concat();
        assert_eq!(names_in(&dump), ["A \"x\"", "B_TOKEN"]);
        assert!(names_in("").is_empty());
    }

    #[test]
    fn versions_are_found_in_a_sentence() {
        assert_eq!([version("watchkey 1.2.3\n"), version("v2.0.0-beta.1"), version("no"), version("")], ["1.2.3", "2.0.0-beta.1", "", ""]);
    }
}
