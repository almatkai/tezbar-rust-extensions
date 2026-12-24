//! LaunchDarkly: feature flags with their targeting, and who changed them.
mod rules;
mod snippets;

use crate::kit::{self, array, copy, danger, icon, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const HOME: &str = "https://app.launchdarkly.com";
const FILTERS: [(&str, &str); 6] = [
    ("state:live", "Live"),
    ("state:deprecated", "Deprecated"),
    ("state:archived", "Archived"),
    ("type:temporary", "Temporary"),
    ("type:permanent", "Permanent"),
    ("mine", "My Flags"),
];

struct Dark {
    base: String,
    token: String,
    project: String,
    command: String,
}

fn person(value: &Value) -> String {
    let name = format!("{} {}", show(&value["firstName"]), show(&value["lastName"]));
    if name.trim().is_empty() { show(&value["email"]) } else { name.trim().to_owned() }
}

fn moment(millis: &Value) -> String {
    let at = millis.as_i64().and_then(DateTime::<Utc>::from_timestamp_millis);
    at.map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
}

/// `env/production` out of `proj/p:env/production:flag/f`.
fn part_of(entry: &Value, part: &str) -> String {
    let resources = array(&entry["target"]["resources"]).iter().filter_map(Value::as_str);
    let mut found = resources.flat_map(|r| r.split([':', ';'])).filter_map(|p| p.strip_prefix(part)?.strip_prefix('/')).filter(|v| *v != "*");
    found.next().unwrap_or_default().to_owned()
}

fn change(entry: &Value) -> Value {
    let by = if entry["member"].is_object() {
        person(&entry["member"])
    } else if entry["token"]["name"].is_string() {
        format!("Token {}", show(&entry["token"]["name"]))
    } else {
        "LaunchDarkly".into()
    };
    let flag = part_of(entry, "flag");
    let name = [show(&entry["name"]), show(&entry["target"]["name"]), flag.clone()].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "Flag".into());
    json!({
        "id": entry["_id"], "date": entry["date"], "verb": show(&entry["titleVerb"]), "name": name, "by": by, "flag": flag, "env": part_of(entry, "env"),
        "about": ui::bounded(text(entry, "description"), 4000), "comment": ui::bounded(text(entry, "comment"), 2000),
    })
}

fn verb_color(verb: &str) -> &'static str {
    let verb = verb.to_lowercase();
    if ["turned off", "deleted", "removed", "archived", "disabled"].iter().any(|w| verb.contains(w)) {
        "red"
    } else if ["turned on", "created", "added", "enabled"].iter().any(|w| verb.contains(w)) {
        "green"
    } else {
        "gray"
    }
}

/// The list is separated by commas, so none may be in a value.
fn filter(chosen: &str, me: &str, query: &str) -> String {
    let safe = |s: &str| s.replace(',', " ").trim().to_owned();
    let mut parts = vec![if chosen.starts_with("state:") { chosen.to_owned() } else { "state:live".into() }];
    if chosen.starts_with("type:") {
        parts.push(chosen.into());
    } else if chosen == "mine" {
        parts.push(format!("maintainerId:{}", safe(me)));
    } else if let Some(name) = chosen.strip_prefix("tag:") {
        parts.push(format!("tags:{}", safe(name)));
    }
    if !safe(query).is_empty() {
        parts.push(format!("query:{}", safe(query)));
    }
    parts.join(",")
}

/// Keys in the order the user made; new ones follow.
fn ordered(keys: &[String], order: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = order.iter().filter_map(Value::as_str).filter(|k| keys.iter().any(|x| x == k)).map(str::to_owned).collect();
    let rest: Vec<String> = keys.iter().filter(|k| !out.contains(k)).cloned().collect();
    out.extend(rest);
    out
}

fn short(flag: &Value) -> Value {
    let mut out = json!({"team": flag["_maintainerTeam"]["name"], "maintainer": person(&flag["_maintainer"])});
    for key in ["key", "name", "description", "kind", "creationDate", "temporary", "archived", "deprecated", "tags", "defaults"] {
        out[key] = flag[key].clone();
    }
    out["variations"] = array(&flag["variations"]).iter().take(50).map(|v| json!({"name": v["name"], "value": v["value"]})).collect();
    out
}

