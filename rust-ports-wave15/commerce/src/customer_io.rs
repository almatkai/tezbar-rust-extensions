//! Customer.io: campaigns, broadcasts, segments and people.
use crate::kit::{self, answer, array, id, Fault, After, App, Page, Row, View};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const API: &str = "https://api.customer.io/v1";
const KEY_HELP: &str = "Create an App API key in Customer.io under Account Settings, API Credentials, and set it in the extension settings.";
/// value, label, days back, step
const PERIODS: [(&str, &str, i64, &str); 4] = [
    ("7days", "Last 7 days", 7, "days"),
    ("30days", "Last 30 days", 30, "days"),
    ("12weeks", "Last 12 weeks", 84, "weeks"),
    ("12months", "Last 12 months", 365, "months"),
];

#[derive(Clone)]
struct CustomerIo {
    command: String,
    workspace: String,
    key: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let set = &payload["preferences"];
    let app = CustomerIo { command: command.to_owned(), workspace: text(set, "workspace_id").trim().to_owned(), key: text(set, "app_api_key").trim().to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

/// Customer.io counts seconds; the kit reads dates as text. Zero means "never".
fn time(seconds: &Value) -> String {
    let seconds = kit::number(seconds).filter(|n| *n > 0.0);
    seconds.and_then(|n| DateTime::from_timestamp(n as i64, 0)).map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn state_name(state: &str) -> String {
    match state.to_lowercase().as_str() {
        "" => "Unknown".into(),
        _ => kit::title_case(state),
    }
}

fn state_tag(state: &str) -> Value {
    let color = match state.to_lowercase().as_str() {
        "running" | "active" | "sent" => "green",
        "paused" | "stopped" => "red",
        "" | "draft" => "secondaryText",
        _ => "primaryText",
    };
    kit::tag(state_name(state), color)
}

fn type_name(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "" => "Unknown".into(),
        "sms" | "twilio" => "SMS".into(),
        "in_app" => "In-App".into(),
        "segment" => "Segment Triggered".into(),
        "seg_attr" => "Segment and Attribute".into(),
        "date" => "Date Triggered".into(),
        "api" => "API Triggered".into(),
        "event" => "Event Triggered".into(),
        _ => kit::title_case(kind),
    }
}

fn data_driven(kind: &str) -> bool {
    matches!(kind.to_lowercase().replace(['_', '-'], " ").as_str(), "data driven" | "dynamic")
}

fn tags(entry: &Value) -> String {
    array(&entry["tags"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// A newsletter has no state of its own, only the time it was sent.
fn newsletter(mut entry: Value) -> Value {
    if text(&entry, "state").is_empty() {
        entry["state"] = json!(if time(&entry["sent_at"]).is_empty() { "draft" } else { "sent" });
    }
    entry
}

fn total(series: &Value, names: &[&str]) -> f64 {
    let sums = names.iter().map(|name| array(&series[*name]).iter().filter_map(kit::number).sum::<f64>());
    sums.into_iter().find(|sum| *sum > 0.0).unwrap_or(0.0)
}

fn percent(part: f64, whole: f64) -> String {
    let rate = if whole > 0.0 { (part / whole * 1000.0).round() / 10.0 } else { 0.0 };
    format!("{rate}%")
}

/// The figures as two tables. Counts that are zero are left out unless they belong to every report.
fn report(series: &Value) -> Option<String> {
    let sum = |names: &[&str]| total(series, names);
    let (sent, delivered) = (sum(&["sent"]), sum(&["delivered"]));
    if sent <= 0.0 {
        return None;
    }
    let (opened, clicked) = (sum(&["opened", "human_opened"]), sum(&["clicked", "human_clicked"]));
    let mut out = String::from("### Delivery\n\n| | Count | Rate |\n|---|---:|---:|\n");
    let delivery = [
        ("Sent", sent, None),
        ("Delivered", delivered, Some(sent)),
        ("Bounced", sum(&["bounced"]), Some(sent)),
        ("Marked as spam", sum(&["spammed"]), Some(delivered)),
        ("Suppressed", sum(&["suppressed"]), None),
        ("Failed", sum(&["failed"]), None),
    ];
    for (name, count, whole) in delivery {
        if count > 0.0 || name == "Delivered" {
            let rate = whole.map_or_else(|| "–".to_owned(), |whole| percent(count, whole));
            out.push_str(&format!("| {name} | {} | {rate} |\n", kit::grouped(count, 0, ".", ",")));
        }
    }
    out.push_str("\n### Engagement\n\n| | Count | Rate |\n|---|---:|---:|\n");
    let engagement = [
        ("Opened", opened, delivered),
        ("Clicked", clicked, delivered),
        ("Clicked after opening", clicked, opened),
        ("Converted", sum(&["converted"]), delivered),
        ("Unsubscribed", sum(&["unsubscribed"]), delivered),
    ];
    for (name, count, whole) in engagement {
        if count > 0.0 || name != "Unsubscribed" {
            out.push_str(&format!("| {name} | {} | {} |\n", kit::grouped(count, 0, ".", ","), percent(count, whole)));
        }
    }
    Some(out)
}

/// One table cell: outside text on one line.
fn cell(value: &str, max: usize) -> String {
    let line = ui::clean_line(value, 1000);
    let short: String = line.chars().take(max).collect();
    let dots = if short.len() < line.len() { "…" } else { "" };
    format!("{}{dots}", ui::escape_markdown(&short))
}

fn full_name(person: &Value) -> String {
    let own = &person["attributes"];
    let pick = |names: [&str; 3]| names.into_iter().map(|name| text(own, name)).find(|s| !s.is_empty()).unwrap_or_default();
    let name = format!("{} {}", pick(["first_name", "firstName", "prenom"]), pick(["last_name", "lastName", "nom"]));
    match name.trim() {
        "" => email(person),
        name => ui::clean_line(name, 200),
    }
}

fn email(person: &Value) -> String {
    let places = [text(person, "email"), text(&person["attributes"], "email")];
    places.into_iter().find(|s| !s.is_empty()).map_or_else(|| id(&person["id"]), |s| ui::clean_line(s, 320))
}

fn born(person: &Value) -> String {
    let places = [&person["created_at"], &person["timestamps"]["created_at"], &person["attributes"]["created_at"]];
    places.into_iter().map(time).find(|s| !s.is_empty()).unwrap_or_default()
}

/// Where a person is found again. People may have an email only.
fn handle_of(person: &Value) -> Value {
    for (kind, value) in [("id", id(&person["id"])), ("cio_id", id(&person["cio_id"])), ("email", id(&person["email"]))] {
        if !value.is_empty() {
            return json!({"kind": "person", "id": value, "id_type": kind});
        }
    }
    json!({"kind": "person"})
}

impl CustomerIo {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| web::Request::get(format!("{API}/{path}")).bearer(&self.key)).await?;
        answer(reply, "Customer.io", KEY_HELP)
    }

    fn open(&self, view: &mut View, path: &str) -> String {
        if self.workspace.is_empty() {
            return view.action("Open in Customer.io", "workspace", Value::Null);
        }
        view.action("Open in Customer.io", "open", format!("https://fly.customer.io/workspaces/{}/{path}", kit::enc(&self.workspace)))
    }

    async fn broadcast(&self, entry_id: &str) -> Result<Value, Fault> {
        // The list holds newsletters. Asking for `broadcasts` first could find another one with the same id.
        match self.get(&format!("newsletters/{}", kit::enc(entry_id))).await {
            Ok(reply) => Ok(newsletter(reply["newsletter"].clone())),
            Err(fault) if fault.title == "Not Found" => Ok(self.get(&format!("broadcasts/{}", kit::enc(entry_id))).await?["broadcast"].clone()),
            Err(fault) => Err(fault),
        }
    }

    /// Figures are extra: without them the rest of the screen is still useful.
    async fn figures(&self, screen: &Value, path: &str) -> Value {
        let url = if path == "campaigns" {
            let chosen = text(screen, "period");
            let (_, _, days, step) = PERIODS.iter().find(|p| p.0 == chosen).unwrap_or(&PERIODS[1]);
            let end = chrono::Utc::now().timestamp();
            format!("campaigns/{}/metrics?version=2&res={step}&start={}&end={end}", kit::enc(text(screen, "id")), end - days * 86_400)
        } else {
            format!("newsletters/{}/metrics?period=days&steps=45", kit::enc(text(screen, "id")))
        };
        match self.get(&url).await {
            Ok(reply) => json!({"series": reply["metric"]["series"]}),
            Err(fault) => json!({"error": fault.message}),
        }
    }

    async fn people(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let reply = self.get(&format!("customers?email={}", kit::enc(query))).await?;
        if let Value::Array(found) = reply["results"].clone() {
            if !found.is_empty() {
                return Ok(found);
            }
        }
        let plain = query.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if !plain {
            return Ok(vec![]);
        }
        match self.get(&format!("customers/{}/attributes?id_type=id", kit::enc(query))).await {
            Ok(mut reply) if reply["customer"].is_object() => Ok(vec![reply["customer"].take()]),
            Ok(_) => Ok(vec![]),
            Err(fault) if fault.title == "Not Found" => Ok(vec![]),
            Err(fault) => Err(fault),
        }
    }

    async fn names(&self, ids: &Value, sent: Option<bool>) -> Vec<Value> {
        let app = self.clone();
        let ids: Vec<String> = array(ids).iter().take(30).map(id).collect();
        kit::fan_out(ids, 4, move |entry_id| {
            let app = app.clone();
            async move {
                let found = match sent {
                    None => app.get(&format!("campaigns/{}", kit::enc(&entry_id))).await.map(|reply| reply["campaign"].clone()),
                    Some(_) => app.broadcast(&entry_id).await,
                }
                .unwrap_or_default();
                let name = Some(text(&found, "name")).filter(|s| !s.is_empty()).map_or_else(|| format!("#{entry_id}"), str::to_owned);
                let state = sent.map_or_else(|| text(&found, "state").to_owned(), |sent| if sent { "sent" } else { "draft" }.to_owned());
                json!({"name": name, "state": state})
            }
        })
        .await
    }

    async fn load_segment(&self, screen: &mut Value) -> Result<(), Fault> {
        let path = format!("segments/{}", kit::enc(text(screen, "id")));
        let (users, count) = (format!("{path}/used_by"), format!("{path}/customer_count"));
        let (segment, usage, count) = tokio::join!(self.get(&path), self.get(&users), self.get(&count));
        screen["entry"] = segment?["segment"].clone();
        screen["count"] = count.map_or(Value::Null, |reply| reply["count"].clone());
        screen["usage"] = match usage {
            Ok(reply) => {
                let used = &reply["used_by"];
                let mut letters = self.names(&used["sent_newsletters"], Some(true)).await;
                letters.extend(self.names(&used["draft_newsletters"], Some(false)).await);
                let how_many = |names: &[&str]| names.iter().map(|name| array(&used[*name]).len()).sum::<usize>();
                json!({
                    "campaigns": self.names(&used["campaigns"], None).await, "campaign_count": how_many(&["campaigns"]),
                    "newsletters": letters, "newsletter_count": how_many(&["sent_newsletters", "draft_newsletters"]),
                })
            }
            Err(fault) => json!({"error": fault.message}),
        };
        Ok(())
    }

    async fn load_person(&self, screen: &mut Value) -> Result<(), Fault> {
        let path = format!("customers/{}", kit::enc(text(screen, "id")));
        let by = format!("id_type={}", kit::enc(text(screen, "id_type")));
        let urls = [format!("{path}/attributes?{by}"), format!("{path}/segments?{by}"), format!("{path}/messages?{by}&limit=20")];
        let (person, segments, messages) = tokio::join!(self.get(&urls[0]), self.get(&urls[1]), self.get(&urls[2]));
        screen["entry"] = person?["customer"].clone();
        screen["segments"] = segments.map_or(Value::Null, |reply| reply["segments"].clone());
        screen["messages"] = messages.map_or(Value::Null, |reply| reply["messages"].clone());
        Ok(())
    }

    /// The rows of campaigns or broadcasts.
    fn sendings(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let campaigns = text(screen, "kind") == "campaigns";
        let one = if campaigns { "Campaign" } else { "Broadcast" };
        let again = kit::refresh(view);
        let chosen = |entry: &&Value| matches!(text(screen, "type"), "" | "all") || text(entry, "type") == text(screen, "type");
        let mut rows: Vec<&Value> = array(&screen["rows"]).iter().filter(chosen).collect();
        rows.sort_by_key(|entry| std::cmp::Reverse(entry["created"].as_i64()));
        rows.into_iter()
            .take(400)
            .map(|entry| {
                let entry_id = id(&entry["id"]);
                let data = json!({"id": entry_id, "name": text(entry, "name")});
                let actions = vec![
                    view.action("Open Details", "push", json!({"kind": one.to_lowercase(), "id": entry_id})),
                    view.action(&format!("Pause {one}"), "pause", data.clone()),
                    view.action(&format!("Resume {one}"), "resume", data),
                    again.clone(),
                ];
                let kind = type_name(text(entry, "type"));
                let extra = if campaigns { array(&entry["tags"]).iter().take(2).filter_map(Value::as_str).collect::<Vec<_>>().join(", ") } else { text(entry, "created_by").to_owned() };
                let accessories = vec![state_tag(text(entry, "state")), kit::note(ui::clean_line(&extra, 80)), kit::date(&time(&entry["created"]))];
                Row { id: &entry_id, title: text(entry, "name"), subtitle: &kind, icon: kit::icon(if campaigns { "ArrowRight" } else { "Globe" }, "blue"), accessories, actions, keywords: vec![tags(entry)] }.build()
            })
            .collect()
    }

    fn type_filter(&self, screen: &Value, view: &mut View) -> Value {
        let mut kinds: Vec<&str> = array(&screen["rows"]).iter().map(|entry| text(entry, "type")).filter(|s| !s.is_empty()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let titles: Vec<String> = kinds.iter().map(|kind| type_name(kind)).collect();
        let mut options = vec![("all", "All Types")];
        options.extend(kinds.iter().copied().zip(titles.iter().map(String::as_str)).take(50));
        let chosen = Some(text(screen, "type")).filter(|s| !s.is_empty()).unwrap_or("all");
        kit::choice(view, "Filter by type", "type", chosen, false, &options)
    }

    fn draw_sending(&self, screen: &Value, view: &mut View) -> Page {
        let campaign = text(screen, "kind") == "campaign";
        let one = if campaign { "Campaign" } else { "Broadcast" };
        let entry = &screen["entry"];
        let (entry_id, name) = (id(&entry["id"]), text(entry, "name"));
        let draft = text(entry, "state").eq_ignore_ascii_case("draft");
        let period = PERIODS.iter().find(|p| p.0 == text(screen, "period")).unwrap_or(&PERIODS[1]);
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(&ui::clean_line(name, 300)));
        if !text(entry, "description").is_empty() {
            markdown.push_str(&format!("{}\n\n", ui::escape_markdown(&ui::bounded(text(entry, "description"), 4000))));
        }
        if draft {
            markdown.push_str("This is a draft, so there are no figures yet.\n");
        } else {
            markdown.push_str(&format!("## Performance: {}\n\n", if campaign { period.1 } else { "last 45 days" }));
            let figures = &screen["figures"];
            markdown.push_str(&match figures["error"].as_str() {
                Some(error) => format!("The figures could not be loaded: {}", ui::escape_markdown(error)),
                None => report(&figures["series"]).unwrap_or_else(|| "Nothing was sent in this time.\n".to_owned()),
            });
        }
        let suffix = match text(entry, "state").to_lowercase().as_str() {
            "draft" => "setup/recipients",
            "scheduled" => "setup/review",
            _ => "overview/reports",
        };
        let path = if campaign { format!("journeys/campaigns/{}/overview", kit::enc(&entry_id)) } else { format!("journeys/broadcasts/newsletter/{}/{suffix}", kit::enc(&entry_id)) };
        let mut actions = vec![self.open(view, &path)];
        if campaign && !draft {
            for (index, (value, label, ..)) in PERIODS.iter().enumerate() {
                actions.push(view.action(label, "period", *value));
                kit::key(view, &(index + 1).to_string());
            }
        }
        let data = json!({"id": entry_id, "name": name});
        actions.push(view.action(&format!("Pause {one}"), "pause", data.clone()));
        actions.push(view.action(&format!("Resume {one}"), "resume", data));
        actions.push(kit::refresh(view));
        let facts = [
            ("ID", entry_id.clone()),
            ("Status", state_name(text(entry, "state"))),
            ("Type", type_name(text(entry, "type"))),
            ("Tags", tags(entry)),
            ("Created", kit::stamp(&time(&entry["created"]))),
            ("Updated", kit::stamp(&time(&entry["updated"]))),
            ("Sent", kit::stamp(&time(&entry["sent_at"]))),
            ("First Started", kit::stamp(&time(&entry["first_started"]))),
        ];
        Page::new(ui::clean_line(name, 200), kit::detail(&markdown, &facts, actions))
    }

    fn draw_segment(&self, screen: &Value, view: &mut View) -> Page {
        let entry = &screen["entry"];
        let name = ui::clean_line(text(entry, "name"), 200);
        let about = ui::escape_markdown(&ui::bounded(text(entry, "description"), 4000));
        let mut markdown = format!("# {}\n\n{}\n\n## Used By\n\n", ui::escape_markdown(&name), if about.is_empty() { "*No description*" } else { &about });
        let usage = &screen["usage"];
        if let Some(error) = usage["error"].as_str() {
            markdown.push_str(&format!("This could not be loaded: {}", ui::escape_markdown(error)));
        } else {
            for (title, list, count) in [("Campaigns", "campaigns", "campaign_count"), ("Newsletters", "newsletters", "newsletter_count")] {
                markdown.push_str(&format!("### {title} ({})\n\n", usage[count].as_u64().unwrap_or(0)));
                let used = array(&usage[list]);
                if used.is_empty() {
                    markdown.push_str("*None*\n\n");
                    continue;
                }
                markdown.push_str("| Name | State |\n|---|---|\n");
                for entry in used {
                    markdown.push_str(&format!("| {} | {} |\n", cell(text(entry, "name"), 80), state_name(text(entry, "state"))));
                }
                markdown.push('\n');
            }
        }
        let actions = vec![self.open(view, &format!("segments/{}", kit::enc(&id(&entry["id"])))), kit::refresh(view)];
        let facts = [
            ("Type", if data_driven(text(entry, "type")) { "Data-driven" } else { "Manual" }.to_owned()),
            ("Status", if text(entry, "state").eq_ignore_ascii_case("draft") { "Draft".into() } else { String::new() }),
            ("People", kit::show(&screen["count"])),
            ("Created", kit::stamp(&time(&entry["created_at"]))),
            ("Updated", kit::stamp(&time(&entry["updated_at"]))),
            ("Tags", tags(entry)),
        ];
        Page::new(name, kit::detail(&markdown, &facts, actions))
    }

    fn draw_person(&self, screen: &Value, view: &mut View) -> Page {
        let person = &screen["entry"];
        let name = full_name(person);
        let mut markdown = format!("# {}\n\n### Attributes\n\n", ui::escape_markdown(&name));
        let own: Vec<(&String, &Value)> = person["attributes"].as_object().into_iter().flatten().filter(|(key, _)| !key.starts_with('_')).collect();
        if own.is_empty() {
            markdown.push_str("*None*\n");
        } else {
            markdown.push_str("| Name | Value |\n|---|---|\n");
            for (key, value) in own.iter().take(50) {
                let shown = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                markdown.push_str(&format!("| {} | {} |\n", cell(key, 60), cell(&shown, 80)));
            }
            if own.len() > 50 {
                markdown.push_str(&format!("\nThe first 50 of {} are shown.\n", own.len()));
            }
        }
        let messages = array(&screen["messages"]);
        if !messages.is_empty() {
            markdown.push_str("\n### Recent Messages\n\n| Message | Type | Sent |\n|---|---|---|\n");
            for message in messages.iter().take(20) {
                let title = [text(message, "name"), text(message, "subject"), "–"].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                let sent = [time(&message["created"]), time(&message["created_at"])].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                markdown.push_str(&format!("| {} | {} | {} |\n", cell(title, 80), cell(&type_name(text(message, "type")), 30), kit::stamp(&sent)));
            }
        }
        let segments = array(&screen["segments"]);
        let names: Vec<&str> = segments.iter().map(|s| text(s, "name")).filter(|s| !s.is_empty()).take(10).collect();
        let status = person["unsubscribed"].as_bool().map(|gone| if gone { "Unsubscribed" } else { "Subscribed" });
        let person_id = id(&person["id"]);
        let address = [text(person, "email"), text(&person["attributes"], "email")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        let facts = [
            ("ID", person_id.clone()),
            ("Customer.io ID", id(&person["cio_id"])),
            ("Email", address.to_owned()),
            ("Status", status.unwrap_or_default().to_owned()),
            ("Created", kit::stamp(&born(person))),
            ("Segments", if segments.len() > names.len() { format!("{} and {} more", names.join(", "), segments.len() - names.len()) } else { names.join(", ") }),
        ];
        let mut actions = vec![self.open(view, &format!("people/{}", kit::enc(&person_id)))];
        if !address.is_empty() {
            actions.push(kit::copy(view, "Copy Email", address, "Copied Email"));
        }
        if !person_id.is_empty() {
            actions.push(kit::copy(view, "Copy Customer ID", &person_id, "Copied Customer ID"));
        }
        actions.push(kit::refresh(view));
        Page::new(name, kit::detail(&markdown, &facts, actions))
    }

    fn draw_people(&self, screen: &Value, view: &mut View) -> Page {
        let mut items: Vec<Value> = array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, person)| {
                let gone = person["unsubscribed"] == true;
                let person_id = id(&person["id"]);
                let mut actions = vec![view.action("View Profile", "push", handle_of(person)), self.open(view, &format!("people/{}", kit::enc(&person_id)))];
                if !text(person, "email").is_empty() {
                    actions.push(kit::copy(view, "Copy Email", text(person, "email"), "Copied Email"));
                }
                let status = person["unsubscribed"].is_boolean().then(|| if gone { kit::tag("Unsubscribed", "red") } else { kit::tag("Subscribed", "green") });
                Row { id: &format!("person-{index}"), title: &email(person), subtitle: &person_id, icon: kit::icon("Person", "green"), accessories: status.into_iter().collect(), actions, ..Row::default() }.build()
            })
            .collect();
        if items.is_empty() {
            let (title, body) = if text(screen, "query").chars().count() < 3 {
                ("Find a Person", "Type a complete email address or customer ID.")
            } else {
                ("Nobody Found", "Customer.io finds only complete email addresses and customer IDs.")
            };
            let again = kit::refresh(view);
            items.push(ui::empty("List.EmptyView", title, body, &[again]));
        }
        Page::new("Search Customers", kit::list(items, json!({"searchBarPlaceholder": "Email address or customer ID"})))
    }

    /// Pauses or resumes. The API knows campaigns and API-triggered broadcasts, but not newsletters.
    async fn change(&self, ctx: &ExtensionContext, verb: &str, data: &Value, campaign: bool) -> Result<After, Fault> {
        let (name, entry_id) = (text(data, "name").to_owned(), kit::enc(text(data, "id")));
        let path = if campaign { "campaigns" } else { "broadcasts" };
        let one = if campaign { "campaign" } else { "broadcast" };
        let (title, effect, button) = if verb == "pause" {
            (format!("Pause this {one}?"), "stops sending messages until you resume it.", "Pause")
        } else {
            (format!("Resume this {one}?"), "starts sending messages to people again.", "Resume")
        };
        if !kit::confirm(ctx, &title, &format!("“{name}” {effect}"), button).await? {
            return Ok(After::Stay);
        }
        if !campaign {
            // A newsletter and an API-triggered broadcast can have the same id. Never touch the other one.
            let found = self.get(&format!("broadcasts/{entry_id}")).await;
            let same = matches!(&found, Ok(reply) if text(&reply["broadcast"], "name") == name);
            match found {
                Err(fault) if fault.title != "Not Found" => return Err(fault),
                _ if !same => return Err(Fault::titled("Not Possible Here", format!("Customer.io cannot {verb} a newsletter through its API. Open it in Customer.io instead."))),
                _ => {}
            }
        }
        let request = web::Request::post(format!("{API}/{path}/{entry_id}/actions/{verb}"), json!({})).bearer(&self.key);
        answer(kit::write(request).await?, "Customer.io", KEY_HELP)?;
        Ok(After::Changed(if verb == "pause" { "Paused" } else { "Resumed" }.into(), name))
    }
}

impl App for CustomerIo {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "broadcast-list" => json!({"kind": "broadcasts"}),
            "segment-list" => json!({"kind": "segments"}),
            "customer-search" => json!({"kind": "people", "server": true}),
            _ => json!({"kind": "campaigns"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your App API Key", KEY_HELP, None));
        }
        match text(screen, "kind") {
            "campaigns" | "segments" => {
                let kind = text(screen, "kind").to_owned();
                screen["rows"] = self.get(&kind).await?[&kind].clone();
            }
            "broadcasts" => {
                let mut url = "newsletters?limit=100".to_owned();
                if screen["appending"] == true {
                    url.push_str(&format!("&start={}", kit::enc(text(screen, "more"))));
                }
                let reply = self.get(&url).await?;
                let rows: Vec<Value> = array(&reply["newsletters"]).iter().cloned().map(newsletter).collect();
                screen["more"] = if text(&reply, "next").is_empty() || rows.is_empty() { Value::Null } else { reply["next"].clone() };
                kit::collect(screen, rows);
            }
            "people" => {
                let query = text(screen, "query").trim().to_owned();
                screen["rows"] = if query.chars().count() < 3 { json!([]) } else { json!(self.people(&query).await?) };
            }
            "campaign" => {
                let path = format!("campaigns/{}", kit::enc(text(screen, "id")));
                let (entry, figures) = tokio::join!(self.get(&path), self.figures(screen, "campaigns"));
                screen["entry"] = entry?["campaign"].clone();
                screen["figures"] = figures;
            }
            "broadcast" => {
                let (entry, figures) = tokio::join!(self.broadcast(text(screen, "id")), self.figures(screen, "newsletters"));
                screen["entry"] = entry?;
                screen["figures"] = figures;
            }
            "segment" => self.load_segment(screen).await?,
            _ => self.load_person(screen).await?,
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "campaign" | "broadcast" => self.draw_sending(screen, view),
            "segment" => self.draw_segment(screen, view),
            "person" => self.draw_person(screen, view),
            "people" => self.draw_people(screen, view),
            "segments" => {
                let again = kit::refresh(view);
                let chosen = |entry: &&Value| match text(screen, "type") {
                    "data_driven" => data_driven(text(entry, "type")),
                    "manual" => !data_driven(text(entry, "type")),
                    _ => true,
                };
                let mut rows: Vec<&Value> = array(&screen["rows"]).iter().filter(chosen).collect();
                rows.sort_by_key(|entry| std::cmp::Reverse(entry["updated_at"].as_i64()));
                let mut items: Vec<Value> = rows
                    .into_iter()
                    .take(400)
                    .map(|entry| {
                        let entry_id = id(&entry["id"]);
                        let actions = vec![view.action("View Details", "push", json!({"kind": "segment", "id": entry_id})), self.open(view, &format!("segments/{}", kit::enc(&entry_id))), again.clone()];
                        let kind = if data_driven(text(entry, "type")) { "Data-driven" } else { "Manual" };
                        let mut accessories = vec![kit::tag(kind, "blue")];
                        if text(entry, "state").eq_ignore_ascii_case("draft") {
                            accessories.push(kit::tag("Draft", "secondaryText"));
                        }
                        accessories.push(kit::date(&time(&entry["updated_at"])));
                        Row { id: &entry_id, title: text(entry, "name"), icon: kit::icon("Person", "blue"), accessories, actions, keywords: vec![tags(entry)], ..Row::default() }.build()
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("List.EmptyView", "No Segments", "There are no segments of this type.", &[again]));
                }
                let chosen = Some(text(screen, "type")).filter(|s| !s.is_empty()).unwrap_or("all");
                let filter = kit::choice(view, "Filter by type", "type", chosen, false, &[("all", "All Types"), ("data_driven", "Data-driven"), ("manual", "Manual")]);
                Page::new("Segments", kit::list(items, json!({"searchBarPlaceholder": "Search segments", "searchBarAccessory": filter})))
            }
            kind => {
                let plural = kit::title_case(kind);
                let mut items = self.sendings(screen, view);
                if items.is_empty() {
                    let again = kit::refresh(view);
                    items.push(ui::empty("List.EmptyView", &format!("No {plural}"), "There is nothing of this type in your workspace.", &[again]));
                }
                let filter = self.type_filter(screen, view);
                Page::new(plural, kit::list(items, json!({"searchBarPlaceholder": format!("Search {kind}"), "searchBarAccessory": filter})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "workspace" => Err(Fault::titled("Add Your Workspace ID", "Set it in the extension settings. It is in the address of your Customer.io workspace.")),
            "period" => {
                screen["period"] = data;
                screen["figures"] = self.figures(screen, "campaigns").await;
                Ok(After::Redraw)
            }
            "pause" | "resume" => self.change(ctx, verb, &data, text(screen, "kind").starts_with("campaign")).await,
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_become_rates() {
        let series = json!({"sent": [600, 400], "delivered": [900], "human_opened": [300], "opened": [0], "clicked": [30], "bounced": ["100"]});
        let text = report(&series).unwrap_or_default();
        for row in ["| Sent | 1,000 | – |", "| Delivered | 900 | 90% |", "| Bounced | 100 | 10% |", "| Opened | 300 | 33.3% |", "| Clicked after opening | 30 | 10% |", "| Converted | 0 | 0% |"] {
            assert!(text.contains(row), "{row} is not in {text}");
        }
        assert!(!text.contains("Unsubscribed") && !text.contains("spam"));
        assert_eq!((report(&json!({})), report(&Value::Null)), (None, None));
        assert_eq!(percent(5.0, 0.0), "0%");
    }

    #[test]
    fn words_for_states_types_and_times() {
        assert_eq!(newsletter(json!({"sent_at": 1_700_000_000}))["state"], "sent");
        assert_eq!(newsletter(json!({"sent_at": 0}))["state"], "draft");
        assert_eq!((type_name("in_app"), type_name("new_kind"), type_name("")), ("In-App".into(), "New Kind".into(), "Unknown".into()));
        assert!(data_driven("Data Driven") && data_driven("data_driven") && !data_driven("Manual"));
        assert_eq!(time(&json!("1700000000")), "2023-11-14T22:13:20+00:00");
        assert_eq!((time(&json!(0)), time(&json!(1e300))), (String::new(), String::new()));
    }

    #[test]
    fn people_have_a_name() {
        assert_eq!(full_name(&json!({"id": "7", "attributes": {"first_name": "Айгерим", "last_name": "\u{1F600}"}})), "Айгерим \u{1F600}");
        assert_eq!(full_name(&json!({"id": 7, "attributes": {"email": "a@b.example"}})), "a@b.example");
        assert_eq!(full_name(&json!({"id": 7})), "7");
        assert_eq!(cell("a|b\nпривет", 6), "a\\|b пр…");
        assert_eq!(handle_of(&json!({"id": "", "email": "a@b.example"}))["id_type"], "email");
    }
}
