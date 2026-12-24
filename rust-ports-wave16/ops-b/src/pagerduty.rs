//! PagerDuty: incidents, and the on-call shifts of the user.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, note, tag, text, when, words, After, App, Fault, Page, Row, View},
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const STATES: [&str; 3] = ["triggered", "acknowledged", "resolved"];
const PAGE: usize = 25;

struct PagerDuty<'a> {
    api: Result<Api, Fault>,
    command: &'a str,
}

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let link = Some(("How to Get a Token", "https://support.pagerduty.com/main/docs/api-access-keys#generate-a-user-token-rest-api-key"));
    let key = api::key(preferences, "apiKey", "PagerDuty", "user API token", link)?;
    let headers = vec![("Authorization", format!("Token token={key}")), ("Accept", "application/vnd.pagerduty+json;version=2".into())];
    Ok(Api::new("PagerDuty", "https://api.pagerduty.com", &key, headers))
}

async fn me(api: &Api) -> Result<Value, Fault> {
    let answer = api.get("users/me").await.map_err(|fault| Fault {
        message: format!("{} This needs the token of a user, not of the whole account.", fault.message),
        ..fault
    })?;
    if id(&answer["user"]["id"]).is_empty() {
        return Err("PagerDuty did not say who you are.".into());
    }
    Ok(answer["user"].clone())
}

/// "3h 20m".
fn length(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let minutes = (to - from).num_minutes().max(0);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    let parts = if days > 0 { [(days, "d"), (hours, "h")] } else { [(hours, "h"), (minutes, "m")] };
    let parts: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n}{unit}")).collect();
    if parts.is_empty() { "0m".into() } else { parts.join(" ") }
}

/// Shifts of one schedule at the same time are one row: they differ only in the policy.
/// Without a start and an end the user is always on call.
fn shifts(answer: &Value, now: DateTime<Utc>) -> Vec<Value> {
    let mut rows: Vec<Value> = vec![];
    for shift in array(&answer["oncalls"]) {
        let (start, end) = (text(shift, "start"), text(shift, "end"));
        let current = when(start).is_none_or(|t| t <= now);
        if when(end).is_some_and(|t| t <= now) {
            continue;
        }
        let schedule = id(&shift["schedule"]["id"]);
        let policy = &shift["escalation_policy"];
        let policy = json!({"id": policy["id"], "name": policy["summary"], "url": policy["html_url"]});
        // Without a schedule every policy is a row of its own.
        let key = if schedule.is_empty() { format!("{}|{start}", id(&policy["id"])) } else { format!("{schedule}|{start}|{end}") };
        match rows.iter_mut().find(|r| r["id"] == key.as_str()) {
            Some(row) => {
                if let Some(policies) = row["policies"].as_array_mut().filter(|p| !p.contains(&policy)) {
                    policies.push(policy);
                }
            }
            None => rows.push(json!({
                "id": key, "schedule": shift["schedule"]["summary"], "url": shift["schedule"]["html_url"],
                "start": start, "end": end, "current": current, "policies": [policy],
            })),
        }
    }
    rows.sort_by_cached_key(|r| (r["current"] != true, if r["current"] == true { when(text(r, "end")) } else { when(text(r, "start")) }));
    rows
}

