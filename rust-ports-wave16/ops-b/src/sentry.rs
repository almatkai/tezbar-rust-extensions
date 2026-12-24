//! Sentry: unresolved issues with their last event, and releases.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, note, tag, text, After, App, Fault, Page, Row, View},
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const CLOUD: &str = "https://sentry.io";
/// Organizations with their data in the EU are only visible here.
const CLOUD_EU: &str = "https://de.sentry.io";
const SCOPES: &str = "The token needs at least the scopes event:write, project:read and org:read.";

struct Sentry<'a> {
    preferences: &'a Value,
    command: &'a str,
}

/// The cursor of the next page from a `Link` header, if there is one with results.
fn next(link: &str) -> Option<&str> {
    let part = link.split(',').find(|p| p.contains("rel=\"next\"") && p.contains("results=\"true\""))?;
    let cursor = part.split_once("cursor=\"")?.1.split('"').next()?;
    Some(cursor).filter(|c| !c.is_empty())
}

/// 1234 as "1.2K". Sentry sends the number of events as text.
fn compact(value: &Value) -> String {
    let Ok(number) = id(value).parse::<u64>() else { return String::new() };
    let short = |size: u64, unit: &str| {
        let tenths = number / (size / 10);
        if tenths.is_multiple_of(10) || tenths >= 1000 { format!("{}{unit}", tenths / 10) } else { format!("{}.{}{unit}", tenths / 10, tenths % 10) }
    };
    match number {
        0..=999 => number.to_string(),
        1000..=999_999 => short(1000, "K"),
        1_000_000..=999_999_999 => short(1_000_000, "M"),
        _ => short(1_000_000_000, "B"),
    }
}

fn line(raw: &Value) -> String {
    let words = match raw {
        Value::Object(_) | Value::Array(_) => raw.to_string(),
        other => kit::show(other),
    };
    ui::escape_markdown(&ui::clean_line(&words, 500))
}

/// A heading, where the values are, and which values: field and label.
type Group<'a> = (&'a str, &'a Value, &'a [(&'a str, &'a str)]);

/// The last event as Markdown: where it happened, who saw it and what came before.
fn event(event: &Value) -> String {
    let mut out = String::new();
    let entries = array(&event["entries"]);
    let values = |kind: &str| entries.iter().filter(|e| e["type"] == kind).flat_map(|e| array(&e["data"]["values"])).collect::<Vec<_>>();
    // The last exception is the one that was thrown; the others caused it.
    for exception in values("exception").into_iter().rev() {
        let kind = [&exception["type"], &exception["value"]].map(line).into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(": ");
        let frames = array(&exception["stacktrace"]["frames"]);
        let own: Vec<&Value> = frames.iter().filter(|f| f["inApp"] == true).collect();
        // Without code of the app the other frames are better than nothing.
        let frames = if own.is_empty() { frames.iter().collect() } else { own };
        out.push_str(&format!("## Exception\n\n**{kind}**\n\n"));
        for frame in frames.iter().rev().take(30) {
            let place = [&frame["filename"], &frame["lineNo"]].map(line).into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(":");
            let function = Some(line(&frame["function"])).filter(|f| !f.is_empty()).unwrap_or_else(|| "?".into());
            out.push_str(&format!("- {function} _({place})_\n"));
        }
        out.push('\n');
    }
    let groups: [Group; 5] = [
        ("User", &event["user"], &[("ID", "id"), ("Name", "name"), ("Email", "email"), ("IP Address", "ip_address")]),
        ("App", &event["contexts"]["app"], &[("Name", "app_name"), ("Version", "app_version"), ("Identifier", "app_identifier")]),
        ("Device", &event["contexts"]["device"], &[("Family", "family"), ("Model", "model")]),
        ("Operating System", &event["contexts"]["os"], &[("Name", "name"), ("Version", "version"), ("Build", "build")]),
        ("SDK", &event["sdk"], &[("Name", "name"), ("Version", "version")]),
    ];
    for (title, value, fields) in groups {
        let lines: String = fields.iter().filter(|(_, f)| !line(&value[*f]).is_empty()).map(|(name, f)| format!("- **{name}:** {}\n", line(&value[*f]))).collect();
        if !lines.is_empty() {
            out.push_str(&format!("## {title}\n\n{lines}\n"));
        }
    }
    let mut crumbs = values("breadcrumbs");
    crumbs.sort_by_key(|c| std::cmp::Reverse(kit::when(text(c, "timestamp"))));
    if !crumbs.is_empty() {
        out.push_str("## Breadcrumbs\n\n");
    }
    for crumb in crumbs.iter().take(50) {
        let data = &crumb["data"];
        let what = if data["method"].is_string() && data["url"].is_string() {
            [&data["method"], &data["url"], &data["status_code"]].map(line).join(" ")
        } else {
            [&crumb["message"], if crumb["message"].is_string() { &Value::Null } else { data }].map(line).join(" ")
        };
        let time = ui::escape_markdown(&kit::stamp(text(crumb, "timestamp")));
        out.push_str(&format!("- **{time}** {} _({})_\n", what.trim(), line(&crumb["category"])));
    }
    out
}

