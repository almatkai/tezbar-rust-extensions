//! Better Stack (formerly Better Uptime): monitors, heartbeats, incidents and who is on call.
mod api;
mod incidents;
mod monitor_form;
mod on_call;

use crate::{kit::{self, array, text, After, App, Fact, Fault, Page, Row, View}, tab};
use api::Api;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// What needs attention comes first.
const STATUSES: [&str; 6] = ["down", "validating", "pending", "maintenance", "up", "paused"];
const COMMON: [&str; 9] = ["status", "paused", "paused_at", "team_id", "team_name", "call", "sms", "email", "push"];

struct Uptime<'a> {
    command: &'a str,
    api: Api,
}

/// Monitors and heartbeats are managed in the same way.
struct Kind {
    path: &'static str,
    groups: &'static str,
    /// In the address of the website, and the name of the screen.
    section: &'static str,
    one: &'static str,
    title: &'static str,
    form: &'static str,
}

static MONITOR: Kind = Kind { path: api::MONITORS, groups: api::MONITOR_GROUPS, section: "monitors", one: "monitor", title: "Monitor", form: "add-monitor" };
static HEARTBEAT: Kind = Kind { path: api::HEARTBEATS, groups: api::HEARTBEAT_GROUPS, section: "heartbeats", one: "heartbeat", title: "Heartbeat", form: "add-heartbeat" };

fn kind_of(screen: &Value) -> Option<&'static Kind> {
    [&MONITOR, &HEARTBEAT].into_iter().find(|kind| kind.section == text(screen, "kind"))
}

fn list(kind: &str) -> Value {
    kit::listing(kind, json!({"filter": "all"}))
}

fn status_look(status: &str) -> (&'static str, &'static str) {
    match status {
        "paused" => ("pause", "orange"),
        "maintenance" => ("gear", "blue"),
        "up" => ("check-circle", "green"),
        "validating" => ("question", "yellow"),
        "down" => ("xmark", "red"),
        _ => ("clock", "secondary-text"),
    }
}

fn is_page(url: &str) -> bool {
    let start = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    start.starts_with("http://") || start.starts_with("https://")
}

/// Who gets an alert, for the panel at the side.
fn channels(item: &Value) -> Fact {
    let mut names: Vec<(String, String)> = [("call", "Call"), ("sms", "SMS"), ("email", "Email"), ("push", "Push")].iter().filter(|(id, _)| item[id] == true).map(|(_, name)| ((*name).into(), "blue".into())).collect();
    if names.is_empty() {
        names.push(("None".into(), "secondary-text".into()));
    }
    Fact::Tags("Notifications".into(), names)
}

fn regions(item: &Value) -> Fact {
    Fact::Tags("Regions".into(), kit::strings(&item["regions"]).iter().map(|region| (region.to_uppercase(), "blue".into())).collect())
}

fn name_of(item: &Value) -> String {
    let names = [text(item, "pronounceable_name"), text(item, "name"), text(item, "url")];
    names.into_iter().find(|name| !name.is_empty()).map_or_else(|| format!("Item {}", text(item, "id")), |name| ui::clean_line(name, 300))
}

/// The address without what does not change the page: its fragment and a slash at the end.
fn normal(raw: &str) -> String {
    let plain = match url::Url::parse(raw) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => raw.trim().to_owned(),
    };
    plain.trim_end_matches('/').to_owned()
}

/// Ungrouped items first, then the groups in the order of the service, each by status and name.
fn arrange(mut items: Vec<Value>, groups: &[Value]) -> Vec<Value> {
    for item in &mut items {
        let group = kit::id(&item["group"]);
        let place = groups.iter().position(|known| text(known, "id") == group);
        (item["place"], item["heading"]) = match (group.is_empty(), place) {
            (true, _) => (json!(0), json!("")),
            (_, Some(place)) => (json!(place + 1), groups[place]["name"].clone()),
            _ => (json!(groups.len() + 1), json!(format!("Group {group}"))),
        };
    }
    let rank = |item: &Value| STATUSES.iter().position(|known| *known == text(item, "status")).unwrap_or(STATUSES.len());
    items.sort_by_cached_key(|item| (item["place"].as_u64(), text(item, "heading").to_owned(), rank(item), name_of(item).to_lowercase()));
    items
}