impl PagerDuty<'_> {
    async fn incidents(&self, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let offset = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        let mut path = format!("incidents?sort_by=created_at:desc&limit={PAGE}&offset={offset}");
        let filter = text(screen, "status").to_owned();
        for state in STATES.iter().filter(|s| filter == **s || !STATES.contains(&filter.as_str())) {
            path.push_str(&format!("&statuses[]={state}"));
        }
        if self.command == "my-incidents" {
            if screen["me"].is_null() {
                screen["me"] = me(api).await?["id"].clone();
            }
            let since = (Utc::now() - TimeDelta::days(30)).to_rfc3339_opts(SecondsFormat::Secs, true);
            path.push_str(&format!("&user_ids[]={}&since={since}", segment(text(screen, "me"))));
        }
        let answer = api.get(&path).await?;
        let found = answer["incidents"].as_array().ok_or("PagerDuty sent something that is not a list of incidents.")?;
        let slim = |i: &Value| json!({
            "id": i["id"], "number": id(&i["incident_number"]), "title": i["title"], "status": i["status"], "urgency": i["urgency"],
            "at": i["created_at"], "url": i["html_url"], "service": i["service"]["summary"],
        });
        screen["more"] = json!(answer["more"] == true && !found.is_empty());
        kit::collect(screen, found.iter().map(slim).collect());
        Ok(())
    }

    fn incident_list(&self, screen: &Value, view: &mut View) -> Page {
        let words_of = |i: &Value| ["number", "title", "service", "status"].map(|k| text(i, k)).join(" ");
        let window = kit::window(screen, array(&screen["rows"]), words_of);
        let rows: Vec<Value> = window.rows.iter().map(|incident| {
            let (number, title, url, status) = (text(incident, "number"), text(incident, "title"), text(incident, "url"), text(incident, "status"));
            let (icon, color) = match status {
                "triggered" => ("warning", "red"),
                "acknowledged" => ("clock", "yellow"),
                _ => ("checkmark", "green"),
            };
            let mut actions = vec![view.action("Open Incident in Browser", "open", url)];
            if status == "triggered" {
                actions.push(view.action("Acknowledge Incident", "acknowledge", json!({"id": incident["id"], "number": number, "title": title})));
            }
            if status != "resolved" {
                actions.push(view.action("Resolve Incident", "push", json!({"kind": "resolve", "id": incident["id"], "number": number, "title": title})));
            }
            actions.push(kit::copy(view, "Copy Incident URL", url, "Incident URL copied"));
            actions.push(kit::refresh(view));
            Row {
                id: text(incident, "id"),
                title: &format!("#{number}: {title}"),
                subtitle: text(incident, "service"),
                icon: kit::icon(icon, color),
                accessories: vec![tag(if text(incident, "urgency") == "high" { "High urgency" } else { "" }, "red"), tag(words(status), color), note(kit::stamp(text(incident, "at")))],
                actions,
                ..Row::default()
            }
            .build()
        }).collect();
        let mine = self.command == "my-incidents";
        let children = if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            let hint = if mine { "You had no incident with this status in the last 30 days." } else { "There is no incident with this status." };
            vec![window.nothing("No Incidents", hint, &refresh)]
        } else {
            vec![kit::section("Incidents", window.total, rows)]
        };
        let filter = Some(text(screen, "status")).filter(|s| !s.is_empty()).unwrap_or("all");
        let options = [("all", "All"), ("triggered", "Triggered"), ("acknowledged", "Acknowledged"), ("resolved", "Resolved")];
        let accessory = kit::choice(view, "Status", "status", filter, "set-load", &options);
        Page::new(if mine { "My Incidents" } else { "Incidents" }, window.list("Search loaded incidents", children, json!({"searchBarAccessory": accessory})))
    }

    fn shift_list(&self, screen: &Value, view: &mut View) -> Page {
        let now = Utc::now();
        let names = |shift: &Value| array(&shift["policies"]).iter().map(|p| text(p, "name")).collect::<Vec<_>>().join(", ");
        let window = kit::window(screen, array(&screen["rows"]), |s| format!("{} {}", text(s, "schedule"), names(s)));
        let (mut current, mut upcoming) = (vec![], vec![]);
        for shift in &window.rows {
            let on = shift["current"] == true;
            let (start, end) = (kit::stamp(text(shift, "start")), kit::stamp(text(shift, "end")));
            let schedule = Some(text(shift, "schedule")).filter(|s| !s.is_empty()).unwrap_or("No Schedule");
            let time = match when(text(shift, "end")) {
                None => "Always on call".to_owned(),
                Some(until) if on => format!("Until {end} ({} left)", length(now, until)),
                Some(_) => format!("{start} – {end}"),
            };
            let mut actions = vec![];
            for policy in array(&shift["policies"]) {
                if !text(policy, "url").is_empty() {
                    actions.push(view.action(&format!("Open {}", text(policy, "name")), "open", text(policy, "url")));
                }
            }
            if !text(shift, "url").is_empty() {
                actions.push(view.action("Open Schedule", "open", text(shift, "url")));
            }
            let always = |stamp: &str| if stamp.is_empty() { "Always".to_owned() } else { stamp.to_owned() };
            let details = format!("Schedule: {schedule}\nEscalation policies: {}\nStart: {}\nEnd: {}", names(shift), always(&start), always(&end));
            actions.push(kit::copy(view, "Copy Shift Details", &details, "Shift details copied"));
            actions.push(kit::refresh(view));
            let icon = if on { kit::icon("circle", "green") } else { kit::icon("clock", "blue") };
            let row = Row { id: text(shift, "id"), title: schedule, subtitle: &time, icon, accessories: vec![note(names(shift))], actions, ..Row::default() }.build();
            if on { current.push(row) } else { upcoming.push(row) }
        }
        let mut children = vec![];
        for (title, rows) in [("On Call Now", current), ("Next 30 Days", upcoming)] {
            if !rows.is_empty() {
                children.push(kit::section(title, rows.len(), rows));
            }
        }
        if children.is_empty() {
            let refresh = [kit::refresh(view)];
            children.push(window.nothing("No Shifts", "You are not on call in the next 30 days.", &refresh));
        }
        Page::new("My On-Call Shifts", window.list("Search shifts", children, json!({})))
    }
}

