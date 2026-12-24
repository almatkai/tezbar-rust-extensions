//! GitHub Codespaces: a list to open and manage them, and a menu with the active ones.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, After, Api, App, Fault, Page, Row, View};
use crate::tray::{self, Menu, Source};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const TOKENS: (&str, &str) = ("Create a Token", "https://github.com/settings/tokens/new?scopes=codespace&description=Tezbar");
const PAGES: usize = 5;
const RECENT: usize = 5;
const SHOWN_ACTIVE: usize = 40;

struct Codespaces {
    preferences: Value,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Client {
    Code,
    Web,
    Ssh,
}

impl Client {
    fn preferred(preferences: &Value) -> Self {
        match text(preferences, "preferredEditor") {
            "web" => Self::Web,
            "ssh" => Self::Ssh,
            _ => Self::Code,
        }
    }

    fn named(name: &str) -> Self {
        Self::preferred(&json!({"preferredEditor": name}))
    }

    fn key(self) -> &'static str {
        match self {
            Self::Code => "vscode",
            Self::Web => "web",
            Self::Ssh => "ssh",
        }
    }
}

fn insiders(preferences: &Value) -> bool {
    kit::ticked(preferences, "useInsiders")
}

/// What opens a codespace: an address, or a command for the terminal.
fn way_in(preferences: &Value, client: Client, name: &str, web: &str) -> String {
    match client {
        Client::Code => {
            let scheme = if insiders(preferences) { "vscode-insiders" } else { "vscode" };
            format!("{scheme}://github.codespaces/connect?name={}&windowId=_blank", enc(name))
        }
        Client::Web => web.to_owned(),
        Client::Ssh => format!("gh codespace ssh -c {name}"),
    }
}

/// Names come from GitHub. Only plain ones may become part of a command.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

async fn launch(ctx: &ExtensionContext, preferences: &Value, client: Client, codespace: &Value) -> Result<(), String> {
    let name = text(codespace, "name");
    if !plain(name) {
        return Err("This codespace has a name that cannot be opened".into());
    }
    let target = way_in(preferences, client, name, text(codespace, "web_url"));
    match client {
        Client::Code => {
            ui::checked(ctx.host("host.shell.open", json!({"target": target})).await?, "Tezbar could not open Visual Studio Code")?;
        }
        Client::Web => {
            ui::open_url(ctx, &target).await?;
        }
        Client::Ssh => {
            ui::copy_text(ctx, &target, "").await?;
        }
    }
    Ok(())
}

/// What the screens show of a codespace.
fn needed(codespace: &Value) -> Value {
    let git = &codespace["git_status"];
    json!({
        "name": codespace["name"], "title": title(codespace), "state": codespace["state"], "web_url": codespace["web_url"],
        "repository": codespace["repository"]["full_name"], "owner": codespace["repository"]["owner"]["login"],
        "machine": codespace["machine"]["display_name"], "cpus": codespace["machine"]["cpus"], "machine_name": codespace["machine"]["name"],
        "last_used_at": codespace["last_used_at"], "pending": codespace["pending_operation"] == true,
        "ref": git["ref"], "ahead": git["ahead"], "dirty": git["has_uncommitted_changes"] == true, "unpushed": git["has_unpushed_changes"] == true,
    })
}

fn title(codespace: &Value) -> String {
    let shown = show(&codespace["display_name"]);
    if shown.is_empty() { show(&codespace["name"]) } else { shown }
}

/// What is lost when the codespace is deleted.
fn losses(codespace: &Value) -> &'static str {
    match (codespace["dirty"] == true, codespace["unpushed"] == true) {
        (true, true) => "It has changes that are not committed and commits that are not pushed. They are lost forever.",
        (true, false) => "It has changes that are not committed. They are lost forever.",
        (false, true) => "It has commits that are not pushed. They are lost forever.",
        (false, false) => "This cannot be undone.",
    }
}

impl Codespaces {
    fn api(&self) -> Result<Api, Fault> {
        let token = kit::setting(&self.preferences, "personalAccessToken", "GitHub token", Some(TOKENS))?;
        Ok(Api::new("https://api.github.com")
            .with("Accept", "application/vnd.github+json")
            .with("X-GitHub-Api-Version", "2022-11-28")
            .signed("Authorization", "Bearer ", &token))
    }