impl App for Uptime<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "monitors" | "heartbeats" | "incidents" => list(self.command),
            "add-monitor" => json!({"kind": "add-monitor", "type": "status"}),
            "monitor-current-tab" => json!({"kind": "add-monitor", "type": "status", "tab": true}),
            "on-call-schedule" => kit::listing("on-call", json!({"filter": "all"})),
            "switch-team" => kit::listing("teams", json!({})),
            form => json!({"kind": form, "period": "10800", "grace": "300"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.api.ready()?;
        let team = match screen["team"].as_str() {
            // A list stays with one team, also when its next page is loaded.
            Some(team) if screen["appending"] == true => team.to_owned(),
            _ => self.api.chosen_team(ctx).await?,
        };
        screen["team"] = json!(team);
        if let Some(kind) = kind_of(screen) {
            return self.load_items(kind, &team, screen).await;
        }
        match text(screen, "kind") {
            "add-monitor" => self.load_form(&team, screen).await,
            "incidents" => incidents::load(&self.api, &team, screen).await,
            "timeline" => incidents::load_timeline(&self.api, screen).await,
            "on-call" => on_call::load(&self.api, &team, screen).await,
            "teams" => {
                // Without the list, there must still be a way back to all teams.
                screen["problem"] = Value::Null;
                match self.api.teams().await {
                    Ok(teams) => screen["rows"] = json!(teams),
                    Err(fault) => (screen["rows"], screen["problem"]) = (json!([]), json!(fault.message)),
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if let Some(kind) = kind_of(screen) {
            return draw_items(kind, screen, view);
        }
        match text(screen, "kind") {
            "incidents" => incidents::draw(screen, view),
            "timeline" => incidents::draw_timeline(screen, view),
            "on-call" => on_call::draw(screen, view),
            "teams" => draw_teams(screen, view),
            "add-monitor" => {
                let actions = vec![view.submit("Add Monitor", "save-monitor", Value::Null)];
                Page::new("Add Monitor", kit::form(monitor_form::fields(screen, view), actions))
            }
            "add-heartbeat" => draw_heartbeat_form(screen, view),
            _ => draw_incident_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                screen["filter"] = json!(kit::given(payload, "value"));
                screen["more"] = json!(incidents::has_more(screen));
                Ok(After::Redraw)
            }
            "type" | "period" | "grace" => {
                screen[verb] = json!(kit::given(payload, "value"));
                Ok(After::Redraw)
            }
            "pause" | "delete" => self.manage(ctx, verb, data, screen).await,
            "save-monitor" => {
                let body = monitor_form::payload(screen, payload)?;
                self.create(&MONITOR, body, payload, screen).await
            }
            "save-heartbeat" => {
                let body = heartbeat(screen, payload)?;
                self.create(&HEARTBEAT, body, payload, screen).await
            }
            "save-incident" => self.report(payload, screen).await,
            "incident" => incidents::act(&self.api, ctx, data).await,
            "team" => {
                Api::choose_team(ctx, text(&data, "id")).await?;
                kit::changed(&if text(&data, "id").is_empty() { "Showing All Teams".to_owned() } else { format!("Switched to {}", text(&data, "name")) }, "")
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Uptime<'_> {
    async fn load_items(&self, kind: &Kind, team: &str, screen: &mut Value) -> Result<(), Fault> {
        let (items, groups) = tokio::join!(self.api.all(kind.path, team, &[], "250"), self.api.all(kind.groups, team, &[], "250"));
        let names: Vec<&str> = COMMON.into_iter().chain([
            "url", "pronounceable_name", "monitor_type", "last_checked_at", "check_frequency", "http_method", "regions", "port", "required_keyword", "expected_status_codes",
            "name", "period", "grace",
        ]).collect();
        let group = format!("{}_group_id", kind.one);
        let slim = |item: &Value| {
            let mut slim = api::slim(item, &names);
            slim["group"] = item["attributes"][&group].clone();
            slim
        };
        let items = items?.iter().map(slim).collect();
        // Without the names of the groups, their IDs are shown.
        let groups: Vec<Value> = groups.unwrap_or_default().iter().map(|group| api::slim(group, &["name"])).collect();
        screen["rows"] = json!(arrange(items, &groups));
        Ok(())
    }

    /// The page in the browser, whether it is watched already, and the groups to choose from.
    async fn load_form(&self, team: &str, screen: &mut Value) -> Result<(), Fault> {
        if screen["tab"] == true && screen["values"].is_null() {
            let raw = tab::current().await.map_err(|problem| Fault::titled("No Web Page Found", problem))?;
            let mut url = url::Url::parse(&raw).ok().filter(|url| matches!(url.scheme(), "http" | "https")).ok_or_else(|| Fault::titled("No Web Page Found", "The page in your browser has no web address."))?;
            url.set_fragment(None);
            let host = url.host_str().unwrap_or_default();
            let monitors = self.api.all(api::MONITORS, team, &[], "250").await.unwrap_or_default();
            if monitors.iter().any(|monitor| normal(text(&monitor["attributes"], "url")) == normal(url.as_str())) {
                screen["note"] = json!("You already have a monitor for this URL.");
            }
            screen["values"] = json!({"url": url.as_str(), "pronounceable_name": host.strip_prefix("www.").unwrap_or(host)});
        }
        let groups = self.api.all(api::MONITOR_GROUPS, team, &[], "250").await.unwrap_or_default();
        screen["groups"] = groups.iter().map(|group| api::slim(group, &["name"])).collect();
        Ok(())
    }

    /// Pauses, resumes or deletes a monitor or heartbeat.
    async fn manage(&self, ctx: &ExtensionContext, verb: &str, data: Value, screen: &Value) -> Result<After, Fault> {
        let Some(kind) = kind_of(screen) else { return Ok(After::Stay) };
        let (name, paused, title) = (text(&data, "name"), data["paused"] == true, kind.title);
        let (question, message, button, said) = match (verb, paused) {
            ("delete", _) => (format!("Delete {title}?"), format!("“{name}” and its history will be deleted. This can't be undone."), format!("Delete {title}"), format!("{title} Deleted")),
            (_, true) => (format!("Pause {title}?"), format!("Better Stack will stop watching “{name}” and send no alerts for it until you resume it."), format!("Pause {title}"), format!("{title} Paused")),
            _ => (format!("Resume {title}?"), format!("Better Stack will watch “{name}” again and send alerts for it."), format!("Resume {title}"), format!("{title} Resumed")),
        };
        if !kit::confirm(ctx, &question, &message, &button).await? {
            return Ok(After::Stay);
        }
        let path = format!("{}/{}", kind.path, tezbar_extension_sdk::encode_component(text(&data, "id")));
        let (method, body) = if verb == "delete" { (Method::DELETE, None) } else { (Method::PATCH, Some(json!({"paused": paused}))) };
        self.api.change(method, &path, text(screen, "team"), body).await?;
        kit::changed(&said, name)
    }

    async fn create(&self, kind: &Kind, body: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        self.api.change(Method::POST, kind.path, text(screen, "team"), Some(body.clone())).await?;
        self.created(kind.form, kind.section, &format!("{} Created", kind.title), name_of(&body))
    }

    /// Back to the list, or on to it when the form was opened as a command.
    fn created(&self, form: &str, section: &str, title: &str, name: String) -> Result<After, Fault> {
        if self.command == form || self.command == "monitor-current-tab" {
            return Ok(After::Next(list(section), title.into(), name));
        }
        kit::done(title, name)
    }

    async fn report(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        const FIELDS: [&str; 3] = ["summary", "description", "requester_email"];
        let wrong: Vec<(&str, String)> = FIELDS.iter().filter(|id| kit::given(payload, id).is_empty()).map(|id| (*id, "The item is required".to_owned())).collect();
        if !wrong.is_empty() {
            return Err(kit::invalid(screen, payload, &wrong));
        }
        kit::typed(screen, payload);
        let mut body = json!({});
        for id in FIELDS {
            body[id] = json!(kit::given(payload, id));
        }
        self.api.change(Method::POST, api::INCIDENTS, text(screen, "team"), Some(body)).await?;
        self.created("add-incident", "incidents", "Incident Created", kit::given(payload, "summary").to_owned())
    }
}

fn heartbeat(screen: &mut Value, payload: &Value) -> Result<Value, Fault> {
    let mut wrong = vec![];
    if kit::given(payload, "name").is_empty() {
        wrong.push(("name", "The item is required".to_owned()));
    }
    let mut seconds = |id: &'static str, least: u64| {
        let known = kit::given(payload, id).parse::<u32>().ok().map(u64::from);
        match known {
            Some(count) if count >= least => return count,
            Some(_) => wrong.push((id, format!("Must be at least {least} seconds"))),
            None => wrong.push((id, "Enter a whole number of seconds".into())),
        }
        0
    };
    let (period, grace) = (seconds("period", 30), seconds("grace", 0));
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    Ok(json!({"name": kit::given(payload, "name"), "period": period, "grace": grace}))
}

fn draw_heartbeat_form(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Add Heartbeat", "save-heartbeat", Value::Null)];
    let mut fields = vec![kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Daily database backup"}))];
    for (id, title, about) in [("period", "Period in Seconds", "How often a request is expected."), ("grace", "Grace in Seconds", "How late a request may come before it counts as missed.")] {
        let callback = kit::live(view, id);
        fields.push(kit::field("TextField", id, title, screen, screen[id].clone(), json!({"actionId": callback})));
        let words = text(screen, id).parse::<u32>().map(|seconds| monitor_form::duration(seconds.into())).unwrap_or_default();
        fields.push(kit::describe("", &if words.is_empty() { about.to_owned() } else { format!("{about} Now: {words}.") }));
    }
    Page::new("Add Heartbeat", kit::form(fields, actions))
}

fn draw_incident_form(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Add Incident", "save-incident", Value::Null)];
    let fields = [("summary", "Summary", "New users can't sign up"), ("description", "Description", "What happened"), ("requester_email", "Requester Email", "name@example.com")];
    let fields = fields.map(|(id, title, hint)| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint})));
    Page::new("Add Incident", kit::form(fields.to_vec(), actions))
}

fn draw_items(kind: &Kind, screen: &Value, view: &mut View) -> Page {
    let (all, filter) = (array(&screen["rows"]), text(screen, "filter"));
    let show_team = api::several_teams(&screen["rows"]);
    let fitting = all.iter().filter(|item| filter == "all" || text(item, "status") == filter);
    let (found, hidden) = kit::window(screen, fitting, |item| format!("{} {} {} {}", name_of(item), text(item, "url"), text(item, "status"), monitor_form::title(text(item, "monitor_type"))));
    let mut rows = vec![];
    for item in found {
        let title = name_of(item);
        let (icon, color) = status_look(text(item, "status"));
        let actions = item_actions(kind, item, &title, view);
        let mut row = Row { id: text(item, "id"), title: &title, icon: kit::icon(icon, color), actions, ..Row::default() }.build();
        kit::aside(&mut row, "", item_facts(kind, item, show_team));
        rows.push((text(item, "heading").to_owned(), row));
    }
    let empty = rows.is_empty();
    let mut children = kit::sections(rows);
    if empty {
        let ids = [view.action(&format!("Add {}", kind.title), "push", json!({"kind": kind.form, "type": "status", "period": "10800", "grace": "300"})), kit::refresh(view)];
        children.push(if filter == "all" {
            kit::nothing(screen, &format!("No {}s", kind.title), &format!("Press Enter to add your first {}.", kind.one), &ids)
        } else {
            kit::nothing(screen, &format!("No {} {}s", kit::title_case(filter), kind.title), "Try another status.", &ids)
        });
    }
    let everything = format!("All {}s", kind.title);
    let titles = STATUSES.map(kit::title_case);
    let options = [("all", everything.as_str())].into_iter().chain(STATUSES.into_iter().zip(titles.iter().map(String::as_str)));
    children.push(view.dropdown("Filter by Status", filter, "filter", options));
    let hint = if kind.one == "monitor" { "Search monitors by name, URL or type" } else { "Search heartbeats" };
    let mut root = kit::searchable(screen, hint, hidden, children);
    root["props"]["isShowingDetail"] = json!(!empty);
    Page::new(format!("{}s", kind.title), root)
}

fn item_actions(kind: &Kind, item: &Value, title: &str, view: &mut View) -> Vec<String> {
    let (id, url) = (text(item, "id"), text(item, "url"));
    let mut ids = vec![];
    if kind.one == "heartbeat" {
        // Opening the address would report a heartbeat, so it can only be copied.
        ids.push(kit::copy(view, "Copy Heartbeat URL", url, "Copied Heartbeat URL"));
    } else if is_page(url) {
        kit::link(view, &mut ids, "Open URL in Browser", url);
    }
    kit::link(view, &mut ids, "Open in Better Stack", &api::dashboard(kind.section, item));
    if kind.one == "monitor" && !url.is_empty() {
        ids.push(kit::copy(view, if is_page(url) { "Copy URL" } else { "Copy Host" }, url, "Copied"));
    }
    ids.push(kit::copy(view, &format!("Copy {} ID", kind.title), id, "Copied ID"));
    let paused = item["paused"].as_bool().unwrap_or(text(item, "status") == "paused");
    let verb = if paused { "Resume" } else { "Pause" };
    ids.push(view.action(&format!("{verb} {}", kind.title), "pause", json!({"id": id, "name": title, "paused": !paused})));
    ids.push(view.action(&format!("Add {}", kind.title), "push", json!({"kind": kind.form, "type": "status", "period": "10800", "grace": "300"})));
    kit::key(view, &["cmd"], "n");
    ids.push(kit::refresh(view));
    ids.push(kit::danger(view, &format!("Delete {}", kind.title), "delete", json!({"id": id, "name": title})));
    ids
}

fn item_facts(kind: &Kind, item: &Value, show_team: bool) -> Vec<Fact> {
    let (status, url) = (text(item, "status"), text(item, "url"));
    let time = |name| kit::moment(text(item, name), kit::MINUTE);
    let seconds = |name: &str| item[name].as_u64().map(monitor_form::duration).unwrap_or_default();
    let mut facts = vec![kit::tagged("Status", kit::title_case(status), status_look(status).1), kit::fact("Team", if show_team { text(item, "team_name") } else { "" })];
    if kind.one == "monitor" {
        let page = is_page(url);
        let every = seconds("check_frequency");
        let codes: Vec<String> = array(&item["expected_status_codes"]).iter().map(kit::show).collect();
        facts.push(kit::fact("Type", monitor_form::title(text(item, "monitor_type"))));
        facts.push(if page { kit::linked("URL", url, url) } else { kit::fact("Host", url) });
        facts.push(kit::fact("Port", kit::show(&item["port"])));
        facts.push(kit::fact("HTTP Method", if page { text(item, "http_method").to_uppercase() } else { String::new() }));
        facts.push(kit::fact("Keyword", text(item, "required_keyword")));
        facts.push(kit::fact("Expected Status Codes", codes.join(", ")));
        facts.push(Fact::Line);
        facts.push(kit::fact("Check Frequency", if every.is_empty() { every } else { format!("Every {every}") }));
        facts.push(kit::fact("Last Checked", time("last_checked_at")));
    } else {
        facts.push(kit::fact("Expected Every", seconds("period")));
        facts.push(kit::fact("Grace Period", seconds("grace")));
    }
    facts.extend([kit::fact("Paused", time("paused_at")), regions(item), channels(item), Fact::Line, kit::fact("ID", text(item, "id"))]);
    facts
}

fn draw_teams(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    if let Some(problem) = screen["problem"].as_str() {
        let ids = [kit::refresh(view), view.action("Show All Teams", "team", json!({"id": ""})), view.action("Open Settings", "settings", Value::Null)];
        let message = format!("{problem} Listing teams needs a global API token; a team-based token reaches only its own team.");
        rows.push(ui::empty("List.EmptyView", "Couldn't Load Teams", &message, &ids));
        return Page::new("Switch Team", kit::searchable(screen, "Search teams", false, rows));
    }
    let current = text(screen, "team");
    let mark = |id: &str| if id == current { kit::tag("Current Team", "green") } else { kit::note("") };
    let all = json!({"id": "", "name": "All Teams"});
    let (found, hidden) = kit::window(screen, std::iter::once(&all).chain(array(&screen["rows"])), |team| format!("{} {}", text(team, "name"), text(team, "id")));
    for team in found {
        let (id, name) = (text(team, "id"), text(team, "name"));
        let row = if id.is_empty() {
            let actions = vec![view.action("Show All Teams", "team", team.clone()), kit::refresh(view)];
            Row { id: "all", title: name, subtitle: "Everything your API token can access", icon: kit::icon("people", "blue"), accessories: vec![mark(id)], actions }
        } else {
            let actions = vec![view.action(&format!("Switch to {name}"), "team", team.clone()), kit::copy(view, "Copy Team ID", id, "Copied Team ID"), kit::refresh(view)];
            let logo = text(team, "logo_url");
            let icon = if logo.starts_with("https://") { json!({"source": logo}) } else { kit::icon("people", "secondary-text") };
            Row { id, title: name, subtitle: "", icon, accessories: vec![mark(id), kit::note(id)], actions }
        };
        rows.push(row.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Teams", "", &ids));
    }
    Page::new("Switch Team", kit::searchable(screen, "Search teams", hidden, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let given = |name| text(&payload["preferences"], name).trim().to_owned();
    kit::serve(&Uptime { command, api: Api { key: given("apiKey"), team: given("teamId") } }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_arranged() {
        let item = |name: &str, status: &str, group: Value| json!({"id": name, "name": name, "status": status, "group": group});
        let groups = [json!({"id": "7", "name": "Сайты"}), json!({"id": "3", "name": "API"})];
        let sorted = arrange(vec![item("d", "up", json!(9)), item("a", "up", json!(3)), item("B", "down", json!("3")), item("c", "strange", Value::Null), item("e", "up", json!("7")), item("f", "paused", json!(""))], &groups);
        let order: Vec<_> = sorted.iter().map(|one| (text(one, "heading"), text(one, "id"))).collect();
        assert_eq!(order, [("", "f"), ("", "c"), ("Сайты", "e"), ("API", "B"), ("API", "a"), ("Group 9", "d")]);
    }

    #[test]
    fn addresses_compare_without_noise() {
        assert_eq!(normal("https://EXAMPLE.com/#a"), normal("https://example.com"));
        assert!(normal("https://example.com/a?b") != normal("https://example.com/a") && normal("хост/") == "хост");
        assert!(is_page("HTTPS://a") && !is_page("httpx") && !is_page("приветмир"));
        assert_eq!((name_of(&json!({"id": "5"})), name_of(&json!({"url": "a.b"}))), ("Item 5".into(), "a.b".into()));
    }

    #[test]
    fn heartbeats_need_whole_seconds() {
        let build = |name: &str, period: &str, grace: &str| heartbeat(&mut json!({}), &json!({"formValues": {"name": name, "period": period, "grace": grace}}));
        assert_eq!(build("Копия", "30", "0").unwrap(), json!({"name": "Копия", "period": 30, "grace": 0}));
        assert_eq!(build("a", "29", "0").unwrap_err().message, "Must be at least 30 seconds");
        assert!(build("", "30", "0").is_err() && build("a", "1.5", "0").is_err() && build("a", "30", "-1").is_err());
    }
}
