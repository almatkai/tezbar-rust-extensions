//! LastPass: the vault through the official command line program `lpass`. Accounts are kept in
//! memory while the command is open, and nothing of them is saved.
use crate::{
    kit::{self, Panel, Step, View},
    programs,
    task::{self, Fault, Phase, Run, Snapshot},
};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "sync";
const HELP: &str = "https://github.com/lastpass/lastpass-cli";
const HIDDEN: &str = "••••••••••••";
/// Between the values of an account. No name or address contains it.
const MARK: char = '\u{1f}';

#[derive(Clone)]
struct Login {
    program: PathBuf,
    email: String,
    password: String,
}

/// The part of a secret-free message that can be shown.
fn mask(text: &str, password: &str) -> String {
    if password.is_empty() { text.to_owned() } else { text.replace(password, HIDDEN) }
}

impl Login {
    fn read(payload: &Value) -> Result<Self, Fault> {
        let email = kit::preference(payload, "email");
        // Spaces around a password can belong to it.
        let password = ui::text(&payload["preferences"], "password").to_owned();
        if email.is_empty() || password.is_empty() {
            return Err(Fault::key("Add your LastPass email address and password in the extension settings"));
        }
        if !email.contains('@') || email.starts_with('-') || password.contains(['\n', '\r']) {
            return Err(Fault::key("The email address or the password in the extension settings is not valid"));
        }
        let program = programs::find("lpass").ok_or(MISSING)?;
        Ok(Self { program, email, password })
    }

    /// Runs `lpass`. The password goes to its standard input, never into its arguments.
    async fn run(&self, args: &[&str], seconds: u64) -> Result<programs::Said, Fault> {
        let mut command = programs::command(&self.program);
        command.args(args).env("LPASS_DISABLE_PINENTRY", "1");
        programs::run("LastPass CLI", command, Some(&format!("{}\n", self.password)), seconds).await
    }

    async fn ask(&self, args: &[&str], seconds: u64) -> Result<String, Fault> {
        let said = self.run(args, seconds).await?;
        if said.ok {
            return Ok(said.out);
        }
        // Masked before it is cut, so that no part of the password can be left.
        let masked = programs::Said { ok: false, out: String::new(), err: mask(&said.err, &self.password) };
        let reason = masked.reason();
        Err(if reason.is_empty() { "LastPass CLI ended with an error and did not say why".into() } else { reason.into() })
    }

    async fn sign_in(&self) -> Result<(), Fault> {
        let status = self.run(&["status", "--color=never"], 30).await?;
        if status.ok && status.out.contains(&self.email) {
            return Ok(());
        }
        self.ask(&["login", "--color=never", &self.email], 90).await.map(|_| ()).map_err(|fault| {
            Fault::key(format!("LastPass did not sign you in: {}\n\nIf your account asks for a second factor, run \"lpass login {}\" once in a terminal.", fault.text, self.email))
        })
    }

    /// Everything about one account.
    async fn account(&self, id: &str) -> Result<Value, Fault> {
        let answer = self.ask(&["show", "--sync=no", "--color=never", "--json", id], 40).await?;
        let accounts: Value = serde_json::from_str(&answer).map_err(|_| "LastPass CLI answered in a form Tezbar does not know. Update it.")?;
        kit::list(&accounts).first().cloned().ok_or_else(|| "LastPass no longer has this account. Refresh the list.".into())
    }
}

const MISSING: &str = "The LastPass command line program is not installed";

/// Reads the lines of `lpass ls`.
fn read_accounts(output: &str) -> Vec<Value> {
    let mut found = vec![];
    for line in output.lines() {
        let mut parts = line.trim_end_matches('\r').split(MARK);
        let mut next = || parts.next().unwrap_or_default().to_owned();
        let (id, name, username, url, group, password) = (next(), next(), next(), next(), next(), next());
        // A folder of the vault is listed as an account too.
        let real = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && id != "0";
        if real && !name.is_empty() && url != "http://group" {
            found.push(json!({"id": id, "name": name, "username": username, "url": url, "group": group, "password": password}));
        }
    }
    found
}

/// Whether the vault has to be loaded from LastPass again.
fn due(rate: &str, last: Option<i64>, now: i64) -> bool {
    let rate: i64 = rate.parse().unwrap_or(0);
    last.is_none_or(|last| rate <= 0 || now.saturating_sub(last) > rate || last > now)
}

async fn load(ctx: ExtensionContext, run: std::sync::Arc<Run>, payload: Value, fresh: bool) -> Result<(), Fault> {
    let login = Login::read(&payload)?;
    login.sign_in().await?;
    let last = sdk::read_store(&ctx, STORE).await.unwrap_or_default()["last"].as_i64();
    let sync = fresh || due(&kit::preference(&payload, "syncRate"), last, kit::now());
    let mut names = vec!["%ai", "%an", "%au", "%al", "%ag"];
    if !kit::checked(&payload, "hidePassword") {
        names.push("%ap");
    }
    let format = format!("--format={}", names.join(&MARK.to_string()));
    let answer = login.ask(&["ls", if sync { "--sync=now" } else { "--sync=no" }, "--color=never", &format], 90).await?;
    run.add("accounts", read_accounts(&answer));
    if sync {
        let remember = |saved: &mut Value| {
            *saved = json!({"last": kit::now()});
            Ok(())
        };
        // Without this note the vault is loaded again next time, which does no harm.
        let _ = sdk::update_store(&ctx, STORE, remember).await;
    }
    Ok(())
}

