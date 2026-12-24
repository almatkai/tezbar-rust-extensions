//! Render: services with their deploys, environment variables and custom domains.
use crate::kit::{self, array, copy, icon, note, refresh, show, stamp, tag, text, words, After, Api, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const KEYS: (&str, &str) = ("Get an API Key", "https://dashboard.render.com/u/settings#api-keys");
const PINS: &str = "pinned-services";
const PAGES: usize = 10;
/// The state of the last deploy takes a request for each service, so only so many are asked.
const LOOKED_AT: usize = 60;
/// The app asks again at the `refreshMs` of the manifest.
const POLL: u64 = 5000;

struct Render {
    preferences: Value,
}

fn running(deploy: &Value) -> bool {
    matches!(text(deploy, "status"), "created" | "queued" | "build_in_progress" | "update_in_progress" | "pre_deploy_in_progress")
}

fn deploy_state(deploy: &Value) -> (String, &'static str) {
    match text(deploy, "status") {
        "" => (String::new(), "secondarytext"),
        "live" => ("Live".into(), "green"),
        "build_in_progress" => ("Building".into(), "blue"),
        "update_in_progress" => ("Deploying".into(), "blue"),
        "canceled" => ("Canceled".into(), "orange"),
        state if state.ends_with("_failed") => (words(state), "red"),
        state if running(deploy) => (words(state), "blue"),
        state => (words(state), "secondarytext"),
    }
}

fn kind(service: &Value) -> (&'static str, &'static str, &'static str) {
    match text(service, "type") {
        "static_site" => ("Static Site", "static", "globe"),
        "web_service" => ("Web Service", "web", "network"),
        "private_service" => ("Private Service", "pserv", "lock"),
        "background_worker" => ("Background Worker", "worker", "gear"),
        "cron_job" => ("Cron Job", "cron", "clock"),
        _ => ("Service", "web", "box"),
    }
}

fn dashboard(service: &Value) -> String {
    format!("https://dashboard.render.com/{}/{}", kind(service).1, enc(text(service, "id")))
}

/// The first line of the commit, or what else started the deploy.
fn heading(deploy: &Value) -> String {
    let line = text(&deploy["commit"], "message").lines().next().unwrap_or_default().trim();
    let image = text(&deploy["image"], "ref");
    match (line, image, text(deploy, "trigger")) {
        ("", "", "") => "Deploy".into(),
        ("", "", trigger) => words(trigger),
        ("", image, _) => image.into(),
        (line, ..) => line.into(),
    }
}

fn commit_link(service: &Value, deploy: &Value) -> Option<String> {
    let (repo, id) = (text(service, "repo").trim_end_matches('/').trim_end_matches(".git"), text(&deploy["commit"], "id"));
    (!repo.is_empty() && !id.is_empty()).then(|| format!("{repo}/commit/{}", enc(id)))
}

fn needed(service: &Value) -> Value {
    json!({
        "id": service["id"], "name": service["name"], "type": service["type"], "ownerId": service["ownerId"], "repo": service["repo"],
        "branch": service["branch"], "suspended": service["suspended"], "updatedAt": service["updatedAt"], "createdAt": service["createdAt"],
        "url": service["serviceDetails"]["url"], "region": service["serviceDetails"]["region"], "plan": service["serviceDetails"]["plan"],
        "runtime": service["serviceDetails"].get("runtime").unwrap_or(&service["serviceDetails"]["env"]),
        "schedule": service["serviceDetails"]["schedule"], "lastRun": service["serviceDetails"]["lastSuccessfulRunAt"],
    })
}

impl Render {
    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "key", "Render API key", Some(KEYS))?;
        Ok(Api::new("https://api.render.com/v1").signed("Authorization", "Bearer ", &key))
    }

    /// The rows at `path`, each unpacked from `field`, and whether some were left out.
    async fn all(&self, path: &str, field: &str, most: usize) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut cursor) = (self.api()?, vec![], String::new());
        for _ in 0..most {
            let from = if cursor.is_empty() { String::new() } else { format!("&cursor={}", enc(&cursor)) };
            let body = api.get(&format!("{path}?limit=100{from}")).await?;
            let part = body.as_array().ok_or("Render answered without a list")?;
            rows.extend(part.iter().map(|entry| entry[field].clone()));
            cursor = part.last().map(|entry| text(entry, "cursor").to_owned()).unwrap_or_default();
            if part.len() < 100 || cursor.is_empty() {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    /// The last deploy of each service. One that cannot be read is left out.
    async fn latest(&self, ids: Vec<String>) -> Result<Vec<(String, Value)>, Fault> {
        let api = self.api()?;
        let found = kit::fan_out(ids, 8, |id| {
            let api = api.clone();
            async move {
                let path = format!("/services/{}/deploys?limit=1", enc(&id));
                let deploy = kit::take(&mut api.get(&path).await.ok()?, "/0/deploy");
                deploy.is_object().then(|| (id, json!({"status": deploy["status"]})))
            }
        });
        Ok(found.await.into_iter().flatten().collect())
    }

    async fn load_services(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // While something is being deployed only that is asked for again.
        let again = screen["auto"] == true;
        if !again {
            let (owners, _) = self.all("/owners", "owner", 1).await?;
            let (services, cut) = self.all("/services", "service", PAGES).await?;
            screen["owners"] = owners.iter().map(|o| json!({"id": o["id"], "name": o["name"]})).collect();
            (screen["rows"], screen["cut"]) = (services.iter().map(needed).collect(), json!(cut));
            screen["pins"] = sdk::read_store(ctx, PINS).await?["ids"].take();
            screen["deploys"] = json!({});
        }
        let ids: Vec<String> = array(&screen["rows"]).iter().map(|s| text(s, "id").to_owned()).collect();
        let wanted = ids.into_iter().filter(|id| !again || running(&screen["deploys"][id])).take(LOOKED_AT).collect();
        for (id, deploy) in self.latest(wanted).await? {
            screen["deploys"][id] = deploy;
        }
        Ok(())
    }

    fn service_row(&self, screen: &Value, service: &Value, pinned: bool, view: &mut View) -> Value {
        let (id, name, repo) = (text(service, "id"), text(service, "name"), text(service, "repo"));
        let below = |screen: &str| json!({"name": screen, "service": service});
        let mut actions = vec![
            view.action("Show Details", "push", below("details")),
            view.action("Show Deploys", "push", below("deploys")),
            view.action("Open in Render", "open", dashboard(service)),
        ];
        let first = match text(&self.preferences, "defaultAction") {
            "showDeploys" => 1,
            "openInRender" => 2,
            _ => 0,
        };
        actions[..=first].rotate_right(1);
        if !text(service, "url").is_empty() {
            actions.push(view.action("Open Service", "open", text(service, "url")));
        }
        if !repo.is_empty() {
            actions.push(view.action("Open Repository", "open", repo));
        }
        actions.push(view.action(if pinned { "Unpin Service" } else { "Pin Service" }, if pinned { "unpin" } else { "pin" }, id));
        actions.push(copy(view, "Copy Service ID", id, "ID copied"));
        actions.push(refresh(view));
        let (kind, _, image) = kind(service);
        let state = if text(service, "suspended") == "suspended" {
            tag("Suspended", "secondarytext")
        } else {
            let (label, color) = deploy_state(&screen["deploys"][id]);
            tag(label, color)
        };
        let accessories = vec![state, note(stamp(text(service, "updatedAt")))];
        Row { id, title: name, subtitle: kind, icon: icon(image, "blue"), accessories, actions, ..Row::default() }.build()
    }

    fn draw_services(&self, screen: &Value, view: &mut View) -> Page {
        let pins: Vec<&str> = array(&screen["pins"]).iter().filter_map(Value::as_str).collect();
        let services = array(&screen["rows"]);
        let by_pin = pins.iter().filter_map(|pin| services.iter().find(|s| s["id"] == *pin));
        let by_owner = array(&screen["owners"]).iter().flat_map(|o| services.iter().filter(move |s| s["ownerId"] == o["id"]));
        // Whatever belongs to nobody we were told about comes last.
        let others = services.iter().filter(|s| !array(&screen["owners"]).iter().any(|o| o["id"] == s["ownerId"]));
        let unpinned = by_owner.chain(others).filter(|s| !pins.contains(&text(s, "id")));
        let window = kit::window(screen, by_pin.chain(unpinned), |s| format!("{} {} {}", text(s, "name"), kind(s).0, text(s, "repo")));
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        for service in &window.rows {
            let pinned = pins.contains(&text(service, "id"));
            let owner = array(&screen["owners"]).iter().find(|o| o["id"] == service["ownerId"]);
            let title = if pinned { "Pinned".into() } else { owner.map_or("Other".into(), |o| show(&o["name"])) };
            let row = self.service_row(screen, service, pinned, view);
            match groups.last_mut().filter(|(last, _)| *last == title) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((title, vec![row])),
            }
        }
        let mut children: Vec<Value> = groups.into_iter().map(|(title, rows)| kit::section(&title, rows.len(), rows)).collect();
        if children.is_empty() {
            let actions = [view.action("Create Service", "open", "https://dashboard.render.com/select-repo"), refresh(view)];
            children.push(window.nothing("No Services", "Services of your Render account appear here.", &actions));
        }
        let mut page = Page::new("Services", window.list("Search services", children, json!({})));
        let busy = screen["deploys"].as_object().is_some_and(|all| all.values().any(running));
        page.poll = busy.then_some(POLL);
        page
    }

    fn draw_details(screen: &Value, view: &mut View) -> Page {
        let service = &screen["service"];
        let below = |screen: &str| json!({"name": screen, "service": service});
        let mut actions = vec![
            view.action("Show Deploys", "push", below("deploys")),
            view.action("Show Environment Variables", "push", below("variables")),
            view.action("Show Custom Domains", "push", below("domains")),
            view.action("Open in Render", "open", dashboard(service)),
        ];
        for (title, field) in [("Open Service", "url"), ("Open Repository", "repo")] {
            if !text(service, field).is_empty() {
                actions.push(view.action(title, "open", text(service, field)));
            }
        }
        let rows = [
            ("Type", kind(service).0.to_owned()),
            ("Address", show(&service["url"])),
            ("Region", words(text(service, "region"))),
            ("Plan", words(text(service, "plan"))),
            ("Runtime", words(text(service, "runtime"))),
            ("Schedule", show(&service["schedule"])),
            ("Last Successful Run", stamp(text(service, "lastRun"))),
            ("Repository", show(&service["repo"])),
            ("Branch", show(&service["branch"])),
            ("Suspended", if service["suspended"] == "suspended" { "Yes".into() } else { String::new() }),
            ("Updated", stamp(text(service, "updatedAt"))),
            ("Created", stamp(text(service, "createdAt"))),
        ];
        let name = text(service, "name");
        Page::new(name, kit::detail(&format!("# {}", ui::escape_markdown(name)), &rows, actions))
    }

    fn deploy_actions(service: &Value, deploy: &Value, view: &mut View) -> Vec<String> {
        let id = text(deploy, "id");
        let mut actions = vec![view.action("Open in Render", "open", format!("{}/deploys/{}", dashboard(service), enc(id)))];
        if let Some(link) = commit_link(service, deploy) {
            actions.push(view.action("Open Commit", "open", link));
            actions.push(copy(view, "Copy Commit ID", text(&deploy["commit"], "id"), "ID copied"));
        }
        actions
    }

    fn draw_deploys(screen: &Value, view: &mut View) -> Page {
        let (service, again) = (&screen["service"], refresh(view));
        let deploys = array(&screen["rows"]);
        let window = kit::window(screen, deploys, |d| format!("{} {} {}", heading(d), text(&d["commit"], "id"), deploy_state(d).0));
        let mut rows = vec![];
        for deploy in &window.rows {
            let mut actions = vec![view.action("Show Details", "push", json!({"name": "deploy", "service": service, "deploy": deploy}))];
            actions.extend(Self::deploy_actions(service, deploy, view));
            actions.push(again.clone());
            let (label, color) = deploy_state(deploy);
            let ended = [text(deploy, "finishedAt"), text(deploy, "createdAt")].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            let accessories = vec![note(stamp(ended)), tag(label, color)];
            rows.push(Row { id: text(deploy, "id"), title: &heading(deploy), icon: icon("hammer", color), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Deploys", "This service was never deployed.", &[again]));
        }
        let mut page = Page::new(format!("Deploys of {}", text(service, "name")), window.list("Search deploys", rows, json!({})));
        page.poll = deploys.iter().any(running).then_some(POLL);
        page
    }

    fn draw_deploy(screen: &Value, view: &mut View) -> Page {
        let (service, deploy) = (&screen["service"], &screen["deploy"]);
        let actions = Self::deploy_actions(service, deploy, view);
        let message = text(&deploy["commit"], "message");
        let body = if message.is_empty() { ui::escape_markdown(&heading(deploy)) } else { kit::code(message, 20_000) };
        let rows = [
            ("Status", deploy_state(deploy).0),
            ("Service", show(&service["name"])),
            ("Commit", show(&deploy["commit"]["id"])),
            ("Started By", words(text(deploy, "trigger"))),
            ("Created", stamp(text(deploy, "createdAt"))),
            ("Finished", if running(deploy) { "In progress".into() } else { stamp(text(deploy, "finishedAt")) }),
        ];
        Page::new("Deploy", kit::detail(&body, &rows, actions))
    }

    fn draw_variables(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |v| text(v, "key").to_owned());
        let mut rows = vec![];
        for variable in &window.rows {
            let (key, value) = (text(variable, "key"), text(variable, "value"));
            let actions = vec![
                copy(view, "Copy as NAME=value", &format!("{key}={value}"), "Variable copied"),
                copy(view, "Copy Value", value, "Value copied"),
                copy(view, "Copy Name", key, "Name copied"),
                again.clone(),
            ];
            rows.push(Row { id: key, title: key, icon: icon("key", "blue"), accessories: vec![note("Value hidden")], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Environment Variables", "This service has no variables of its own.", &[again]));
        }
        Page::new(format!("Variables of {}", text(&screen["service"], "name")), window.list("Search variables", rows, json!({})))
    }

    fn draw_domains(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |d| text(d, "name").to_owned());
        let mut rows = vec![];
        for domain in &window.rows {
            let name = text(domain, "name");
            // The field was a yes or no before it became a word.
            let verified = domain["verified"] == true || domain["verificationStatus"] == "verified";
            let state = if verified { tag("Verified", "green") } else { tag("Not Verified", "yellow") };
            let actions = vec![view.action("Open Domain", "open", format!("https://{name}")), copy(view, "Copy Domain", name, "Domain copied"), again.clone()];
            rows.push(Row { id: name, title: name, icon: icon("globe", "blue"), accessories: vec![state], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Custom Domains", "This service has no domains of its own.", &[again]));
        }
        Page::new(format!("Domains of {}", text(&screen["service"], "name")), window.list("Search domains", rows, json!({})))
    }
}

impl App for Render {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "services"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (path, field, most) = match text(screen, "name") {
            "services" => return self.load_services(ctx, screen).await,
            "deploys" => ("deploys", "deploy", 1),
            "variables" => ("env-vars", "envVar", PAGES),
            "domains" => ("custom-domains", "customDomain", PAGES),
            _ => return Ok(()),
        };
        let path = format!("/services/{}/{path}", kit::part(text(&screen["service"], "id"))?);
        let (rows, cut) = self.all(&path, field, most).await?;
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "details" => Self::draw_details(screen, view),
            "deploys" => Self::draw_deploys(screen, view),
            "deploy" => Self::draw_deploy(screen, view),
            "variables" => Self::draw_variables(screen, view),
            "domains" => Self::draw_domains(screen, view),
            _ => self.draw_services(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let pin = verb == "pin";
        if !pin && verb != "unpin" {
            return Ok(After::Redraw);
        }
        let change = move |store: &mut Value| {
            let mut ids: Vec<Value> = array(&store["ids"]).iter().filter(|id| **id != data).cloned().collect();
            if pin {
                ids.insert(0, data);
            }
            *store = json!({"ids": ids});
            Ok(())
        };
        sdk::update_store(ctx, PINS, change).await?;
        screen["pins"] = sdk::read_store(ctx, PINS).await?["ids"].take();
        Ok(After::Said(if pin { "Service Pinned" } else { "Service Unpinned" }.into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Render { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deploy_without_a_commit_still_has_a_heading() {
        for (deploy, expected) in [
            (json!({"commit": {"message": "Исправить вход\n\nmore"}}), "Исправить вход"),
            (json!({"image": {"ref": "docker.io/a/b:1"}, "trigger": "manual"}), "docker.io/a/b:1"),
            (json!({"trigger": "new_commit"}), "New commit"),
            (Value::Null, "Deploy"),
        ] {
            assert_eq!(heading(&deploy), expected);
        }
        let service = json!({"repo": "https://github.com/a/b.git"});
        assert_eq!(commit_link(&service, &json!({"commit": {"id": "abc"}})).as_deref(), Some("https://github.com/a/b/commit/abc"));
        assert_eq!(commit_link(&service, &Value::Null), None);
    }

    #[test]
    fn every_state_has_a_name() {
        for (state, name, color, busy) in [
            ("live", "Live", "green", false),
            ("pre_deploy_in_progress", "Pre deploy in progress", "blue", true),
            ("build_failed", "Build failed", "red", false),
            ("queued", "Queued", "blue", true),
            ("something_new", "Something new", "secondarytext", false),
        ] {
            let deploy = json!({"status": state});
            assert_eq!(deploy_state(&deploy), (name.to_owned(), color));
            assert_eq!(running(&deploy), busy, "{state}");
        }
    }
}