fn facts(flag: &Value) -> Vec<(&'static str, String)> {
    let states: Vec<&str> = [("archived", "Archived"), ("deprecated", "Deprecated"), ("temporary", "Temporary")].iter().filter(|(k, _)| flag[*k] == true).map(|(_, t)| *t).collect();
    let state = if states.is_empty() { "Live".to_owned() } else { states.join(", ") };
    vec![
        ("Key", show(&flag["key"])),
        ("State", state),
        ("Kind", kit::title_case(text(flag, "kind"))),
        ("Created", moment(&flag["creationDate"])),
        ("Tags", array(&flag["tags"]).iter().map(show).collect::<Vec<_>>().join(", ")),
        ("Maintainer", show(&flag["maintainer"])),
        ("Team", show(&flag["team"])),
    ]
}

fn flag_markdown(flag: &Value) -> String {
    let mut out = format!("## {}\n", ui::escape_markdown(&title(flag)));
    if !text(flag, "description").is_empty() {
        out.push_str(&format!("\n{}\n", ui::escape_markdown(text(flag, "description"))));
    }
    let list = array(&flag["variations"]);
    if !list.is_empty() {
        out.push_str("\n### Variations\n\n");
    }
    for i in 0..list.len() {
        let used = |key: &str| flag["defaults"][key].as_u64() == Some(i as u64);
        let note = match (used("onVariation"), used("offVariation")) {
            (true, true) => " — when on and when off",
            (true, _) => " — when on",
            (_, true) => " — when off",
            _ => "",
        };
        out.push_str(&format!("{}. {}{note}\n", i + 1, ui::escape_markdown(&rules::variation(flag, &json!(i)))));
    }
    out
}

fn title(flag: &Value) -> String {
    let name = show(&flag["name"]);
    if name.is_empty() { show(&flag["key"]) } else { name }
}

impl Dark {
    fn new(preferences: &Value, command: &str) -> Self {
        let set = |key: &str, default: &str| {
            let value = text(preferences, key).trim();
            if value.is_empty() { default.to_owned() } else { value.to_owned() }
        };
        Self { base: set("ldApiUrl", HOME).trim_end_matches('/').into(), token: set("apiToken", ""), project: set("projectKey", "default"), command: command.into() }
    }

    fn api(&self, path: &str) -> String {
        format!("{}/api/v2{path}", self.base)
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        if self.token.is_empty() {
            let link = Some(("Create a Token", "https://app.launchdarkly.com/settings/authorization"));
            return Err(Fault::setup("Add Your LaunchDarkly Token", "Create an access token that may read, and enter it in the extension settings.", link));
        }
        let request = || web::Request::get(url).header("Authorization", self.token.clone()).header("ld-api-version", "20240415");
        let reply = kit::read(request).await?;
        if reply.status == 401 {
            return Err(Fault::setup("Access Was Refused", "LaunchDarkly did not accept the token (HTTP 401). Check it, and the address of your instance, in the extension settings.", None));
        }
        if matches!(reply.status, 400 | 403 | 404) {
            let said = ui::clean_line(text(&reply.json().unwrap_or_default(), "message"), 300);
            let base = match reply.status {
                403 => "The token may not read this.",
                404 => "This was not found. The project key may be wrong; choose another project.",
                _ => "LaunchDarkly did not understand the request.",
            };
            return Err(Fault::titled("Could Not Read From LaunchDarkly", format!("{base} {said}").trim()));
        }
        Ok(reply.success()?.json()?)
    }

    /// The next page, unless it points to another server, which must not get the token.
    fn next(&self, page: &Value) -> Option<String> {
        let base = Url::parse(&self.base).ok()?;
        let next = base.join(page["_links"]["next"]["href"].as_str()?).ok()?;
        (next.origin() == base.origin()).then(|| next.into())
    }

    async fn all(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let mut url = self.api(path);
        let mut out = vec![];
        for _ in 0..10 {
            let page = self.get(&url).await?;
            out.extend_from_slice(array(&page["items"]));
            match self.next(&page) {
                Some(next) if next != url => url = next,
                _ => break,
            }
        }
        Ok(out)
    }

    async fn environments(&self, project: &str) -> Vec<Value> {
        // Names only; the keys do as well.
        let list = self.all(&format!("/projects/{}/environments?limit=100", enc(project))).await.unwrap_or_default();
        list.iter().map(|e| json!({"key": e["key"], "name": e["name"], "critical": e["critical"]})).collect()
    }

