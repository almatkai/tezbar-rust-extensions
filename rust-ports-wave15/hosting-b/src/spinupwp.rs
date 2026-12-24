//! SpinupWP: servers, WordPress sites and events, for one or several accounts.
use crate::{
    kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View},
    secrets,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const HOME: &str = "https://spinupwp.app";
const SETTINGS: &str = "https://spinupwp.app/settings";
const PAGES: usize = 30;
/// The history is long; the latest five pages are enough.
const EVENT_PAGES: usize = 5;
const STORE: &str = "accounts";

/// Action, address below the server, and whether the server needs its own database for it.
const SERVICES: [(&str, &str, bool); 4] = [
    ("Restart Nginx", "services/nginx/restart", false),
    ("Restart Redis", "services/redis/restart", false),
    ("Restart PHP-FPM", "services/php/restart", false),
    ("Restart MySQL", "services/mysql/restart", true),
];

struct SpinupWp {
    preferences: Value,
    command: String,
}

/// The account in use: the chosen one, or the first.
fn active(saved: &Value) -> Option<&Value> {
    let accounts = array(&saved["accounts"]);
    accounts.iter().find(|a| a["id"].is_string() && a["id"] == saved["active"]).or(accounts.first())
}

/// The accounts without their tokens, for a screen.
fn shown(saved: &Value) -> Value {
    let accounts = array(&saved["accounts"]).iter().map(|a| json!({"id": a["id"], "name": a["name"]})).collect::<Vec<_>>();
    json!({"list": accounts, "active": active(saved).map(|a| a["id"].clone())})
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|_| "This computer could not make a random number")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn save_account(saved: &mut Value, id: &str, name: &str, token: &str, fresh: String) -> Result<(), String> {
    if !saved["accounts"].is_array() {
        saved["accounts"] = json!([]);
    }
    let first = active(saved).is_none();
    let Some(accounts) = saved["accounts"].as_array_mut() else {
        return Err("The saved accounts are damaged".into());
    };
    if id.is_empty() {
        accounts.push(json!({"id": fresh, "name": name, "token": token}));
        if first {
            saved["active"] = json!(fresh);
        }
        return Ok(());
    }
    let account = accounts.iter_mut().find(|a| a["id"] == id).ok_or("This account is no longer saved")?;
    account["name"] = json!(name);
    if !token.is_empty() {
        account["token"] = json!(token);
    }
    Ok(())
}

fn drop_account(saved: &mut Value, id: &str) {
    if let Some(accounts) = saved["accounts"].as_array_mut() {
        accounts.retain(|a| a["id"] != id);
    }
    saved["active"] = active(saved).map(|a| a["id"].clone()).unwrap_or_default();
}

fn duration(event: &Value) -> String {
    let (Some(start), Some(end)) = (kit::when(text(event, "started_at")), kit::when(text(event, "finished_at"))) else {
        return String::new();
    };
    match (end - start).num_milliseconds() {
        ms if ms < 0 => String::new(),
        ms if ms < 1000 => format!("{ms} ms"),
        ms if ms < 60_000 => format!("{} s", ms / 1000),
        ms => format!("{} min", ms / 60_000),
    }
}

fn gigabytes(bytes: &Value) -> String {
    bytes.as_f64().map_or_else(String::new, |b| format!("{:.1} GB", b / 1_073_741_824.0))
}

fn updates(site: &Value) -> u64 {
    let count = |name: &str| site[name].as_u64().unwrap_or(0);
    u64::from(site["wp_core_update"] == true).saturating_add(count("wp_theme_updates")).saturating_add(count("wp_plugin_updates"))
}

/// Shows the account choice when there is one to make.
fn account_choice(view: &mut View, accounts: &Value) -> Value {
    let list = array(&accounts["list"]);
    if list.len() < 2 {
        return Value::Null;
    }
    let options: Vec<(&str, &str)> = list.iter().map(|a| (text(a, "id"), text(a, "name"))).collect();
    kit::choice(view, "Account", "account", text(accounts, "active"), "account", &options)
}

impl SpinupWp {
    async fn api(&self, saved: &Value) -> Result<Api, Fault> {
        let token = match active(saved) {
            Some(account) => text(account, "token").to_owned(),
            None => {
                let why = "Add an account with the command Manage Accounts, or enter an API token in the extension settings.";
                let token = text(&self.preferences, "apiToken").trim();
                if token.is_empty() || !kit::sendable(token) {
                    return Err(Fault::setup("API Token Needed", why, Some(("Get an API Token", SETTINGS))));
                }
                token.to_owned()
            }
        };
        Ok(Api { base: "https://api.spinupwp.app/v1".into(), authorization: format!("Bearer {token}"), own: false })
    }

