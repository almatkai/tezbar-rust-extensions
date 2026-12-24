//! Hetzner Cloud: saved projects and the servers of the default one.
//!
//! A power action is accepted long before the server follows. The list watches such a server for
//! a while and says so if nothing happened.
use crate::{
    kit::{self, array, aside, copy, danger, icon, show, tag, text, After, App, Fault, Page, Row, View},
    secret,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "projects";
const API: &str = "https://api.hetzner.cloud/v1";
const CONSOLE: &str = "https://console.hetzner.cloud/projects";
const POLL: u64 = 3000;
/// How long a server may take to follow, in seconds.
const PATIENCE: i64 = 90;

struct Power {
    verb: &'static str,
    title: &'static str,
    doing: &'static str,
    /// The status that proves it; empty if only the action itself can tell.
    want: &'static str,
    about: &'static str,
}

const POWER: [Power; 4] = [
    Power { verb: "poweron", title: "Power On", doing: "Powering On", want: "running", about: "" },
    Power { verb: "reboot", title: "Reboot", doing: "Rebooting", want: "", about: "The operating system is asked to restart. Running services are interrupted." },
    Power { verb: "shutdown", title: "Shut Down", doing: "Shutting Down", want: "off", about: "The operating system is asked to shut down." },
    Power { verb: "poweroff", title: "Power Off", doing: "Powering Off", want: "off", about: "This cuts the power. Data that is not saved on the server is lost." },
];

fn fitting(status: &str) -> impl Iterator<Item = &'static Power> + '_ {
    POWER.iter().filter(move |p| match status {
        "running" => p.verb != "poweron",
        "off" => p.verb == "poweron",
        _ => true,
    })
}

fn said(body: &Value) -> String {
    show(&body["error"]["message"])
}

fn refused(mut fault: Fault) -> Fault {
    if fault.settings {
        fault = Fault::titled("Token Refused", "Hetzner refused the API token of this project. Edit the project and enter a valid one.");
    }
    fault
}

async fn get(token: &str, path: &str) -> Result<Value, Fault> {
    let reply = kit::read(|| web::Request::get(format!("{API}/{path}")).bearer(token)).await?;
    Ok(kit::accepted(reply, said).map_err(refused)?.json()?)
}

async fn projects(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(array(&sdk::read_store(ctx, STORE).await?["list"]).to_vec())
}

fn token(project: &Value) -> Result<String, Fault> {
    secret::recall(project).ok_or_else(|| Fault::titled("Token Unreadable", "The saved token cannot be read on this account. Edit the project and enter it again."))
}

fn writable(project: &Value) -> bool {
    project["permission"] == "readWrite"
}

/// The first project, or the only one left, is the default.
fn one_default(list: &mut [Value], wanted: Option<&Value>) {
    let chosen = wanted
        .and_then(|id| list.iter().position(|p| p["projectId"] == *id))
        .or_else(|| list.iter().position(|p| p["selected"] == true))
        .unwrap_or(0);
    for (index, project) in list.iter_mut().enumerate() {
        project["selected"] = json!(index == chosen);
    }
}

/// The monthly price where the server is.
fn price(server: &Value) -> String {
    let place = &place(server)["name"];
    let prices = array(&server["server_type"]["prices"]);
    let gross = prices.iter().find(|p| p["location"] == *place).map(|p| &p["price_monthly"]["gross"]);
    let amount = gross.and_then(|g| g.as_f64().or_else(|| g.as_str()?.parse().ok()));
    amount.map(|a| format!("{a:.2} per month")).unwrap_or_default()
}

/// Newer answers have the location at the server itself.
fn place(server: &Value) -> &Value {
    if server["location"].is_object() { &server["location"] } else { &server["datacenter"]["location"] }
}

/// What became of a watched server: `None` while still waiting, otherwise a problem or "".
fn outcome(watch: &Value, status: &str, action: &Value, now: i64) -> Option<String> {
    let title = text(watch, "title");
    if action["status"] == "error" {
        let why = show(&action["error"]["message"]);
        return Some(if why.is_empty() { format!("{title} failed") } else { format!("{title} failed: {why}") });
    }
    let want = text(watch, "want");
    let done = if want.is_empty() { action["status"] == "success" } else { status == want };
    if done {
        return Some(String::new());
    }
    (now >= watch["until"].as_i64().unwrap_or(0)).then(|| format!("{title} not confirmed"))
}

struct Hetzner {
    command: String,
}

impl Hetzner {
    async fn load_servers(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = projects(ctx).await?;
        screen["any"] = json!(!saved.is_empty());
        let Some(project) = saved.iter().find(|p| p["selected"] == true) else {
            screen["project"] = Value::Null;
            screen["rows"] = json!([]);
            return Ok(());
        };
        if screen["project"]["projectId"] != project["projectId"] {
            screen["watch"] = json!({});
        }
        screen["project"] = secret::without(project);
        let token = token(project)?;
        let mut rows = vec![];
        let mut page = 1;
        while page > 0 && page <= 20 {
            let data = get(&token, &format!("servers?sort=created%3Adesc&per_page=50&page={page}")).await?;
            rows.extend(array(&data["servers"]).iter().cloned());
            page = data["meta"]["pagination"]["next_page"].as_i64().unwrap_or(0);
        }
        let mut watched = screen["watch"].as_object().cloned().unwrap_or_default();
        for (id, watch) in &mut watched {
            if watch["problem"].is_string() {
                continue;
            }
            let action = get(&token, &format!("actions/{}", enc(&kit::id(&watch["action"])))).await.unwrap_or_default();
            let status = rows.iter().find(|s| kit::id(&s["id"]) == *id).map(|s| text(s, "status")).unwrap_or_default();
            if let Some(problem) = outcome(watch, status, &action["action"], kit::now()) {
                watch["problem"] = json!(problem);
            }
        }
        watched.retain(|_, watch| watch["problem"] != "");
        screen["watch"] = Value::Object(watched);
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw_servers(screen: &Value, view: &mut View) -> Page {
        let project = &screen["project"];
        if !project.is_object() {
            let (title, about, action) = if screen["any"] == true {
                ("Choose a Default Project", "Its servers are listed here.", view.action("Choose Default Project", "push", json!({"name": "projects"})))
            } else {
                ("Add a Project", "A project and its API token are needed to list servers.", view.action("Add Project", "push", json!({"name": "project-form"})))
            };
            return Page::new("Hetzner Servers", kit::list(vec![ui::empty("List.EmptyView", title, about, &[action])], json!({})));
        }
        let base = format!("{CONSOLE}/{}/servers", enc(text(project, "projectId")));
        let common = [
            view.action("Refresh All Servers", "refresh", Value::Null),
            view.action("Change Project", "push", json!({"name": "projects"})),
            view.action("Create Server", "open", format!("{base}/create")),
        ];
        let mut waiting = false;
        let mut rows = vec![];
        for server in array(&screen["rows"]) {
            let (id, name, status) = (kit::id(&server["id"]), text(server, "name"), text(server, "status"));
            let url = format!("{base}/{}/overview", enc(&id));
            let watch = &screen["watch"][&id];
            let problem = watch["problem"].as_str();
            waiting |= watch.is_object() && problem.is_none();
            let mut actions = vec![view.action("Open in Browser", "open", url.as_str())];
            if writable(project) {
                for power in fitting(status) {
                    let data = json!({"power": power.verb, "server": server["id"], "serverName": name});
                    actions.push(match power.verb {
                        "poweroff" | "shutdown" => danger(view, power.title, "power", data),
                        _ => view.action(power.title, "power", data),
                    });
                }
            }
            let (v4, v6) = (text(&server["public_net"]["ipv4"], "ip"), text(&server["public_net"]["ipv6"], "ip"));
            if !v4.is_empty() {
                actions.push(copy(view, "Copy IPv4 Address", v4, "Address copied"));
            }
            actions.push(copy(view, "Copy Server Name", name, "Name copied"));
            actions.push(copy(view, "Copy Server URL", &url, "Address copied"));
            actions.extend(common.iter().cloned());
            let state = match problem {
                Some(problem) => tag(problem, "orange"),
                None if watch.is_object() => tag(text(watch, "doing"), "yellow"),
                None => tag(kit::title_case(status), match status { "running" => "green", "off" => "red", _ => "yellow" }),
            };
            let mut item = Row { id: &id, title: name, icon: icon("harddrive", "red"), accessories: vec![state], keywords: vec![v4.into(), v6.into()], actions, ..Row::default() }.build();
            let (kind, place) = (&server["server_type"], place(server));
            let with = |value: &Value, unit: &str| Some(show(value)).filter(|s| !s.is_empty()).map(|s| format!("{s}{unit}")).unwrap_or_default();
            aside(&mut item, "", &[
                ("Name", name.into()),
                ("Status", kit::title_case(status)),
                ("IPv4", v4.into()),
                ("IPv6", v6.into()),
                ("Type", text(kind, "name").to_uppercase()),
                ("Processors", show(&kind["cores"])),
                ("Memory", with(&kind["memory"], " GB")),
                ("Local Disk", with(&kind["disk"], " GB")),
                ("Price", price(server)),
                ("Location", show(&place["city"])),
                ("Country", show(&place["country"])),
                ("Network Zone", show(&place["network_zone"])),
                ("Created", kit::stamp(&server["created"])),
            ]);
            rows.push(item);
        }
        let any = !rows.is_empty();
        let title = format!("{} ({})", text(project, "name"), rows.len());
        let children = if any { vec![ui::section(&title, rows)] } else { vec![ui::empty("List.EmptyView", "No Servers", "This project has no servers yet.", &[common[2].clone(), common[0].clone(), common[1].clone()])] };
        let mut page = Page::new(text(project, "name"), kit::list(children, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search servers"})));
        page.poll = waiting.then_some(POLL);
        page
    }

    fn draw_projects(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Project", "push", json!({"name": "project-form"}));
        kit::key(view, "n");
        let mut children = vec![];
        for project in array(&screen["rows"]) {
            let (id, name) = (text(project, "projectId"), text(project, "name"));
            // Servers are always those of the default project.
            let mut actions = vec![if project["selected"] == true {
                view.action("Show Servers", "push", json!({"name": "servers", "watch": {}}))
            } else {
                view.action("Set as Default", "project-default", project.clone())
            }];
            actions.push(view.action("Edit Project", "push", json!({"name": "project-form", "project": project})));
            actions.push(add.clone());
            actions.push(view.action("Open in Browser", "open", format!("{CONSOLE}/{}/servers", enc(id))));
            actions.push(danger(view, "Delete Project", "project-delete", project.clone()));
            let mut accessories = vec![kit::note(if writable(project) { "Read and write" } else { "Read only" })];
            if project["selected"] == true {
                accessories.push(tag("Default", "green"));
            }
            children.push(Row { id, title: name, subtitle: id, icon: icon("folder", "red"), accessories, actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Projects", "Add a project with an API token from the Hetzner console.", &[add]));
        }
        Page::new("Hetzner Projects", kit::list(children, json!({})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let project = &screen["project"];
        let edit = project.is_object();
        let title = if edit { "Edit Project" } else { "Add Project" };
        let actions = vec![
            view.submit(if edit { "Save Project" } else { "Add Project" }, "project-save", Value::Null),
            view.action("Open Hetzner Console", "open", CONSOLE),
        ];
        let permission = if edit { text(project, "permission") } else { "readWrite" };
        let hint = if edit { "Leave empty to keep the saved token." } else { "In the console: Security, then API tokens." };
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(text(project, "name")), json!({"placeholder": "Webshop", "required": true})),
            kit::field("TextField", "projectId", "Project ID", screen, json!(text(project, "projectId")), json!({"placeholder": "1234567", "info": "The number in the address of the project.", "required": true})),
            kit::field("PasswordField", "accessToken", "API Token", screen, json!(""), json!({"info": hint, "required": !edit})),
            kit::field("Dropdown", "permission", "Permission", screen, json!(permission), json!({"info": "What the token may do. Read only hides the power actions.", "options": [["read", "Read"], ["readWrite", "Read and Write"]]})),
        ];
        Page::new(title, kit::form(fields, actions))
    }

    async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (name, id) = (ui::clean_line(text(form, "name"), 100), text(form, "projectId").trim().to_owned());
        let entered = text(form, "accessToken").trim().to_owned();
        let old = screen["project"]["projectId"].clone();
        let saved = projects(ctx).await?;
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            errors.push(("projectId", "Enter the project ID from the address in the console".into()));
        } else if old != json!(id) && saved.iter().any(|p| p["projectId"] == json!(id)) {
            errors.push(("projectId", "This project is already saved".into()));
        }
        if !kit::sendable(&entered) || (entered.is_empty() && old.is_null()) {
            errors.push(("accessToken", "Enter the API token".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let permission = if text(form, "permission") == "read" { "read" } else { "readWrite" };
        let mut entry = json!({"name": name, "projectId": id, "permission": permission});
        let edit = !old.is_null();
        if !entered.is_empty() {
            secret::keep(&mut entry, &entered)?;
        }
        kit::edit_list(ctx, STORE, move |list| {
            match list.iter_mut().find(|p| edit && p["projectId"] == old) {
                Some(place) => {
                    if entered.is_empty() {
                        for key in ["sealed", "secret"] {
                            if place[key].is_string() {
                                entry[key] = place[key].clone();
                            }
                        }
                    }
                    entry["selected"] = place["selected"].clone();
                    *place = entry;
                }
                None if edit => return Err("This project was deleted".into()),
                None => list.push(entry),
            }
            one_default(list, None);
            Ok(())
        })
        .await?;
        if screen["root"] == true {
            // Opened as a command of its own: go on to the list, and leave an empty form behind.
            screen["values"] = Value::Null;
            return Ok(After::Push(json!({"name": "projects"})));
        }
        Ok(After::Done(if edit { "Project Saved" } else { "Project Added" }.into(), name))
    }

    async fn power(ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let power = POWER.iter().find(|p| data["power"] == p.verb).ok_or("Unknown action")?;
        let (id, name) = (data["server"].as_u64().ok_or("Unknown server")?, text(data, "serverName"));
        let project = screen["project"]["projectId"].clone();
        let project = projects(ctx).await?.into_iter().find(|p| p["projectId"] == project).ok_or("This project was deleted")?;
        let token = token(&project)?;
        let question = format!("{} {name}?", power.title);
        if !power.about.is_empty() && !kit::confirm(ctx, &question, power.about, power.title).await? {
            return Ok(After::Stay);
        }
        let mut request = web::Request::new(reqwest::Method::POST, format!("{API}/servers/{id}/actions/{}", power.verb)).bearer(&token);
        request.timeout = std::time::Duration::from_secs(20);
        let reply = kit::accepted(kit::write(request).await?, said).map_err(refused)?.json().unwrap_or_default();
        if reply["action"]["status"] == "error" {
            return Err(Fault::titled(&format!("{} Failed", power.title), show(&reply["action"]["error"]["message"])));
        }
        screen["watch"][id.to_string()] = json!({
            "title": power.title, "doing": power.doing, "want": power.want,
            "action": reply["action"]["id"], "until": kit::now() + PATIENCE,
        });
        Ok(After::Said(format!("{} Requested", power.title), name.into()))
    }
}

impl App for Hetzner {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "addProject" => json!({"name": "project-form", "root": true}),
            "manageProject" => json!({"name": "projects"}),
            _ => json!({"name": "servers", "watch": {}}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "servers" => Self::load_servers(ctx, screen).await?,
            "projects" => screen["rows"] = projects(ctx).await?.iter().map(secret::without).collect(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "projects" => Self::draw_projects(screen, view),
            "project-form" => Self::draw_form(screen, view),
            _ => Self::draw_servers(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = text(&data, "name").to_owned();
        match verb {
            "power" => Self::power(ctx, &data, screen).await,
            "project-save" => Self::save(ctx, payload, screen).await,
            "project-default" => {
                kit::edit_list(ctx, STORE, move |list| {
                    one_default(list, Some(&data["projectId"]));
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Default Project".into(), name))
            }
            "project-delete" => {
                if !kit::confirm(ctx, &format!("Delete project {name}?"), "Only the entry and its token in this extension are removed. Nothing changes at Hetzner.", "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::edit_list(ctx, STORE, move |list| {
                    list.retain(|p| p["projectId"] != data["projectId"]);
                    one_default(list, None);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Project Deleted".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Hetzner { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_one_default() {
        let mut list = vec![json!({"projectId": "1"}), json!({"projectId": "2"})];
        one_default(&mut list, None);
        assert_eq!(list[0]["selected"], true);
        one_default(&mut list, Some(&json!("2")));
        assert_eq!((&list[0]["selected"], &list[1]["selected"]), (&json!(false), &json!(true)));
        list.remove(1);
        one_default(&mut list, None);
        assert_eq!(list[0]["selected"], true);
        one_default(&mut [], None);
    }

    #[test]
    fn prices_and_places_come_from_old_and_new_answers() {
        let prices = json!([{"location": "nbg1", "price_monthly": {"gross": "3.0"}}, {"location": "fsn1", "price_monthly": {"gross": "4.5100000000"}}]);
        for server in [json!({"location": {"name": "fsn1"}, "server_type": {"prices": prices}}), json!({"datacenter": {"location": {"name": "fsn1"}}, "server_type": {"prices": prices}})] {
            assert_eq!(price(&server), "4.51 per month");
        }
        assert_eq!(price(&json!({})), "");
    }

    #[test]
    fn a_power_action_ends_with_proof_failure_or_doubt() {
        let watch = json!({"title": "Shut Down", "want": "off", "until": 100});
        assert_eq!(outcome(&watch, "running", &json!({"status": "success"}), 10), None);
        assert_eq!(outcome(&watch, "off", &Value::Null, 10).as_deref(), Some(""));
        assert_eq!(outcome(&watch, "running", &Value::Null, 100).as_deref(), Some("Shut Down not confirmed"));
        assert_eq!(outcome(&watch, "running", &json!({"status": "error", "error": {"message": "locked"}}), 1).as_deref(), Some("Shut Down failed: locked"));
        let reboot = json!({"title": "Reboot", "want": "", "until": 100});
        assert_eq!(outcome(&reboot, "running", &json!({"status": "running"}), 10), None);
        assert_eq!(outcome(&reboot, "running", &json!({"status": "success"}), 10).as_deref(), Some(""));
    }

    #[test]
    fn only_fitting_actions_are_offered() {
        let verbs = |status| fitting(status).map(|p| p.verb).collect::<Vec<_>>();
        assert_eq!(verbs("off"), ["poweron"]);
        assert_eq!(verbs("running"), ["reboot", "shutdown", "poweroff"]);
        assert_eq!(verbs("unknown").len(), 4);
    }
}