fn issue(raw: &Value) -> Value {
    json!({
        "id": raw["id"], "title": ui::clean_line(text(raw, "title"), 500), "short": raw["shortId"], "level": raw["level"], "culprit": raw["culprit"],
        "count": compact(&raw["count"]), "users": raw["userCount"], "seen": raw["lastSeen"], "first": raw["firstSeen"], "url": raw["permalink"],
        "assignee": raw["assignedTo"]["name"], "project": raw["project"]["id"],
    })
}

impl Sentry<'_> {
    fn api(&self, base: &str) -> Result<Api, Fault> {
        let site = if base == CLOUD_EU { CLOUD } else { base };
        let link = format!("{site}/settings/account/api/auth-tokens/");
        let key = api::key(self.preferences, "token", "Sentry", "auth token", Some(("Create a Token", &link)))?;
        Ok(Api::new("Sentry", base, &key, vec![("Authorization", format!("Bearer {key}")), ("Accept", "application/json".into())]))
    }

    /// Every fault about the token says how to make a good one.
    fn explain(&self, fault: Fault, base: &str) -> Fault {
        if fault.title != "Key Not Accepted" && fault.title != "Not Allowed" {
            return fault;
        }
        let site = if base == CLOUD_EU { CLOUD } else { base };
        Fault { message: format!("{} {SCOPES}", fault.message), link: Some(Box::new(("Open Token Settings".into(), format!("{site}/settings/account/api/auth-tokens/")))), ..fault }
    }

    async fn projects_at(&self, base: &str) -> Result<Vec<Value>, Fault> {
        let api = self.api(base)?;
        let (mut rows, mut cursor) = (vec![], String::new());
        for _ in 0..10 {
            let reply = api.send(api.request(Method::GET, &format!("api/0/projects/{cursor}")), false).await.map_err(|f| self.explain(f, base))?;
            cursor = reply.header("link").and_then(next).map(|c| format!("?cursor={}", segment(c))).unwrap_or_default();
            let answer = api.answer(reply)?;
            let projects = answer.as_array().ok_or("Sentry sent something that is not a list of projects.")?;
            rows.extend(projects.iter().map(|p| {
                let (org, slug) = (text(&p["organization"], "slug"), text(p, "slug"));
                json!({"key": format!("{base} {org}/{slug}"), "name": format!("{org}/{slug}"), "id": id(&p["id"]), "org": org, "slug": slug, "base": base})
            }));
            if cursor.is_empty() {
                break;
            }
        }
        Ok(rows)
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        let given = text(self.preferences, "url").trim();
        let base = if given.is_empty() { CLOUD.to_owned() } else { api::address(given, "Sentry")? };
        let mut rows = if base == CLOUD {
            // A token usually belongs to one region, and the other one refuses it.
            match tokio::join!(self.projects_at(CLOUD_EU), self.projects_at(CLOUD)) {
                (Ok(eu), Ok(us)) => [eu, us].concat(),
                (Ok(rows), Err(_)) | (Err(_), Ok(rows)) => rows,
                (Err(_), Err(fault)) => return Err(fault),
            }
        } else {
            self.projects_at(&base).await?
        };
        // Both regions may know the same project.
        let mut seen = std::collections::HashSet::new();
        rows.retain(|r| seen.insert((id(&r["id"]), text(r, "name").to_owned())));
        rows.sort_by_cached_key(|r| text(r, "name").to_lowercase());
        Ok(rows)
    }

    async fn list(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["appending"] != true {
            let projects = self.projects().await?;
            let wanted = Some(text(screen, "project").to_owned()).filter(|p| !p.is_empty());
            let wanted = match wanted {
                Some(project) => project,
                None => kit::remembered(ctx, "project").await,
            };
            let chosen = projects.iter().find(|p| text(p, "key") == wanted).or(projects.first()).cloned();
            screen["projects"] = json!(projects);
            screen["rows"] = json!([]);
            screen["chosen"] = json!(chosen);
        }
        let project = screen["chosen"].clone();
        if project.is_null() {
            return Ok(());
        }
        let base = text(&project, "base");
        let api = self.api(base)?;
        let mut path = if self.command == "releases" {
            format!("api/0/organizations/{}/releases/?project={}&health=1&flatten=1&sort=date", segment(text(&project, "org")), segment(text(&project, "id")))
        } else {
            format!("api/0/projects/{}/{}/issues/?query=is%3Aunresolved", segment(text(&project, "org")), segment(text(&project, "slug")))
        };
        if screen["appending"] == true {
            path.push_str(&format!("&cursor={}", segment(text(screen, "next"))));
        }
        let reply = api.send(api.request(Method::GET, &path), false).await.map_err(|f| self.explain(f, base))?;
        let cursor = reply.header("link").and_then(next).map(str::to_owned);
        let answer = api.answer(reply)?;
        let found = answer.as_array().ok_or("Sentry sent something that is not a list.")?;
        let release = |r: &Value| json!({
            "version": r["version"], "short": r["shortVersion"], "new": r["newGroups"],
            "at": if r["dateReleased"].is_string() { &r["dateReleased"] } else { &r["dateCreated"] },
            "free": r["projects"][0]["healthData"]["crashFreeSessions"],
        });
        let rows: Vec<Value> = found.iter().map(if self.command == "releases" { &release as &(dyn Fn(&Value) -> Value + Sync) } else { &issue }).collect();
        screen["more"] = json!(cursor.is_some() && !rows.is_empty());
        screen["next"] = json!(cursor);
        kit::collect(screen, rows);
        Ok(())
    }

    /// The dropdown of projects, and what to say when there are none.
    fn frame(&self, screen: &Value, view: &mut View, title: &str, window: &kit::Window, rows: Vec<Value>) -> Page {
        let projects = array(&screen["projects"]);
        let options: Vec<(&str, &str)> = projects.iter().map(|p| (text(p, "key"), text(p, "name"))).collect();
        let children = if projects.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![ui::empty("List.EmptyView", "No Projects", "This token gives access to no project.", &refresh)]
        } else if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![window.nothing(&format!("No {title}"), "There is nothing to show for this project.", &refresh)]
        } else {
            vec![kit::section(title, window.total, rows)]
        };
        let mut extra = json!({});
        if !options.is_empty() {
            extra["searchBarAccessory"] = kit::choice(view, "Project", "project", text(&screen["chosen"], "key"), "project", &options);
        }
        Page::new(title, window.list(&format!("Search {}", title.to_lowercase()), children, extra))
    }

    fn issue_actions(&self, row: &Value, project: &Value, details: bool, view: &mut View) -> Vec<String> {
        let mut actions = vec![];
        if details {
            actions.push(view.action("Show Details", "push", json!({"kind": "issue", "issue": row, "project": project})));
        }
        actions.push(view.action("Open in Browser", "open", text(row, "url")));
        actions.push(view.action("Assign To…", "push", json!({"kind": "assign", "issue": row, "project": project})));
        actions.push(kit::copy(view, "Copy Link", text(row, "url"), "Link copied"));
        actions.push(kit::copy(view, "Copy Short ID", text(row, "short"), "Short ID copied"));
        actions.push(kit::refresh(view));
        actions
    }

    fn issues(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |i| ["title", "short", "culprit", "assignee", "level"].map(|k| text(i, k)).join(" "));
        let rows = window.rows.iter().map(|row| {
            let color = match text(row, "level") {
                "fatal" => "red",
                "error" => "orange",
                "warning" => "yellow",
                "info" => "blue",
                "debug" => "purple",
                _ => "secondaryText",
            };
            let users = compact(&row["users"]);
            let accessories = vec![
                note(text(row, "assignee")),
                note(if text(row, "count").is_empty() { String::new() } else { format!("{} events", text(row, "count")) }),
                note(if users.is_empty() || users == "0" { String::new() } else { format!("{users} users") }),
                note(kit::since(text(row, "seen"), Utc::now())),
            ];
            let actions = self.issue_actions(row, &screen["chosen"], true, view);
            Row { id: text(row, "id"), title: text(row, "title"), subtitle: text(row, "short"), icon: kit::icon("circle", color), accessories, actions, ..Row::default() }.build()
        }).collect();
        self.frame(screen, view, "Unresolved Issues", &window, rows)
    }

    fn releases(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |r| format!("{} {}", text(r, "version"), text(r, "short")));
        let project = &screen["chosen"];
        let rows = window.rows.iter().map(|release| {
            let version = text(release, "version");
            let url = format!("{}/organizations/{}/releases/{}/?project={}", text(project, "base"), segment(text(project, "org")), segment(version), segment(text(project, "id")));
            let new = release["new"].as_u64().unwrap_or(0);
            let free = release["free"].as_f64();
            let color = match free {
                Some(rate) if rate >= 99.0 => "green",
                Some(rate) if rate >= 95.0 => "yellow",
                Some(_) => "red",
                None => "secondaryText",
            };
            let accessories = vec![
                tag(if new > 0 { format!("{new} new issues") } else { String::new() }, "orange"),
                tag(free.map(|rate| format!("{rate:.2}% crash-free")).unwrap_or_default(), color),
                note(kit::stamp(text(release, "at"))),
            ];
            let actions = vec![
                view.action("Open in Browser", "open", url.as_str()),
                kit::copy(view, "Copy Link", &url, "Link copied"),
                kit::copy(view, "Copy Version", version, "Version copied"),
                kit::refresh(view),
            ];
            let title = if text(release, "short").is_empty() { version } else { text(release, "short") };
            Row { id: version, title, icon: kit::icon("square", "blue"), accessories, actions, ..Row::default() }.build()
        }).collect();
        self.frame(screen, view, "Releases", &window, rows)
    }
}