    fn draw_servers(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let row = |server: &&Value| {
            let (id, name, address) = (kit::id(&server["id"]), text(server, "name"), text(server, "ip_address"));
            let (status, link) = (text(server, "status"), text(server, "connection_status"));
            let (symbol, color) = match (status, link) {
                ("provisioning", _) => ("clock", "yellow"),
                ("failed", _) => ("x-mark-circle", "red"),
                (_, "disconnected") => ("wifi-disabled", "red"),
                _ => ("check-circle", "green"),
            };
            let database = text(&server["database"], "server");
            let mut actions = vec![view.action("Open in SpinupWP", "open", format!("{HOME}/servers/{id}")), copy(view, "Copy IP Address", address, "IP address copied")];
            // A server that is not ready refuses all of these.
            if status == "provisioned" && link == "connected" {
                for (title, path, own_database) in SERVICES {
                    if !own_database || !database.is_empty() {
                        let about = format!("Sites on {name} may not answer for a moment.");
                        actions.push(view.action(title, "run", json!({"title": title, "path": format!("/servers/{id}/{path}"), "on": name, "about": about})));
                    }
                }
                let about = format!("All sites on {name} are unavailable until it has started again.");
                actions.push(danger(view, "Reboot Server", "run", json!({"title": "Reboot Server", "path": format!("/servers/{id}/reboot"), "on": name, "about": about})));
            }
            actions.extend_from_slice(common);
            let reboot = if server["reboot_required"] == true { tag("Reboot needed", "orange") } else { Value::Null };
            let mut item = Row { id: &id, title: name, icon: icon(symbol, color), accessories: vec![reboot], actions, ..Row::default() }.build();
            let disk = &server["disk_space"];
            let (used, total) = (gigabytes(&disk["used"]), gigabytes(&disk["total"]));
            aside(
                &mut item,
                "",
                &[
                    ("IP Address", address.into()),
                    ("Provider", show(&server["provider_name"])),
                    ("Region", show(&server["region"])),
                    ("Size", show(&server["size"])),
                    ("Ubuntu", show(&server["ubuntu_version"])),
                    ("Database", database.into()),
                    ("Disk Used", if total.is_empty() { total } else { format!("{used} of {total}") }),
                    ("Status", kit::words(status)),
                    ("Connection", kit::words(link)),
                ],
            );
            item
        };
        rows.iter().map(row).collect()
    }

    fn draw_sites(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let row = |site: &&Value| {
            let (id, domain, status) = (kit::id(&site["id"]), text(site, "domain"), text(site, "status"));
            let (symbol, color) = match status {
                "deploying" => ("clock", "yellow"),
                "failed" => ("x-mark-circle", "red"),
                _ => ("check-circle", "green"),
            };
            let (cached, branch) = (site["page_cache"]["enabled"] == true, text(&site["git"], "branch"));
            let mut actions = vec![
                view.action("Open Site", "open", format!("https://{domain}")),
                view.action("Open in SpinupWP", "open", format!("{HOME}/sites/{id}")),
                copy(view, "Copy Domain", domain, "Domain copied"),
            ];
            if status == "deployed" {
                // An empty cache fills itself again, so there is nothing to ask.
                for (title, path, offered) in [("Purge Page Cache", "page-cache/purge", cached), ("Purge Object Cache", "object-cache/purge", site["is_wordpress"] == true)] {
                    if offered {
                        actions.push(view.action(title, "run", json!({"title": title, "path": format!("/sites/{id}/{path}"), "on": domain})));
                    }
                }
                let about = format!("Owners and permissions of all files of {domain} are set back to the defaults of SpinupWP.");
                actions.push(view.action("Correct File Permissions", "run", json!({"title": "Correct File Permissions", "path": format!("/sites/{id}/file-permissions/correct"), "on": domain, "about": about})));
                if !branch.is_empty() {
                    let about = format!("The branch {branch} goes live on {domain}.");
                    actions.push(view.action("Run Git Deployment", "run", json!({"title": "Run Git Deployment", "path": format!("/sites/{id}/git/deploy"), "on": domain, "about": about})));
                }
            }
            actions.extend_from_slice(common);
            actions.push(danger(view, "Delete Site", "push", json!({"name": "delete", "id": id, "domain": domain})));
            let login = if site["basic_auth"]["enabled"] == true { "Password" } else { "" };
            let count = updates(site);
            let accessories = vec![
                note(if site["https"]["enabled"] == true { "HTTPS" } else { "" }),
                note(if cached { "Cached" } else { "" }),
                note(login),
                note(branch),
                if count > 0 { tag(format!("{count} update{}", if count == 1 { "" } else { "s" }), "orange") } else { Value::Null },
            ];
            let subtitle = format!("PHP {}", show(&site["php_version"]));
            Row { id: &id, title: domain, subtitle: &subtitle, icon: icon(symbol, color), accessories, actions, ..Row::default() }.build()
        };
        rows.iter().map(row).collect()
    }