/// Sends a change in the name of the user, which PagerDuty asks for.
async fn change(api: &Api, method: Method, path: &str, email: &str, body: Value) -> Result<(), Fault> {
    let request = api.request(method, path).header("From", email).body(Body::Json(body)).timeout(20);
    api.send(request, true).await.map(|_| ())
}

impl App for PagerDuty<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match text(screen, "kind") {
            "resolve" => {}
            "oncall-shifts" => {
                let user = me(api).await?;
                let now = Utc::now();
                let time = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
                let path = format!(
                    "oncalls?user_ids[]={}&since={}&until={}&include[]=escalation_policies&include[]=schedules&limit=100",
                    segment(&id(&user["id"])), time(now), time(now + TimeDelta::days(30))
                );
                let answer = api.get(&path).await?;
                if !answer["oncalls"].is_array() {
                    return Err("PagerDuty sent something that is not a list of shifts.".into());
                }
                screen["rows"] = json!(shifts(&answer, now));
            }
            _ => self.incidents(api, screen).await?,
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "oncall-shifts" => self.shift_list(screen, view),
            "resolve" => {
                let fields = vec![
                    kit::describe("Incident", &format!("#{}: {}", text(screen, "number"), text(screen, "title"))),
                    kit::field("TextArea", "note", "Note", screen, json!(""), json!({"placeholder": "Optional: how was it solved?"})),
                ];
                let submit = view.submit("Resolve Incident", "resolve", Value::Null);
                Page::new("Resolve Incident", kit::form(fields, vec![submit]))
            }
            _ => self.incident_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let target = if verb == "resolve" { screen.clone() } else { data };
        let (path, name) = (format!("incidents/{}", segment(text(&target, "id"))), format!("#{}", text(&target, "number")));
        let state = match verb {
            "acknowledge" => {
                let message = format!("{name}: {}\n\nThis stops the escalation and shows that you work on it.", ui::clean_line(text(&target, "title"), 300));
                if !kit::confirm(ctx, "Acknowledge this incident?", &message, "Acknowledge").await? {
                    return Ok(After::Stay);
                }
                "acknowledged"
            }
            "resolve" => "resolved",
            _ => return Ok(After::Redraw),
        };
        kit::typed(screen, payload);
        let email = text(&me(api).await?, "email").to_owned();
        let words = text(&payload["formValues"], "note").trim();
        // A note that was sent before a failure is not sent again.
        if !words.is_empty() && text(screen, "noted") != words {
            change(api, Method::POST, &format!("{path}/notes"), &email, json!({"note": {"content": words}})).await?;
            screen["noted"] = json!(words);
        }
        change(api, Method::PUT, &path, &email, json!({"incident": {"type": "incident", "status": state}})).await?;
        let said = format!("Incident {name} {state}");
        Ok(if verb == "resolve" { After::Done(said, String::new()) } else { After::Changed(said, String::new()) })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&PagerDuty { api: connect(&payload["preferences"]), command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_are_grouped_and_sorted() {
        let now = when("2026-01-02T12:00:00Z").unwrap();
        let shift = |schedule: &str, policy: &str, start: Value, end: Value| {
            let schedule = if schedule.is_empty() { Value::Null } else { json!({"id": schedule, "summary": schedule}) };
            json!({"schedule": schedule, "escalation_policy": {"id": policy, "summary": policy}, "start": start, "end": end})
        };
        let rows = shifts(&json!({"oncalls": [
            shift("Б", "p1", json!("2026-01-05T00:00:00Z"), json!("2026-01-06T00:00:00Z")),
            shift("А", "p1", json!("2026-01-02T00:00:00Z"), json!("2026-01-03T00:00:00Z")),
            shift("А", "p2", json!("2026-01-02T00:00:00Z"), json!("2026-01-03T00:00:00Z")),
            shift("", "p3", Value::Null, Value::Null),
            shift("А", "p1", json!("2025-01-02T00:00:00Z"), json!("2025-01-03T00:00:00Z")),
        ]}), now);
        let seen: Vec<(&str, usize, bool)> = rows.iter().map(|r| (text(r, "schedule"), array(&r["policies"]).len(), r["current"] == true)).collect();
        assert_eq!(seen, [("", 1, true), ("А", 2, true), ("Б", 1, false)]);
        assert!(shifts(&json!({}), now).is_empty());
    }

    #[test]
    fn lengths_have_two_parts() {
        let now = when("2026-01-02T12:00:00Z").unwrap();
        for (minutes, expected) in [(0, "0m"), (59, "59m"), (60, "1h"), (200, "3h 20m"), (1440, "1d"), (1441, "1d"), (1500, "1d 1h"), (-5, "0m")] {
            assert_eq!(length(now, now + TimeDelta::minutes(minutes)), expected);
        }
    }
}