impl App for Sentry<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind != "issue" && kind != "assign" {
            return self.list(ctx, screen).await;
        }
        let base = text(&screen["project"], "base").to_owned();
        let api = self.api(&base)?;
        let path = format!("api/0/issues/{}/", segment(text(&screen["issue"], "id")));
        if kind == "assign" {
            let path = format!("api/0/organizations/{}/users/?project={}", segment(text(&screen["project"], "org")), segment(&id(&screen["issue"]["project"])));
            let answer = api.get(&path).await.map_err(|f| self.explain(f, &base))?;
            let people = answer.as_array().ok_or("Sentry sent something that is not a list of people.")?;
            // Invited people have no account yet, and nothing can be assigned to them.
            screen["rows"] = people.iter().filter(|p| !id(&p["user"]["id"]).is_empty()).map(|p| json!({"id": id(&p["user"]["id"]), "name": p["name"], "email": p["email"]})).collect();
            return Ok(());
        }
        let latest = format!("{path}events/latest/");
        let (details, latest) = tokio::join!(api.get(&path), api.get(&latest));
        screen["issue"] = issue(&details.map_err(|f| self.explain(f, &base))?);
        // An old issue may have no event left.
        let latest = latest.or_else(|fault| if fault.title == "Not Found" { Ok(Value::Null) } else { Err(fault) })?;
        screen["markdown"] = json!(event(&latest));
        let tags = array(&latest["tags"]).iter().map(|t| json!([t["key"], t["value"]]));
        screen["tags"] = tags.take(40).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let issue = &screen["issue"];
        match text(screen, "kind") {
            "issue" => {
                let actions = self.issue_actions(issue, &screen["project"], false, view);
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(issue, "title")), text(screen, "markdown"));
                let mut rows = vec![
                    ("Events", text(issue, "count").to_owned()),
                    ("Users", compact(&issue["users"])),
                    ("First Seen", kit::stamp(text(issue, "first"))),
                    ("Last Seen", kit::stamp(text(issue, "seen"))),
                    ("Assignee", Some(text(issue, "assignee")).filter(|a| !a.is_empty()).unwrap_or("Nobody").to_owned()),
                ];
                rows.extend(array(&screen["tags"]).iter().map(|t| (t[0].as_str().unwrap_or_default(), kit::show(&t[1]))));
                Page::new(text(issue, "short"), kit::detail(&markdown, &rows, actions))
            }
            "assign" => {
                let window = kit::window(screen, array(&screen["rows"]), |p| format!("{} {}", text(p, "name"), text(p, "email")));
                let rows: Vec<Value> = window.rows.iter().map(|person| {
                    let actions = vec![view.action("Assign Issue", "assign", json!({"id": person["id"], "name": person["name"]})), kit::refresh(view)];
                    Row { id: text(person, "id"), title: text(person, "name"), subtitle: text(person, "email"), icon: kit::icon("person", "blue"), actions, ..Row::default() }.build()
                }).collect();
                let children = if rows.is_empty() {
                    let refresh = [kit::refresh(view)];
                    vec![window.nothing("No People", "Nobody can be found for this project.", &refresh)]
                } else {
                    vec![kit::section("People", window.total, rows)]
                };
                Page::new(format!("Assign {}", text(issue, "short")), window.list("Search people", children, json!({})))
            }
            "releases" => self.releases(screen, view),
            _ => self.issues(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "project" => {
                screen["project"] = payload["formValues"]["value"].clone();
                kit::remember(ctx, "project", &screen["project"]).await;
                Ok(After::Reload)
            }
            "assign" => {
                let (short, name) = (text(&screen["issue"], "short"), ui::clean_line(text(&data, "name"), 200));
                let message = format!("{short} will be assigned to {name}. Sentry may send them a notification.");
                if !kit::confirm(ctx, "Assign this issue?", &message, "Assign").await? {
                    return Ok(After::Stay);
                }
                let base = text(&screen["project"], "base");
                let api = self.api(base)?;
                let path = format!("api/0/issues/{}/", segment(text(&screen["issue"], "id")));
                api.write(Method::PUT, &path, Some(json!({"assignedTo": data["id"]}))).await.map_err(|f| self.explain(f, base))?;
                Ok(After::Done("Issue assigned".into(), format!("{short} to {name}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sentry { preferences: &payload["preferences"], command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_next_page_with_results_counts() {
        let link = |results: &str| format!("<https://x/?a=1,2&cursor=0:0:1>; rel=\"previous\"; results=\"false\"; cursor=\"0:0:1\", <https://x/?cursor=0:100:0>; rel=\"next\"; results=\"{results}\"; cursor=\"0:100:0\"");
        assert_eq!(next(&link("true")), Some("0:100:0"));
        assert_eq!((next(&link("false")), next(""), next("rel=\"next\"; results=\"true\"")), (None, None, None));
    }

    #[test]
    fn counts_are_short() {
        for (value, expected) in [(json!("12"), "12"), (json!(1000), "1K"), (json!("1234"), "1.2K"), (json!(150_300), "150K"), (json!(2_500_000), "2.5M"), (json!(null), ""), (json!("x"), "")] {
            assert_eq!(compact(&value), expected);
        }
    }

    #[test]
    fn an_event_shows_own_frames_first_and_escapes() {
        let shown = event(&json!({
            "entries": [
                {"type": "exception", "data": {"values": [{"type": "TypeError", "value": "<b>плохо</b>", "stacktrace": {"frames": [
                    {"function": "outer", "filename": "a.js", "lineNo": 1, "inApp": true},
                    {"function": "lib", "filename": "lib.js", "lineNo": 2, "inApp": false},
                    {"function": "inner", "filename": "b.js", "lineNo": 3, "inApp": true}]}}]}},
                {"type": "breadcrumbs", "data": {"values": [
                    {"timestamp": "2026-01-01T00:00:00Z", "category": "http", "data": {"method": "GET", "url": "/x", "status_code": 500}},
                    {"timestamp": "2026-01-01T00:00:01Z", "category": "ui", "message": "click"}]}},
            ],
            "user": {"id": 7, "email": null}, "contexts": {"os": {"name": "Windows"}},
        }));
        let at = |part: &str| shown.find(part).unwrap_or_else(|| panic!("{part}: {shown}"));
        assert!(at("inner") < at("outer") && !shown.contains("lib"));
        assert!(at("click") < at("GET /x 500") && !shown.contains("<b>") && at("**ID:** 7") > 0 && !shown.contains("Email"));
        assert_eq!(event(&Value::Null), "");
    }
}