    fn draw_events(rows: &[&Value], view: &mut View, common: &[String]) -> Vec<Value> {
        let row = |event: &&Value| {
            let id = kit::id(&event["id"]);
            let status = text(event, "status");
            let (symbol, color) = match status {
                "deployed" => ("check-circle", "green"),
                "failed" => ("x-mark-circle", "red"),
                "queued" => ("circle", "orange"),
                _ => ("clock", "yellow"),
            };
            let mut actions = vec![];
            if !text(event, "output").trim().is_empty() {
                actions.push(view.action("Show Output", "push", json!({"name": "output", "title": event["name"], "output": ui::bounded(text(event, "output"), 100_000)})));
            }
            actions.push(copy(view, "Copy Event Name", text(event, "name"), "Event name copied"));
            actions.extend_from_slice(common);
            let accessories = vec![note(duration(event)), note(kit::stamp(text(event, "created_at"))), tag(kit::words(status), color)];
            Row { id: &id, title: text(event, "name"), subtitle: text(event, "initiated_by"), icon: icon(symbol, color), accessories, actions, ..Row::default() }.build()
        };
        rows.iter().map(row).collect()
    }

    fn draw_accounts(rows: &[&Value], current: &str, view: &mut View, common: &[String]) -> Vec<Value> {
        let row = |account: &&Value| {
            let (id, name) = (text(account, "id"), text(account, "name"));
            let used = id == current;
            let mut actions = vec![];
            if !used {
                actions.push(view.action("Use This Account", "use", id));
            }
            actions.push(view.action("Edit Account", "push", json!({"name": "account", "id": id, "title": name})));
            actions.extend_from_slice(common);
            actions.push(danger(view, "Delete Account", "forget", json!({"id": id, "name": name})));
            Row { id, title: name, icon: icon("person", "blue"), accessories: vec![if used { tag("In use", "green") } else { Value::Null }], actions, ..Row::default() }.build()
        };
        rows.iter().map(row).collect()
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let (title, empty, hint) = match self.command.as_str() {
            "spinupwp-servers" => ("Servers", "No Servers", "Servers of your SpinupWP account appear here."),
            "spinupwp-sites" => ("Sites", "No Sites", "Sites of your SpinupWP account appear here."),
            "spinupwp-events" => ("Events", "No Events", "What SpinupWP does on your servers appears here."),
            _ => ("Accounts", "No Accounts", "Add an account with an API token from the SpinupWP settings."),
        };
        let accounts = &screen["accounts"];
        let mut common = vec![];
        let rows = if title == "Accounts" {
            common.push(view.action("Add Account", "push", json!({"name": "account"})));
            kit::key(view, "n");
            common.push(view.action("Open SpinupWP Settings", "open", SETTINGS));
            array(&accounts["list"])
        } else {
            common.push(view.action("Open SpinupWP", "open", HOME));
            array(&screen["rows"])
        };
        common.push(refresh(view));
        let window = kit::window(screen, rows, |r| {
            ["name", "domain", "ip_address", "provider_name", "region", "status", "php_version", "initiated_by"].map(|n| text(r, n)).join(" ")
        });
        let mut items = match title {
            "Servers" => Self::draw_servers(&window.rows, view, &common),
            "Sites" => Self::draw_sites(&window.rows, view, &common),
            "Events" => Self::draw_events(&window.rows, view, &common),
            _ => Self::draw_accounts(&window.rows, text(accounts, "active"), view, &common),
        };
        let any = !items.is_empty();
        if !any {
            items.push(window.nothing(empty, hint, &common));
        }
        let mut extra = json!({"isShowingDetail": any && title == "Servers"});
        let choice = if title == "Accounts" { Value::Null } else { account_choice(view, accounts) };
        if !choice.is_null() {
            extra["searchBarAccessory"] = choice;
        }
        Page::new(title, window.list(&format!("Search {}", title.to_lowercase()), items, extra))
    }