fn start(ctx: &ExtensionContext, payload: &Value, fresh: bool) -> Result<(), String> {
    let known = task::run(payload).map(|run| run.snapshot().extra["accounts"].clone()).unwrap_or_default();
    let run = task::start(ctx, payload, |ctx, run| load(ctx, run, payload.clone(), fresh))?;
    run.change(|now| {
        if now.extra["accounts"].is_null() {
            now.extra["accounts"] = known;
        }
    });
    Ok(())
}

fn shown_url(url: &str) -> &str {
    // Secure notes have this instead of an address.
    if url == "http://sn" { "" } else { url }
}

fn list_view(state: &mut Value, now: &Snapshot) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh Vault", "refresh", Value::Null);
    let accounts = kit::list(&now.extra["accounts"]);
    let query = kit::query(state);
    let revealed = &now.extra["revealed"];
    let mut rows = vec![];
    let fits = |a: &&Value| kit::matches(&query, &["name", "username", "url", "group", "id"].map(|name| ui::text(a, name)));
    for account in accounts.iter().filter(fits).take(kit::MAX_ROWS) {
        let (id, url) = (ui::text(account, "id"), shown_url(ui::text(account, "url")));
        let known = if revealed["id"] == id { ui::text(revealed, "password") } else { ui::text(account, "password") };
        let mut actions = vec![
            view.act("Paste Password", "paste-password", id),
            view.act("Paste Username", "paste-username", id),
            view.act("Copy Password", "copy-password", id),
            view.act("Copy Username", "copy-username", id),
        ];
        if !url.is_empty() {
            actions.push(view.act("Copy URL", "copy", url));
        }
        if web::safe_link(url).is_some() {
            actions.push(view.act("Open URL", "open", url));
        }
        actions.push(if known.is_empty() { view.act("Show Password", "reveal", id) } else { view.act("Hide Password", "hide", id) });
        actions.push(view.act("Show Details", "details", id));
        actions.push(refresh.clone());
        let mut row = kit::row(id, &kit::line(ui::text(account, "name")), "", "raycast-key-16", &[], &actions);
        let pairs = [
            ("Username", kit::line(ui::text(account, "username"))),
            ("Password", if known.is_empty() { HIDDEN.into() } else { known.to_owned() }),
            ("URL", kit::line(url)),
            ("Group", kit::line(ui::text(account, "group"))),
            ("ID", id.to_owned()),
        ];
        kit::aside(&mut row, "", kit::labels(kit::ASIDE, &pairs));
        rows.push(row);
    }
    let working = now.phase == Phase::Working;
    if rows.is_empty() {
        let (title, text) = if working && accounts.is_empty() {
            ("Opening Your Vault…", "LastPass is loading your accounts.")
        } else if accounts.is_empty() {
            ("No Accounts", "Your LastPass vault is empty.")
        } else {
            ("No Matching Accounts", "Try another part of the name, username or address.")
        };
        let mut reply = kit::notice(state, view, title, text, &[refresh]);
        reply["root"]["props"]["isLoading"] = json!(working);
        return reply;
    }
    let props = json!({"searchBarPlaceholder": "Search accounts", "isShowingDetail": true, "isLoading": working});
    kit::finish(state, view, "LastPass Vault", ui::node("List", props, rows))
}

fn seconds(value: &Value) -> String {
    let seconds = value.as_i64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|seconds| *seconds > 0);
    seconds.map(|seconds| kit::local_time(seconds.saturating_mul(1000))).unwrap_or_default()
}

fn details_view(state: &mut Value, account: &Value) -> Value {
    let mut view = View::default();
    let (id, note, url) = (ui::text(account, "id"), ui::text(account, "note"), shown_url(ui::text(account, "url")));
    let mut actions = vec![
        view.act("Copy Password", "copy-password", id),
        view.act("Paste Password", "paste-password", id),
        view.act("Copy Username", "copy-username", id),
    ];
    if !note.is_empty() {
        actions.push(view.act("Copy Note", "copy", note));
    }
    if web::safe_link(url).is_some() {
        actions.push(view.act("Open URL", "open", url));
    }
    let name = kit::line(ui::text(account, "name"));
    let label = |name: &str| kit::line(ui::text(account, name));
    let pairs = [
        ("Username", label("username")),
        ("URL", kit::line(url)),
        ("Group", label("group")),
        ("Full Name", label("fullname")),
        ("Last Modified", seconds(&account["last_modified_gmt"])),
        ("Last Used", seconds(&account["last_touch"])),
        ("ID", id.to_owned()),
    ];
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(&name), kit::plain(&kit::clip(note, 50_000)));
    kit::finish(state, view, &name, kit::detail(&markdown, kit::labels("Detail", &pairs), &actions))
}