    fn flag_url(&self, project: &str, key: &str, envs: &[String], selected: &str) -> String {
        let mut url = format!("{}/projects/{}/flags/{}/targeting", self.base, enc(project), enc(key));
        for (i, env) in envs.iter().take(20).enumerate() {
            url.push_str(&format!("{}env={}", if i == 0 { '?' } else { '&' }, enc(env)));
        }
        if let Some(first) = envs.first() {
            url.push_str(&format!("&selected-env={}", enc(if selected.is_empty() { first } else { selected })));
        }
        url
    }

    fn history_url(&self, project: &str, flag: &str) -> String {
        let spec = format!("proj/{project}:env/*:flag/{}", if flag.is_empty() { "*" } else { flag });
        format!("{}/settings/history?spec={}", self.base, enc(&spec))
    }

    /// The project chosen here, or the one from the settings.
    async fn settle(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<Value, String> {
        let settings = sdk::read_store(ctx, "settings").await?;
        let chosen = text(&settings, "project");
        screen["project"] = json!(if chosen.is_empty() { &self.project } else { chosen });
        Ok(settings)
    }

    async fn saved(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), String> {
        let store = sdk::read_store(ctx, "flags").await?;
        for list in ["favorites", "recents"] {
            screen[list] = array(&store[list]).iter().filter(|f| f["project"] == screen["project"]).cloned().collect();
        }
        Ok(())
    }

    async fn load_flags(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let settings = self.settle(ctx, screen).await?;
        screen["showKeys"] = settings["showKeys"].clone();
        self.saved(ctx, screen).await?;
        if screen["filter"].is_null() {
            screen["filter"] = json!("state:live");
        }
        if screen["filter"] == "mine" && screen["me"].is_null() {
            let me = self.get(&self.api("/members/me")).await.map_err(|fault| if fault.settings { fault } else { Fault::titled("Nobody Is Behind This Token", "My Flags needs a personal token. Choose another filter.") })?;
            screen["me"] = me["_id"].clone();
        }
        let project = text(screen, "project").to_owned();
        let url = match screen["more"].as_str() {
            Some(more) if screen["appending"] == true => more.to_owned(),
            _ => {
                let filter = filter(text(screen, "filter"), text(screen, "me"), text(screen, "query"));
                self.api(&format!("/flags/{}?sort=-creationDate&limit=20&offset=0&filter={}", enc(&project), enc(&filter)))
            }
        };
        let page = self.get(&url).await?;
        screen["more"] = json!(self.next(&page));
        screen["total"] = page["totalCount"].clone();
        kit::collect(screen, array(&page["items"]).iter().map(short).collect());
        if screen["tags"].is_null() {
            // The filter by tag is an extra; without it the rest still works.
            let tags = self.get(&self.api("/tags?kind=flag&limit=100")).await.unwrap_or_default();
            screen["tags"] = array(&tags["items"]).iter().filter(|t| t.is_string()).cloned().collect();
        }
        Ok(())
    }

    async fn load_flag(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (project, key) = (text(screen, "project").to_owned(), text(screen, "key").to_owned());
        let path = format!("{}/{}", enc(&project), enc(&key));
        let raw = self.get(&self.api(&format!("/flags/{path}"))).await?;
        let mut flag = short(&raw);
        flag["environments"] = raw["environments"].clone();
        let entry = json!({"project": project, "key": key, "name": flag["name"]});
        let visited = entry.clone();
        sdk::update_store(ctx, "flags", move |store| {
            let mut list = array(&store["recents"]).to_vec();
            list.retain(|f| f["project"] != visited["project"] || f["key"] != visited["key"]);
            list.insert(0, visited);
            list.truncate(30);
            store["recents"] = json!(list);
            Ok(())
        })
        .await?;
        screen["environments"] = json!(self.environments(&project).await);
        // A missing status or name leaves out a label, nothing more.
        screen["statuses"] = self.get(&self.api(&format!("/flag-status/{path}"))).await.unwrap_or_default()["environments"].clone();
        let (mut needed, mut segments) = (Map::new(), json!({}));
        for (name, env) in flag["environments"].as_object().into_iter().flatten().take(10) {
            if rules::has_segments(env) {
                let list = self.all(&format!("/segments/{}/{}?limit=100", enc(&project), enc(name))).await.unwrap_or_default();
                segments[name] = list.iter().map(|s| (text(s, "key").to_owned(), s["name"].clone())).collect::<Map<_, _>>().into();
            }
            for before in array(&env["prerequisites"]) {
                let other = text(before, "key");
                if needed.len() < 10 && !needed.contains_key(other) {
                    let found = self.get(&self.api(&format!("/flags/{}/{}", enc(&project), enc(other)))).await.unwrap_or_default();
                    needed.insert(other.to_owned(), short(&found));
                }
            }
        }
        screen["segments"] = segments;
        screen["needed"] = needed.into();
        screen["flag"] = flag;
        self.saved(ctx, screen).await?;
        screen["order"] = sdk::read_store(ctx, "settings").await?["order"][&project].take();
        Ok(())
    }

    async fn load_changes(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["flag"].is_null() {
            self.settle(ctx, screen).await?;
        }
        let project = text(screen, "project").to_owned();
        if screen["environmentsOf"] != project {
            let names = self.environments(&project).await;
            // After a failure the next refresh tries again.
            screen["environmentsOf"] = if names.is_empty() { Value::Null } else { json!(project) };
            screen["environments"] = json!(names);
        }
        let any = |s: &str| if s.is_empty() { "*".to_owned() } else { s.to_owned() };
        let spec = format!("proj/{project}:env/{}:flag/{}", any(text(screen, "env")), any(text(screen, "flag")));
        let before = match array(&screen["rows"]).last().and_then(|r| r["date"].as_i64()) {
            Some(date) if screen["appending"] == true => format!("&before={date}"),
            _ => String::new(),
        };
        let page = self.get(&self.api(&format!("/auditlog?spec={}&limit=20{before}", enc(&spec)))).await?;
        let known: Vec<Value> = if before.is_empty() { vec![] } else { array(&screen["rows"]).iter().map(|r| r["id"].clone()).collect() };
        let rows: Vec<Value> = array(&page["items"]).iter().filter(|e| !known.contains(&e["_id"])).map(change).collect();
        screen["more"] = json!(rows.len() >= 20 && known.len() < 480);
        kit::collect(screen, rows);
        Ok(())
    }

    fn liked(screen: &Value, key: &str) -> bool {
        array(&screen["favorites"]).iter().any(|f| f["key"] == key)
    }

    /// What can be done with one flag, in the list and in its details.
    fn flag_actions(&self, screen: &Value, flag: &Value, url: &str, view: &mut View) -> Vec<String> {
        let (project, key) = (text(screen, "project"), text(flag, "key"));
        let entry = json!({"project": project, "key": key, "name": flag["name"]});
        let mut actions = vec![
            view.action("Open in LaunchDarkly", "open", url),
            copy(view, "Copy Flag Key", key, "Flag key copied"),
            copy(view, "Copy Flag URL", url, "Flag URL copied"),
        ];
        if !array(&flag["variations"]).is_empty() {
            actions.push(view.action("Show Code Samples", "push", json!({"name": "code", "flag": flag})));
        }
        actions.push(view.action(if Self::liked(screen, key) { "Remove From Favorites" } else { "Add to Favorites" }, "favorite", entry));
        actions.push(view.action("Show Change History", "push", json!({"name": "changes", "project": project, "flag": key, "title": title(flag)})));
        actions.push(view.action("Create Quicklink", "quicklink", json!({"link": url, "name": format!("LaunchDarkly: {}", title(flag))})));
        actions
    }

    fn draw_flags(&self, screen: &Value, view: &mut View) -> Page {
        let project = text(screen, "project");
        let keys_first = screen["showKeys"] == true;
        let shared = [
            view.action("Show Recent Changes", "push", json!({"name": "changes"})),
            view.action("Switch Project", "push", json!({"name": "projects"})),
            view.action(if keys_first { "Show Flag Names" } else { "Show Flag Keys" }, "toggle-keys", Value::Null),
            refresh(view),
        ];
        let forget = danger(view, "Clear Recently Viewed", "forget", Value::Null);
        let row = |flag: &Value, group: &str, view: &mut View| {
            let key = text(flag, "key");
            let mut actions = vec![view.action("Show Details", "push", json!({"name": "flag", "project": project, "key": key}))];
            actions.extend(self.flag_actions(screen, flag, &self.flag_url(project, key, &[], ""), view));
            if group == "Recently Viewed" {
                actions.push(forget.clone());
            }
            actions.extend_from_slice(&shared);
            let id = format!("{group}:{key}");
            let name = title(flag);
            let liked = Self::liked(screen, key);
            let mark = |yes: bool, name: &str, color: &str| tag(if yes { name } else { "" }, color);
            let accessories = vec![mark(flag["temporary"] == true, "Temporary", "blue"), mark(flag["deprecated"] == true, "Deprecated", "red"), mark(liked, "Favorite", "yellow")];
            let (title, subtitle) = if keys_first { (key, name.as_str()) } else { (name.as_str(), key) };
            Row { id: &id, title, subtitle, icon: icon(if group == "Recently Viewed" { "clock" } else { "tag" }, "blue"), accessories, actions, ..Row::default() }.build()
        };
        let mut children = vec![];
        if text(screen, "query").is_empty() && screen["filter"] == "state:live" {
            let liked: Vec<Value> = array(&screen["favorites"]).iter().take(50).map(|f| row(f, "Favorites", view)).collect();
            let recent = array(&screen["recents"]).iter().filter(|f| !Self::liked(screen, text(f, "key")));
            let recent: Vec<Value> = recent.take(5).map(|f| row(f, "Recently Viewed", view)).collect();
            children.extend([("Favorites", liked), ("Recently Viewed", recent)].into_iter().filter(|(_, r)| !r.is_empty()).map(|(t, r)| ui::section(t, r)));
        }
        let rows: Vec<Value> = array(&screen["rows"]).iter().map(|f| row(f, "Flags", view)).collect();
        if rows.is_empty() && children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Flags Found", &format!("Nothing in the project {project} fits. Change the search, the filter or the project."), &shared));
        } else if !rows.is_empty() {
            let mut section = ui::section("Feature Flags", rows);
            section["props"]["subtitle"] = json!(show(&screen["total"]));
            children.push(section);
        }
        let tags: Vec<(String, &str)> = array(&screen["tags"]).iter().filter_map(Value::as_str).map(|t| (format!("tag:{t}"), t)).collect();
        let options: Vec<(&str, &str)> = FILTERS.into_iter().chain(tags.iter().map(|(v, t)| (v.as_str(), *t))).collect();
        let picker = kit::choice(view, "Filter", "filter", text(screen, "filter"), true, &options);
        let props = json!({
            "searchBarAccessory": picker, "searchBarPlaceholder": format!("Search flags in {project}"), "searchText": screen["query"],
            "__hasServerSearch": true, "filtering": false, "pagination": {"hasMore": screen["more"].is_string()},
        });
        Page::new(format!("Feature Flags: {project}"), kit::list(children, props))
    }