    /// The codespaces, last used first.
    async fn all(&self) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut cut) = (self.api()?, vec![], true);
        for page in 1..=PAGES {
            let body = api.get(&format!("/user/codespaces?per_page=100&page={page}")).await?;
            let part = body["codespaces"].as_array().ok_or("GitHub answered without codespaces")?;
            rows.extend(part.iter().map(needed));
            if part.len() < 100 {
                cut = false;
                break;
            }
        }
        rows.sort_by(|a, b| text(b, "last_used_at").cmp(text(a, "last_used_at")));
        Ok((rows, cut))
    }

    fn row(&self, codespace: &Value, view: &mut View, again: &str) -> Value {
        let (name, title, state) = (text(codespace, "name"), text(codespace, "title"), text(codespace, "state"));
        let first = Client::preferred(&self.preferences);
        let mut clients = vec![Client::Code, Client::Web, Client::Ssh];
        clients.sort_by_key(|c| *c != first);
        let mut actions: Vec<String> = clients
            .into_iter()
            .map(|client| {
                let label = match client {
                    Client::Code if insiders(&self.preferences) => "Open in Visual Studio Code Insiders",
                    Client::Code => "Open in Visual Studio Code",
                    Client::Web => "Open in Browser",
                    Client::Ssh => "Copy SSH Command",
                };
                view.action(label, "launch", json!({"client": client.key(), "codespace": codespace}))
            })
            .collect();
        // GitHub refuses changes while another one is under way.
        if codespace["pending"] != true {
            if state == "Available" {
                actions.push(view.action("Stop Codespace", "stop", codespace.clone()));
            }
            actions.push(view.action("Rename Codespace", "push", json!({"name": "rename", "codespace": codespace})));
            actions.push(view.action("Change Machine", "push", json!({"name": "machines", "codespace": codespace})));
        }
        actions.push(copy(view, "Copy Name", name, "Name copied"));
        actions.push(again.to_owned());
        if codespace["pending"] != true {
            actions.push(danger(view, "Delete Codespace", "delete", codespace.clone()));
        }
        let subtitle = [show(&codespace["repository"]), show(&codespace["ref"])].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" • ");
        let ahead = codespace["ahead"].as_u64().filter(|n| *n > 0).map(|n| format!("{n} ahead")).unwrap_or_default();
        let used = stamp(text(codespace, "last_used_at"));
        let status = match state {
            _ if codespace["pending"] == true => tag("Changing", "yellow"),
            "Available" => tag("Active", "green"),
            "Shutdown" => note(if used.is_empty() { used } else { format!("Last used {used}") }),
            other => tag(split(other), "yellow"),
        };
        let accessories = vec![
            note(ahead),
            note(if codespace["dirty"] == true { "Uncommitted changes" } else { "" }),
            note(codespace["cpus"].as_u64().map(|n| format!("{n} cores")).unwrap_or_default()),
            status,
        ];
        let color = if state == "Available" { "green" } else { "blue" };
        Row { id: name, title, subtitle: &subtitle, icon: icon("code", color), accessories, actions, ..Row::default() }.build()
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let (again, order) = (refresh(view), text(screen, "order"));
        let create = view.action("Create Codespace", "open", "https://github.com/codespaces/new");
        let group = |c: &Value| match order {
            "repo" => show(&c["repository"]),
            "owner" => show(&c["owner"]),
            "compute" => show(&c["machine"]),
            _ => String::new(),
        };
        let mut sorted: Vec<&Value> = array(&screen["rows"]).iter().collect();
        // The sort is stable, so the last used one stays first in its group.
        sorted.sort_by_key(|c| group(c).to_lowercase());
        let window = kit::window(screen, sorted, |c| ["title", "name", "repository", "ref", "state", "machine"].map(|f| text(c, f)).join(" "));
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        for codespace in &window.rows {
            let (title, row) = (group(codespace), self.row(codespace, view, &again));
            match groups.last_mut().filter(|(last, _)| *last == title) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((title, vec![row])),
            }
        }
        let mut children: Vec<Value> = match order {
            "repo" | "owner" | "compute" => {
                groups.into_iter().map(|(title, rows)| kit::section(if title.is_empty() { "Unknown" } else { &title }, rows.len(), rows)).collect()
            }
            _ => groups.into_iter().flat_map(|(_, rows)| rows).collect(),
        };
        if children.is_empty() {
            children.push(window.nothing("No Codespaces", "Codespaces of your GitHub account appear here.", &[create, again]));
        }
        let options = [("date", "Last Used"), ("repo", "By Repository"), ("owner", "By Owner"), ("compute", "By Machine")];
        let dropdown = kit::choice(view, "Order", "order", if order.is_empty() { "date" } else { order }, "set", &options);
        Page::new("Codespaces", window.list("Search codespaces", children, json!({"searchBarAccessory": dropdown})))
    }

    fn draw_machines(screen: &Value, view: &mut View) -> Page {
        let (again, codespace) = (refresh(view), &screen["codespace"]);
        let window = kit::window(screen, array(&screen["rows"]), |m| format!("{} {}", text(m, "display_name"), text(m, "name")));
        let mut rows = vec![];
        for machine in &window.rows {
            let (name, title) = (text(machine, "name"), text(machine, "display_name"));
            let current = codespace["machine_name"] == *name;
            let mut actions = vec![again.clone()];
            if !current {
                actions.insert(0, view.action("Use This Machine", "machine", json!({"name": name, "title": title})));
            }
            let accessories = vec![if current { tag("Current", "green") } else { Value::Null }];
            rows.push(Row { id: name, title, icon: icon("computer-chip", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Other Machines", "GitHub offers no machines for this codespace.", &[again]));
        }
        Page::new(format!("Machine of {}", text(codespace, "title")), window.list("Search machines", rows, json!({})))
    }

    fn draw_rename(screen: &Value, view: &mut View) -> Page {
        let title = &screen["codespace"]["title"];
        let fields = vec![kit::field("TextField", "name", "Name", screen, title.clone(), json!({"required": true, "info": "At most 48 characters"}))];
        let actions = vec![view.submit("Rename Codespace", "rename", Value::Null)];
        Page::new("Rename Codespace", kit::form(fields, actions))
    }
}

/// `ShuttingDown` as `Shutting down`.
fn split(state: &str) -> String {
    let mut out = String::new();
    for c in state.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

impl App for Codespaces {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "list"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "list" => {
                let (rows, cut) = self.all().await?;
                (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
            }
            "machines" => {
                let path = format!("/user/codespaces/{}/machines", kit::part(text(&screen["codespace"], "name"))?);
                screen["rows"] = json!(array(&self.api()?.get(&path).await?["machines"]));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "machines" => Self::draw_machines(screen, view),
            "rename" => Self::draw_rename(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let path = |codespace: &Value| kit::part(text(codespace, "name")).map(|name| format!("/user/codespaces/{name}"));
        let done = match verb {
            "launch" => {
                let client = Client::named(text(&data, "client"));
                launch(ctx, &self.preferences, client, &data["codespace"]).await?;
                return Ok(match client {
                    Client::Ssh => After::Said("SSH Command Copied".into(), "Run it in a terminal that has the GitHub CLI".into()),
                    _ => After::Stay,
                });
            }
            "stop" => {
                let title = text(&data, "title");
                if !kit::confirm(ctx, &format!("Stop {title}?"), "Programs that run in it end. Files are kept.", "Stop").await? {
                    return Ok(After::Stay);
                }
                self.api()?.write(Method::POST, &format!("{}/stop", path(&data)?), Body::Empty).await?;
                After::Changed("Codespace Stopped".into(), title.into())
            }
            "delete" => {
                let title = text(&data, "title");
                if !kit::confirm(ctx, &format!("Delete {title}?"), losses(&data), "Delete").await? {
                    return Ok(After::Stay);
                }
                self.api()?.write(Method::DELETE, &path(&data)?, Body::Empty).await?;
                After::Changed("Codespace Deleted".into(), title.into())
            }
            "rename" => {
                let name = text(&payload["formValues"], "name").trim().to_owned();
                if name.is_empty() || name.chars().count() > 48 {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name of at most 48 characters".into())]));
                }
                kit::typed(screen, payload);
                self.api()?.write(Method::PATCH, &path(&screen["codespace"])?, Body::Json(json!({"display_name": name}))).await?;
                After::Done("Codespace Renamed".into(), name)
            }
            "machine" => {
                let codespace = &screen["codespace"];
                let (title, machine) = (text(codespace, "title"), text(&data, "title"));
                let about = format!("It will run on {machine}. A larger machine costs more, and the change can take a few minutes.");
                if !kit::confirm(ctx, &format!("Change the machine of {title}?"), &about, "Change").await? {
                    return Ok(After::Stay);
                }
                self.api()?.write(Method::PATCH, &path(codespace)?, Body::Json(json!({"machine": data["name"]}))).await?;
                After::Done("Machine Changed".into(), machine.into())
            }
            _ => return Ok(After::Redraw),
        };
        tray::wake();
        Ok(done)
    }
}

/// The menu with active and recent codespaces.
pub struct Active;

impl Source for Active {
    const KEY: &'static str = "active-codespaces";
    const NAME: &'static str = "Codespaces";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(_ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let app = Codespaces { preferences: preferences.clone() };
        let (rows, _) = app.all().await.map_err(|fault| fault.message)?;
        let is = |state: &'static str| rows.iter().filter(move |c| c["state"] == state);
        let count = is("Available").count();
        let mut menu = Menu::named("Active Codespaces");
        if count > 0 {
            menu.title = format!("{count} active");
        }
        if Client::preferred(preferences) == Client::Ssh {
            menu.label("A click copies the SSH command");
        }
        let entry = |menu: &mut Menu, c: &Value| {
            let title = format!("{} • {}", text(c, "title"), text(c, "repository"));
            menu.action(&title, json!({"open": {"name": c["name"], "web_url": c["web_url"]}}));
        };
        menu.label(if count > 0 { "Active" } else { "No active codespaces" });
        is("Available").take(SHOWN_ACTIVE).for_each(|c| entry(&mut menu, c));
        if count > SHOWN_ACTIVE {
            menu.label(&format!("And {} more", count - SHOWN_ACTIVE));
        }
        if is("Shutdown").next().is_some() {
            menu.label("Recent");
            is("Shutdown").take(RECENT).for_each(|c| entry(&mut menu, c));
        }
        menu.separator();
        menu.command("All Codespaces", "open-codespace");
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        launch(ctx, preferences, Client::preferred(preferences), &data["open"]).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Codespaces { preferences: payload["preferences"].clone() };
    if command == Active::KEY {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        app.api().map_err(|fault| fault.message)?;
        return tray::enable::<Active>(ctx, &app.preferences).await;
    }
    if op == "extension:run-command" {
        tray::learn(ctx, &app.preferences).await;
    }
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_client_has_its_way_in() {
        let code = |preferences: Value| way_in(&preferences, Client::Code, "a-b1", "");
        assert_eq!(code(json!({})), "vscode://github.codespaces/connect?name=a-b1&windowId=_blank");
        assert!(code(json!({"useInsiders": true})).starts_with("vscode-insiders://"));
        assert_eq!(way_in(&Value::Null, Client::Ssh, "a-b1", ""), "gh codespace ssh -c a-b1");
        assert_eq!(way_in(&Value::Null, Client::Web, "a", "https://a.github.dev"), "https://a.github.dev");
        for client in [Client::Code, Client::Web, Client::Ssh] {
            assert_eq!(Client::named(client.key()), client);
        }
        assert_eq!(Client::named(""), Client::Code);
    }

    #[test]
    fn a_name_cannot_smuggle_a_command() {
        assert!(plain("fuzzy-space_1x"));
        for bad in ["", "a b", "a;rm", "a$(x)", "имя", "a\nb"] {
            assert!(!plain(bad), "{bad}");
        }
    }

    #[test]
    fn states_and_losses_read_well() {
        assert_eq!((split("ShuttingDown"), split("Starting"), split("")), ("Shutting down".into(), "Starting".into(), String::new()));
        let codespace = needed(&json!({"name": "n", "display_name": "", "git_status": {"has_uncommitted_changes": true, "has_unpushed_changes": true}}));
        assert_eq!(codespace["title"], "n");
        assert!(losses(&codespace).contains("not pushed") && losses(&codespace).contains("not committed"));
        assert_eq!(losses(&needed(&Value::Null)), "This cannot be undone.");
    }
}