    fn draw_account(screen: &Value, view: &mut View) -> Page {
        let known = !text(screen, "id").is_empty();
        let title = if known { "Edit Account" } else { "Add Account" };
        let token = json!({"required": !known, "placeholder": if known { "Leave empty to keep the saved token" } else { "" }});
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(text(screen, "title")), json!({"required": true, "placeholder": "Agency"})),
            kit::field("PasswordField", "token", "API Token", screen, json!(""), token),
            kit::describe("", "SpinupWP makes API tokens in its account settings. The token is stored encrypted for your user on this computer."),
        ];
        let actions = vec![view.submit(title, "save", Value::Null), view.action("Open SpinupWP Settings", "open", SETTINGS)];
        Page::new(title, kit::form(fields, actions))
    }

    fn draw_delete(screen: &Value, view: &mut View) -> Page {
        let domain = text(screen, "domain");
        let fields = vec![
            kit::describe("Delete a Site", &format!("{domain} and its files are removed from the server. This cannot be undone.")),
            kit::field("Checkbox", "database", "Database", screen, json!(false), json!({"label": "Delete the database too"})),
            kit::field("Checkbox", "backups", "Backups", screen, json!(false), json!({"label": "Delete the backups too"})),
            kit::field("TextField", "domain", "Type the Domain to Confirm", screen, json!(""), json!({"placeholder": domain, "required": true})),
        ];
        let id = view.submit("Delete Site", "delete", Value::Null);
        if let Some(action) = view.actions.last_mut() {
            action["style"] = json!("destructive");
        }
        Page::new("Delete Site", kit::form(fields, vec![id]))
    }

    async fn delete_site(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (form, domain, id) = (&payload["formValues"], text(screen, "domain").to_owned(), text(screen, "id").to_owned());
        if text(form, "domain").trim() != domain {
            return Err(kit::invalid(screen, payload, &[("domain", format!("Type {domain} to confirm"))]));
        }
        let (database, backups) = (kit::ticked(form, "database"), kit::ticked(form, "backups"));
        kit::typed(screen, payload);
        let mut query = vec![];
        let mut about = "The site and its files are removed from the server".to_owned();
        for (wanted, part, words) in [(database, "delete_database=true", ", with its database"), (backups, "delete_backups=true", ", with its backups")] {
            if wanted {
                query.push(part);
                about.push_str(words);
            }
        }
        about.push_str(". This cannot be undone.");
        if !kit::confirm(ctx, &format!("Delete {domain}?"), &about, "Delete Site").await? {
            return Ok(After::Stay);
        }
        let mark = if query.is_empty() { "" } else { "?" };
        let path = format!("/sites/{}{mark}{}", kit::part(&id)?, query.join("&"));
        self.api(&secrets::load(ctx, STORE).await?).await?.write(Method::DELETE, &path, Body::Empty).await?;
        Ok(After::Done("Deletion Started".into(), domain))
    }
}