    fn draw_flag(&self, screen: &Value, view: &mut View) -> Page {
        let flag = &screen["flag"];
        let (project, key) = (text(screen, "project"), text(screen, "key"));
        let again = refresh(view);
        let found: Vec<String> = flag["environments"].as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect();
        let envs = ordered(&found, array(&screen["order"]));
        let mut about = flag.clone();
        about["environments"] = Value::Null;
        let mut actions = self.flag_actions(screen, &about, &self.flag_url(project, key, &envs, ""), view);
        actions.push(again.clone());
        let mut head = Row { id: "flag", title: "About This Flag", icon: icon("info-01", "blue"), actions, ..Row::default() }.build();
        kit::aside(&mut head, &flag_markdown(flag), &facts(flag));
        let mut rows = vec![];
        for (i, name) in envs.iter().enumerate().take(kit::ROWS) {
            let env = &flag["environments"][name];
            let known = array(&screen["environments"]).iter().find(|e| e["key"] == **name).unwrap_or(&Value::Null);
            let label = [show(&known["name"]), show(&env["_environmentName"]), name.clone()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            let status = &screen["statuses"][name];
            let mut actions = self.flag_actions(screen, &about, &self.flag_url(project, key, &envs, name), view);
            actions.push(copy(view, "Copy Environment Key", name, "Environment key copied"));
            if i > 0 {
                actions.push(view.action("Move Up", "move", json!({"envs": envs, "from": i, "to": i - 1})));
            }
            if i + 1 < envs.len() {
                actions.push(view.action("Move Down", "move", json!({"envs": envs, "from": i, "to": i + 1})));
            }
            actions.push(again.clone());
            let on = env["on"] == true;
            let state = text(status, "name");
            let color = match state { "active" => "green", "new" => "blue", "launched" => "purple", _ => "orange" };
            let accessories = vec![tag(if known["critical"] == true { "Critical" } else { "" }, "red"), tag(kit::title_case(state), color), tag(if on { "On" } else { "Off" }, if on { "green" } else { "gray" })];
            let mut item = Row { id: name, title: &label, icon: icon(if on { "circle-filled" } else { "circle" }, if on { "green" } else { "gray" }), accessories, actions, ..Row::default() }.build();
            let hint = match state {
                "active" => "Requested in the last 7 days",
                "new" => "New and not requested yet",
                "launched" => "Everyone gets the same; the flag can go",
                "inactive" => "Not requested in the last 7 days",
                _ => "",
            };
            let mut facts = vec![
                ("Key", name.clone()),
                ("Use", hint.to_owned()),
                ("Last Requested", kit::stamp(text(status, "lastRequested"))),
                ("When On", rules::outcome(flag, &env["fallthrough"])),
                ("When Off", rules::variation(flag, &env["offVariation"])),
                ("Exceptions", format!("{} targets, {} rules", rules::targets(env).len(), array(&env["rules"]).len())),
            ];
            for before in array(&env["prerequisites"]).iter().take(20) {
                let other = &screen["needed"][text(before, "key")];
                let other_name = if text(other, "name").is_empty() { text(before, "key") } else { text(other, "name") };
                let value = if array(&other["variations"]).is_empty() { format!("variation {}", before["variation"].as_u64().unwrap_or(0) + 1) } else { rules::variation(other, &before["variation"]) };
                facts.push(("Needs", format!("{other_name} to be {value}")));
            }
            facts.push(("Last Changed", moment(&env["lastModified"])));
            kit::aside(&mut item, &rules::markdown(flag, env, &screen["segments"][name]), &facts);
            rows.push(item);
        }
        let children = vec![ui::section("Flag", vec![head]), ui::section("Environments", rows)];
        Page::new(title(flag), kit::list(children, json!({"isShowingDetail": true, "filtering": false})))
    }

    fn draw_changes(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let (project, flag) = (text(screen, "project"), text(screen, "flag"));
        let mut shared = vec![again];
        if flag.is_empty() {
            shared.insert(0, view.action("Switch Project", "push", json!({"name": "projects"})));
        }
        let envs = array(&screen["environments"]);
        let name_of = |key: &str| envs.iter().find(|e| e["key"] == key).map(|e| show(&e["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| key.to_owned());
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|c| {
                let (verb, name, by) = (text(c, "verb"), text(c, "name"), text(c, "by"));
                let env = name_of(text(c, "env"));
                let line = format!("{verb} {name}").trim().to_owned();
                let which = if flag.is_empty() { text(c, "flag") } else { flag };
                let url = self.history_url(project, which);
                let mut actions = vec![view.action("Open History in LaunchDarkly", "open", url)];
                if flag.is_empty() && !which.is_empty() {
                    actions.push(view.action("Show Flag", "push", json!({"name": "flag", "project": project, "key": which})));
                }
                actions.push(copy(view, "Copy Summary", &format!("{line}\n{} by {by}", moment(&c["date"])), "Summary copied"));
                actions.extend_from_slice(&shared);
                let keywords = vec![by.to_owned(), env.clone(), which.to_owned()];
                let accessories = vec![tag(env.clone(), verb_color(verb))];
                let mut item = Row { id: text(c, "id"), title: &line, subtitle: by, icon: icon("clock", verb_color(verb)), accessories, keywords, actions }.build();
                let mut markdown = format!("## {}\n\n{}\n", ui::escape_markdown(&line), ui::escape_markdown(text(c, "about")));
                if !text(c, "comment").is_empty() {
                    markdown.push_str(&format!("\n**Comment:** {}\n", ui::escape_markdown(text(c, "comment"))));
                }
                kit::aside(&mut item, &markdown, &[("By", by.to_owned()), ("When", moment(&c["date"])), ("Environment", env), ("Flag", which.to_owned())]);
                item
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Changes", "Nothing was changed here, or the token may not read the history.", &shared));
        }
        let options: Vec<(&str, &str)> = std::iter::once(("", "All Environments")).chain(envs.iter().map(|e| (text(e, "key"), text(e, "name")))).collect();
        let picker = kit::choice(view, "Environment", "env", text(screen, "env"), true, &options);
        let title = if flag.is_empty() { format!("Recent Changes: {project}") } else { format!("Changes of {}", show(&screen["title"])) };
        let props = json!({"isShowingDetail": true, "searchBarAccessory": picker, "searchBarPlaceholder": "Find a change", "pagination": {"hasMore": screen["more"] == true}, "filtering": self.command == "recent-changes"});
        Page::new(title, kit::list(children, props))
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let reset = view.action("Use Project From Settings", "project", json!({"key": "", "name": self.project}));
        let query = text(screen, "query").to_lowercase();
        let fits = |p: &&Value| query.is_empty() || format!("{} {}", text(p, "name"), text(p, "key")).to_lowercase().contains(&query);
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .filter(fits)
            .take(200)
            .map(|p| {
                let key = text(p, "key");
                let now = screen["project"] == key;
                let url = format!("{}/projects/{}/flags", self.base, enc(key));
                let actions = vec![view.action("Use This Project", "project", p.clone()), view.action("Open in LaunchDarkly", "open", url), reset.clone(), again.clone()];
                let accessories = vec![tag(if now { "Current" } else { "" }, "green")];
                Row { id: key, title: text(p, "name"), subtitle: key, icon: icon("folder", if now { "green" } else { "gray" }), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Projects Found", "Try another word. Only projects this token may see are listed.", &[reset, again]));
        }
        Page::new("Switch Project", kit::list(children, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Find a project"})))
    }

    fn draw_code(screen: &Value, view: &mut View) -> Page {
        let flag = &screen["flag"];
        let rows = snippets::LANGUAGES
            .iter()
            .map(|(id, name)| {
                let code = snippets::code(flag, id);
                let actions = vec![copy(view, "Copy Code", &code, "Code copied")];
                let mut item = Row { id, title: name, icon: icon("code", "blue"), actions, ..Row::default() }.build();
                kit::aside(&mut item, &kit::code(&code, 20_000), &[]);
                item
            })
            .collect();
        Page::new(format!("Code for {}", title(flag)), kit::list(rows, json!({"isShowingDetail": true, "filtering": false})))
    }
}

impl App for Dark {
    fn home(&self, _payload: &Value) -> Value {
        if self.command == "recent-changes" { json!({"name": "changes"}) } else { json!({"name": "flags", "server": true, "query": ""}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "flag" => self.load_flag(ctx, screen).await,
            "changes" => self.load_changes(ctx, screen).await,
            "projects" => {
                self.settle(ctx, screen).await?;
                // A search only narrows what is there. The text left from the screen below is not one.
                if screen["server"] != true || screen["rows"].is_null() {
                    let rows = self.all("/projects?limit=100&sort=name").await?;
                    screen["rows"] = rows.iter().map(|p| json!({"key": p["key"], "name": p["name"]})).collect();
                    screen["server"] = json!(true);
                }
                Ok(())
            }
            "code" => Ok(()),
            _ => self.load_flags(ctx, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "flag" => self.draw_flag(screen, view),
            "changes" => self.draw_changes(screen, view),
            "projects" => self.draw_projects(screen, view),
            "code" => Self::draw_code(screen, view),
            _ => self.draw_flags(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "favorite" => {
                let name = title(&data);
                let entry = data.clone();
                let store = sdk::update_store(ctx, "flags", move |store| {
                    let mut list = array(&store["favorites"]).to_vec();
                    let before = list.len();
                    list.retain(|f| f["project"] != data["project"] || f["key"] != data["key"]);
                    if list.len() == before {
                        list.push(data);
                    }
                    store["favorites"] = json!(list);
                    Ok(())
                })
                .await?;
                let added = array(&store["favorites"]).contains(&entry);
                self.saved(ctx, screen).await?;
                Ok(After::Said(if added { "Added to Favorites" } else { "Removed From Favorites" }.into(), name))
            }
            "forget" => {
                let project = screen["project"].clone();
                sdk::update_store(ctx, "flags", move |store| {
                    store["recents"] = array(&store["recents"]).iter().filter(|f| f["project"] != project).cloned().collect();
                    Ok(())
                })
                .await?;
                self.saved(ctx, screen).await?;
                Ok(After::Redraw)
            }
            "toggle-keys" => {
                let keys = screen["showKeys"] != true;
                screen["showKeys"] = json!(keys);
                sdk::update_store(ctx, "settings", move |store| {
                    store["showKeys"] = json!(keys);
                    Ok(())
                })
                .await?;
                Ok(After::Redraw)
            }
            "project" => {
                let name = show(&data["name"]);
                sdk::update_store(ctx, "settings", move |store| {
                    store["project"] = data["key"].clone();
                    Ok(())
                })
                .await?;
                Ok(After::Done("Project Changed".into(), name))
            }
            "move" => {
                let mut envs = array(&data["envs"]).to_vec();
                let place = |key: &str| data[key].as_u64().map_or(usize::MAX, |n| n as usize);
                let (from, to) = (place("from"), place("to"));
                if from < envs.len() && to < envs.len() {
                    envs.swap(from, to);
                }
                screen["order"] = json!(envs);
                let project = text(screen, "project").to_owned();
                sdk::update_store(ctx, "settings", move |store| {
                    if !store["order"].is_object() {
                        store["order"] = json!({});
                    }
                    store["order"][project] = json!(envs);
                    Ok(())
                })
                .await?;
                Ok(After::Redraw)
            }
            "quicklink" => {
                let name = ui::clean_line(text(&data, "name"), 200);
                let reply = ctx.host("host.quicklinks.create", json!({"link": data["link"], "name": name})).await?;
                let made = reply["status"] == "created";
                Ok(if made { After::Said("Quicklink Created".into(), name) } else { After::Stay })
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dark::new(&payload["preferences"], command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_cannot_be_extended_by_a_search() {
        assert_eq!(filter("state:archived", "", " a,b "), "state:archived,query:a b");
        assert_eq!(filter("mine", "m1", ""), "state:live,maintainerId:m1");
        assert_eq!(filter("tag:тег 🏷", "", "x"), "state:live,tags:тег 🏷,query:x");
        assert_eq!(filter("type:temporary", "", ","), "state:live,type:temporary");
    }

    #[test]
    fn changes_name_who_did_what() {
        let entry = json!({"_id": "1", "date": 0, "titleVerb": "turned on the flag", "name": "Чек 🧾", "member": {"firstName": "Ann", "lastName": ""},
            "target": {"resources": ["proj/p:env/*:flag/f;t", "proj/p:env/prod:flag/f"]}});
        let made = change(&entry);
        assert_eq!((text(&made, "by"), text(&made, "env"), text(&made, "flag")), ("Ann", "prod", "f"));
        assert_eq!(text(&change(&json!({"token": {"name": "ci"}})), "by"), "Token ci");
        assert_eq!((text(&change(&Value::Null), "by"), text(&change(&Value::Null), "name")), ("LaunchDarkly", "Flag"));
        assert_eq!([verb_color("Turned off"), verb_color("created"), verb_color("")], ["red", "green", "gray"]);
    }

    #[test]
    fn links_and_order() {
        let dark = Dark::new(&json!({"ldApiUrl": "https://app.eu.launchdarkly.com/"}), "list-feature-flags");
        let keys = ["b".to_owned(), "a".into(), "c".into()];
        let envs = ordered(&keys, &[json!("c"), json!("gone")]);
        assert_eq!(envs, ["c", "b", "a"]);
        assert_eq!(dark.flag_url("p 1", "f/x", &envs[..2], "b"), "https://app.eu.launchdarkly.com/projects/p%201/flags/f%2Fx/targeting?env=c&env=b&selected-env=b");
        assert_eq!(dark.project, "default");
        assert!(dark.next(&json!({"_links": {"next": {"href": "https://evil.example/x"}}})).is_none());
        assert_eq!(dark.next(&json!({"_links": {"next": {"href": "/api/v2/flags/p?offset=20"}}})).as_deref(), Some("https://app.eu.launchdarkly.com/api/v2/flags/p?offset=20"));
    }
}