fn failed_view(state: &mut Value, fault: &Fault) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if fault.key {
        actions.push(view.act("Open Settings", "settings", Value::Null));
    }
    let mut text = fault.text.clone();
    if fault.text == MISSING {
        text = if cfg!(windows) {
            "Install it with Cygwin or MSYS2, so that lpass is in the search path, and try again.".into()
        } else {
            actions.push(view.act("Copy Homebrew Command", "copy", "brew install lastpass-cli"));
            "Install it with Homebrew and try again.".into()
        };
        actions.push(view.act("Open Installation Guide", "open", HELP));
    }
    actions.push(view.act("Try Again", "refresh", Value::Null));
    let title = if fault.text == MISSING { MISSING } else { "The Vault Could Not Be Opened" };
    kit::message(state, view, title, &text, &actions)
}

fn show(payload: &Value, state: &mut Value) -> CoreResult {
    let now = task::run(payload).ok_or("Open the command again")?.snapshot();
    if kit::top(state)["screen"] == "details" {
        return Ok(details_view(state, &now.extra["details"]));
    }
    Ok(match &now.phase {
        Phase::Failed(fault) => failed_view(state, fault),
        _ => list_view(state, &now),
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match kit::step(ctx, op, payload, state, json!({"screen": "list", "q": "", "live": true})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => {
            if task::run(payload).is_none() {
                start(ctx, payload, false)?;
            }
            return show(payload, state);
        }
        Step::Verb(verb, data) => (verb, data),
    };
    let run = task::run(payload).ok_or("Open the command again")?;
    let id = data.as_str().unwrap_or_default();
    let known = {
        let now = run.snapshot();
        kit::list(&now.extra["accounts"]).iter().find(|account| account["id"] == id).cloned().unwrap_or_default()
    };
    let explain = |fault: Fault| fault.text;
    match verb.as_str() {
        "refresh" => {
            start(ctx, payload, true)?;
            show(payload, state)
        }
        "paste-password" | "copy-password" | "reveal" => {
            let mut password = ui::text(&known, "password").to_owned();
            if password.is_empty() {
                let account = Login::read(payload).map_err(explain)?.account(id).await.map_err(explain)?;
                password = ui::text(&account, "password").to_owned();
            }
            if password.is_empty() {
                return Err("This account has no password".into());
            }
            match verb.as_str() {
                "paste-password" => kit::paste(ctx, &password).await,
                "copy-password" => ui::copy_text(ctx, &password, "Password copied").await,
                _ => {
                    run.add("revealed", json!({"id": id, "password": password}));
                    show(payload, state)
                }
            }
        }
        "hide" => {
            run.change(|now| {
                now.extra["revealed"] = Value::Null;
                // With passwords shown by default they are part of the list.
                for account in now.extra["accounts"].as_array_mut().into_iter().flatten().filter(|account| account["id"] == id) {
                    account["password"] = json!("");
                }
            });
            show(payload, state)
        }
        "paste-username" | "copy-username" => {
            let username = ui::text(&known, "username");
            if username.is_empty() {
                return Err("This account has no username".into());
            }
            if verb == "paste-username" { kit::paste(ctx, username).await } else { ui::copy_text(ctx, username, "Username copied").await }
        }
        "details" => {
            let mut account = Login::read(payload).map_err(explain)?.account(id).await.map_err(explain)?;
            if let Some(account) = account.as_object_mut() {
                account.remove("password");
            }
            run.add("details", account);
            kit::push(state, json!({"screen": "details"}));
            show(payload, state)
        }
        _ => show(payload, state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_read_from_lines() {
        let line = |parts: &[&str]| parts.join(&MARK.to_string());
        let output = [
            line(&["12", "Почта 📬", "me<=>x", "https://a.b", "Work\\Mail", " p w "]),
            line(&["13", "Folder", "", "http://group", "", ""]),
            line(&["14", "", "x"]),
            line(&["0", "Shared", "x"]),
            "Warning: something".into(),
            line(&["15", "Note"]),
        ];
        let found = read_accounts(&output.join("\r\n"));
        assert_eq!(found.len(), 2);
        assert_eq!((&found[0]["name"], &found[0]["username"], &found[0]["password"]), (&json!("Почта 📬"), &json!("me<=>x"), &json!(" p w ")));
        assert_eq!(found[1], json!({"id": "15", "name": "Note", "username": "", "url": "", "group": "", "password": ""}));
    }

    #[test]
    fn the_vault_is_synced_when_it_is_due() {
        let day = "86400000";
        assert!(due("0", Some(5), 5) && due(day, None, 5) && due(day, Some(0), 86_400_001) && due("x", Some(1), 1));
        assert!(!due(day, Some(0), 86_400_000));
        assert!(due(day, Some(100), 5), "the clock was set back");
    }

    #[test]
    fn a_password_never_gets_into_a_message() {
        assert_eq!(mask("bad pässword!", "pässword"), format!("bad {HIDDEN}!"));
        assert_eq!(mask("text", ""), "text");
        assert_eq!((seconds(&json!("0")), seconds(&json!("x")), seconds(&json!("1700000000")).len()), (String::new(), String::new(), 16));
    }
}