impl App for SpinupWp {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "name") != "list" {
            return Ok(());
        }
        let saved = secrets::load(ctx, STORE).await?;
        screen["accounts"] = shown(&saved);
        let (path, query, most) = match self.command.as_str() {
            "spinupwp-servers" => ("/servers", "", PAGES),
            "spinupwp-sites" => ("/sites", "", PAGES),
            "spinupwp-events" => ("/events", "limit=50", EVENT_PAGES),
            _ => return Ok(()),
        };
        let (mut rows, cut) = self.api(&saved).await?.pages(path, query, most).await?;
        // New events move the older ones to the next page while the pages are read.
        let mut seen = HashSet::new();
        rows.retain(|r| seen.insert(kit::id(&r["id"])));
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "account" => Self::draw_account(screen, view),
            "delete" => Self::draw_delete(screen, view),
            "output" => {
                let output = text(screen, "output");
                let actions = vec![copy(view, "Copy Output", output, "Output copied")];
                Page::new(text(screen, "title"), kit::detail(&kit::code(output, 100_000), &[], actions))
            }
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "run" => {
                let (title, on, about) = (text(&data, "title"), text(&data, "on"), text(&data, "about"));
                if !about.is_empty() && !kit::confirm(ctx, &format!("{title}: {on}?"), about, title).await? {
                    return Ok(After::Stay);
                }
                let api = self.api(&secrets::load(ctx, STORE).await?).await?;
                api.write(Method::POST, text(&data, "path"), Body::Empty).await?;
                Ok(After::Said(format!("{title}: Started"), on.into()))
            }
            "delete" => self.delete_site(ctx, payload, screen).await,
            "account" | "use" => {
                let chosen = data.as_str().or(payload["formValues"]["value"].as_str()).unwrap_or_default().to_owned();
                if !chosen.is_empty() {
                    let id = chosen.clone();
                    let change = move |saved: &mut Value| {
                        saved["active"] = json!(id);
                        Ok(())
                    };
                    secrets::update(ctx, STORE, change).await?;
                }
                Ok(if verb == "use" { After::Changed("Account Changed".into(), String::new()) } else { After::Reload })
            }
            "save" => {
                let form = &payload["formValues"];
                let (id, name, token) = (text(screen, "id").to_owned(), text(form, "name").trim().to_owned(), text(form, "token").trim().to_owned());
                let mut errors = vec![];
                if name.is_empty() {
                    errors.push(("name", "Enter a name".to_owned()));
                }
                if (id.is_empty() && token.is_empty()) || !kit::sendable(&token) {
                    errors.push(("token", "Enter the API token from SpinupWP".into()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let (fresh, said) = (new_id()?, name.clone());
                secrets::update(ctx, STORE, move |saved| save_account(saved, &id, &name, &token, fresh)).await?;
                Ok(After::Done("Account Saved".into(), said))
            }
            "forget" => {
                let (id, name) = (text(&data, "id").to_owned(), text(&data, "name"));
                if !kit::confirm(ctx, &format!("Delete the account {name}?"), "Only the token saved on this computer is deleted. Nothing changes at SpinupWP.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let change = move |saved: &mut Value| {
                    drop_account(saved, &id);
                    Ok(())
                };
                secrets::update(ctx, STORE, change).await?;
                Ok(After::Changed("Account Deleted".into(), name.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "spinupwp-dashboard" {
        // The app also calls the command when it ends the session; that must not act a second time.
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, HOME).await?;
        return Ok(sdk::no_view("Opened SpinupWP"));
    }
    let app = SpinupWp { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_keep_one_in_use() {
        let mut saved = json!({});
        assert!(active(&saved).is_none());
        for (name, id) in [("Один", "1"), ("Two", "2")] {
            save_account(&mut saved, "", name, "t0ken", id.into()).unwrap();
        }
        assert_eq!(active(&saved).unwrap()["id"], "1");
        save_account(&mut saved, "2", "Deux", "", String::new()).unwrap();
        assert_eq!(saved["accounts"][1], json!({"id": "2", "name": "Deux", "token": "t0ken"}));
        assert!(save_account(&mut saved, "9", "x", "y", String::new()).is_err());
        assert!(!shown(&saved).to_string().contains("t0ken"));
        drop_account(&mut saved, "1");
        assert_eq!(saved["active"], "2");
        drop_account(&mut saved, "2");
        assert!(active(&saved).is_none() && saved["active"].is_null());
        // A choice that no longer exists falls back to the first account.
        assert_eq!(active(&json!({"active": "x", "accounts": [{"id": "7"}]})).unwrap()["id"], "7");
    }

    #[test]
    fn events_and_sites_are_summed_up() {
        let event = |a: &str, b: &str| duration(&json!({"started_at": a, "finished_at": b}));
        assert_eq!(event("2026-01-01T00:00:00Z", "2026-01-01T00:00:42Z"), "42 s");
        assert_eq!(event("2026-01-01T00:00:00Z", "2026-01-01T00:03:42Z"), "3 min");
        assert_eq!((event("2026-01-01T00:00:01Z", "2026-01-01T00:00:00Z"), event("", "x")), (String::new(), String::new()));
        assert_eq!(updates(&json!({"wp_core_update": true, "wp_theme_updates": 2, "wp_plugin_updates": null})), 3);
        assert_eq!((gigabytes(&json!(1_610_612_736u64)), gigabytes(&Value::Null)), ("1.5 GB".into(), String::new()));
    }

    #[test]
    fn ids_are_random() {
        assert_ne!(new_id().unwrap(), new_id().unwrap());
    }
}
