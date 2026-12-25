//! Jira Cloud search: issues, boards, filters and projects, with the icons of the site.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const TOKENS: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
const ICON_LIMIT: usize = 64 * 1024;
const FILTERS: [(&str, &str, &str); 4] = [
    ("allIssues", "All Issues", ""),
    ("issuesInOpenSprints", "Issues in Open Sprints", "sprint IN openSprints()"),
    ("myIssues", "My Issues", "assignee = currentUser()"),
    ("myIssuesInOpenSprints", "My Issues in Open Sprints", "assignee = currentUser() AND sprint IN openSprints()"),
];

/// `https://<host>` from what was typed as the domain.
fn site(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let bare = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://")).unwrap_or(raw);
    let host = bare.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains('@') {
        return None;
    }
    let host = if host.contains('.') { host.to_owned() } else { format!("{host}.atlassian.net") };
    let url = url::Url::parse(&format!("https://{host}")).ok()?;
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    Some(format!("https://{}{port}", url.host_str()?))
}

/// An issue key such as `ABC-12`, in capitals.
fn issue_key(query: &str) -> Option<String> {
    let (project, number) = query.trim().rsplit_once('-')?;
    let named = project.len() >= 2 && project.starts_with(|c: char| c.is_ascii_alphabetic()) && project.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let numbered = (1..=10).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit());
    (named && numbered).then(|| format!("{}-{number}", project.to_ascii_uppercase()))
}

/// Words, where quotes keep several words together: `@"My Project" crash`.
fn words(query: &str) -> Vec<String> {
    let (mut found, mut word, mut quoted) = (vec![], String::new(), false);
    for c in query.chars() {
        match c {
            '"' | '“' | '”' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => found.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    found.push(word);
    found.retain(|word| !word.is_empty());
    found
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The search in Jira's own language. `@` starts a project, `#` a type and `~` an assignee.
fn jql(query: &str, filter: &str) -> String {
    if let Some(key) = issue_key(query) {
        return format!("key = {}", quote(&key));
    }
    let mut lists: [(&str, char, Vec<String>); 3] = [("project", '@', vec![]), ("issuetype", '#', vec![]), ("assignee", '~', vec![])];
    let mut terms = vec![];
    for word in words(query) {
        match lists.iter_mut().find(|(_, sign, _)| word.starts_with(*sign)) {
            Some((_, sign, values)) => {
                let value = word.trim_start_matches(*sign);
                if !value.is_empty() {
                    values.push(quote(value));
                }
            }
            // Other signs have a meaning in the text search of Jira.
            None => terms.extend(
                word.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))
                    .map(|term| term.trim_matches('.'))
                    .filter(|term| !term.is_empty())
                    .map(|term| format!("text ~ \"{term}*\"")),
            ),
        }
    }
    let mut parts: Vec<String> = lists.iter().filter(|(_, _, values)| !values.is_empty()).map(|(field, _, values)| format!("{field} IN ({})", values.join(", "))).collect();
    parts.extend(terms);
    if let Some((_, _, condition)) = FILTERS.iter().find(|(id, _, condition)| *id == filter && !condition.is_empty()) {
        parts.push((*condition).to_owned());
    }
    if parts.is_empty() {
        // Jira wants at least one limit.
        parts.push("updated >= -180d".into());
    }
    format!("{} ORDER BY lastViewed DESC", parts.join(" AND "))
}

/// The address of an icon on this site, as a small PNG. The key goes to no other host.
fn icon_address(site: &str, raw: &str) -> Option<String> {
    let mut url = url::Url::parse(site).ok()?.join(raw).ok()?;
    if raw.is_empty() || url.origin() != url::Url::parse(site).ok()?.origin() {
        return None;
    }
    if url.path().contains("/universal_avatar/") {
        url.set_query(Some("format=png&size=medium"));
    }
    Some(url.into())
}

struct Jira<'a> {
    command: &'a str,
    preferences: &'a Value,
}

impl Jira<'_> {
    fn access(&self) -> Result<(String, String), Fault> {
        let missing = |message: &str| Fault::setup("Connect Jira", message, Some(("Create API Token", TOKENS)));
        let (user, token) = (text(self.preferences, "user").trim(), text(self.preferences, "token").trim());
        if text(self.preferences, "domain").trim().is_empty() || user.is_empty() || token.is_empty() {
            return Err(missing("Enter your Jira domain, your email address and an API token in the settings."));
        }
        let site = site(text(self.preferences, "domain")).ok_or_else(|| missing("The Jira domain in the settings is not valid. It looks like example.atlassian.net."))?;
        Ok((site, format!("Basic {}", STANDARD.encode(format!("{user}:{token}")))))
    }

    async fn find(&self, query: &str, filter: &str) -> Result<(Vec<Value>, String), Fault> {
        let (site, key) = self.access()?;
        let jql = jql(query, filter);
        let (path, pairs): (_, Vec<(&str, &str)>) = match self.command {
            "board" => ("agile/1.0/board", vec![("name", query), ("maxResults", "50")]),
            "filter" => ("api/3/filter/search", vec![("filterName", query), ("expand", "description,owner"), ("maxResults", "50")]),
            "project" => ("api/3/project/search", vec![("query", query), ("maxResults", "50")]),
            _ => ("api/3/search/jql", vec![("jql", jql.as_str()), ("fields", "summary,issuetype,status"), ("maxResults", "100")]),
        };
        let url = kit::address(&format!("{site}/rest/{path}"), &pairs);
        let reply = kit::read(|| Request::get(&url).header("Authorization", &key).header("Accept", "application/json")).await?;
        if reply.status == 400 {
            let answer = reply.json().unwrap_or_default();
            let said: Vec<String> = kit::array(&answer["errorMessages"]).iter().map(kit::show).collect();
            if self.command == "issue" && issue_key(query).is_some() {
                return Ok((vec![], said.join(" ")));
            }
            let message = if said.is_empty() { "Look for an unknown project, issue type or assignee in the search.".into() } else { ui::bounded(&said.join(" "), 1000) };
            return Err(Fault::titled("Jira Did Not Accept the Search", message));
        }
        let refused = matches!(reply.status, 401 | 403);
        let answer = kit::judge(reply, "Jira").map_err(|fault| Fault { settings: refused, ..fault })?;
        let found = kit::array(if self.command == "issue" { &answer["issues"] } else { &answer["values"] });
        let warnings: Vec<String> = kit::array(&answer["warningMessages"]).iter().map(kit::show).collect();
        Ok((found.iter().filter_map(|raw| self.entry(&site, raw)).collect(), ui::bounded(&warnings.join(" "), 1000)))
    }

    fn entry(&self, site: &str, raw: &Value) -> Option<Value> {
        let (id, key) = (kit::id(&raw["id"]), kit::id(&raw["key"]));
        let entry = match self.command {
            "board" => json!({
                "title": raw["name"], "subtitle": raw["location"]["displayName"], "note": kit::title_case(text(raw, "type")),
                "icon": raw["location"]["avatarURI"], "url": format!("{site}/secure/RapidBoard.jspa?rapidView={}", sdk::encode_component(&id)),
            }),
            "filter" => json!({
                "title": raw["name"], "subtitle": raw["description"], "note": raw["owner"]["displayName"],
                "url": format!("{site}/issues/?filter={}", sdk::encode_component(&id)),
            }),
            "project" => json!({
                "title": raw["name"], "subtitle": key, "note": kit::title_case(text(raw, "projectTypeKey")),
                "icon": raw["avatarUrls"]["48x48"], "url": format!("{site}/browse/{}", sdk::encode_component(&key)),
            }),
            _ => {
                let (fields, status) = (&raw["fields"], &raw["fields"]["status"]);
                let color = match text(&status["statusCategory"], "key") {
                    "done" => "green",
                    "indeterminate" => "blue",
                    _ => "secondary",
                };
                json!({
                    "key": key, "title": fields["summary"], "subtitle": key, "note": status["name"], "color": color,
                    "icon": fields["issuetype"]["iconUrl"], "url": format!("{site}/browse/{}", sdk::encode_component(&key)),
                })
            }
        };
        let known = if matches!(self.command, "issue" | "project") { &key } else { &id };
        (!known.is_empty()).then_some(entry)
    }
}

/// Loads the icons, each once, and keeps them in the folder of the extension.
async fn icons(folder: PathBuf, site: String, key: String, rows: &[Value]) -> Value {
    let wanted: BTreeSet<String> = rows.iter().map(|row| text(row, "icon").to_owned()).filter(|url| !url.is_empty()).collect();
    let jobs: Vec<_> = wanted.into_iter().filter_map(|raw| Some((icon_address(&site, &raw)?, raw))).collect();
    let loaded = kit::fan_out(jobs, 6, |(url, raw)| {
        let (folder, key) = (folder.clone(), key.clone());
        async move { icon(folder, &url, &key).await.map(|image| (raw, json!(image))) }
    })
    .await;
    Value::Object(loaded.into_iter().flatten().collect())
}

async fn icon(folder: PathBuf, url: &str, key: &str) -> Option<String> {
    let name: String = Sha256::digest(url.as_bytes()).iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    let path = folder.join(name);
    if let Ok(saved) = tokio::fs::read_to_string(&path).await {
        if saved.starts_with("data:image/") && saved.len() < 2 * ICON_LIMIT {
            return Some(saved);
        }
    }
    let reply = Request::get(url).header("Authorization", key).limit(ICON_LIMIT).timeout(5).send().await.ok()?;
    let kind = reply.header("content-type")?.split(';').next()?.trim().to_ascii_lowercase();
    if !reply.ok() || reply.body.is_empty() || !["image/png", "image/svg+xml", "image/jpeg", "image/gif", "image/webp"].contains(&kind.as_str()) {
        return None;
    }
    let image = format!("data:{kind};base64,{}", STANDARD.encode(&reply.body));
    let saved = image.clone();
    // An icon that cannot be kept is loaded again next time.
    let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let mut file = tempfile::NamedTempFile::new_in(&folder)?;
        std::io::Write::write_all(&mut file, saved.as_bytes())?;
        file.persist(path)?;
        Ok(())
    })
    .await;
    Some(image)
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn link_actions(view: &mut View, name: &str, url: &str) -> Vec<String> {
    vec![
        view.action("Open in Browser", "open", url),
        kit::copy(view, "Copy Link", url, "Copied link"),
        kit::copy(view, "Copy Markdown Link", &format!("[{}]({url})", ui::escape_markdown(name)), "Copied Markdown link"),
        kit::copy(view, "Copy HTML Link", &format!("<a href=\"{}\">{}</a>", escape_html(url), escape_html(name)), "Copied HTML link"),
        kit::refresh(view),
        view.action("Open Settings", "settings", Value::Null),
    ]
}

impl App for Jira<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": "", "filter": "allIssues"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        let (rows, warning) = self.find(&query, text(screen, "filter")).await?;
        let (site, key) = self.access()?;
        screen["icons"] = icons(ctx.paths.data_dir.join("image"), site.clone(), key, &rows).await;
        (screen["rows"], screen["warning"], screen["site"]) = (json!(rows), json!(warning), json!(site));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (title, glyph, hint) = match self.command {
            "board" => ("Search Boards", "clipboard", "Search boards by name"),
            "filter" => ("Search Filters", "magnifyingglass", "Search filters by name"),
            "project" => ("Search Projects", "folder", "Search projects by name or key"),
            _ => ("Search Issues", "document", "Text, @project, #type, ~assignee or a key"),
        };
        let mut rows = vec![];
        if let Some(key) = issue_key(text(screen, "query")).filter(|_| self.command == "issue") {
            if !kit::array(&screen["rows"]).iter().any(|row| text(row, "key") == key) {
                let url = format!("{}/browse/{}", text(screen, "site"), sdk::encode_component(&key));
                let actions = link_actions(view, &key, &url);
                rows.push(Row { id: "typed", title: &format!("Open issue {key}"), icon: kit::icon("link", "blue"), actions, ..Row::default() }.build());
            }
        }
        for row in kit::array(&screen["rows"]) {
            let (title, url, key) = (text(row, "title"), text(row, "url"), text(row, "key"));
            let name = ui::clean_line(&if key.is_empty() { title.to_owned() } else { format!("{key}: {title}") }, 500);
            let picture = &screen["icons"][text(row, "icon")];
            let picture = if picture.is_string() { json!({"source": picture}) } else { kit::icon(glyph, "blue") };
            let note = text(row, "note");
            let note = if row["color"].is_string() { kit::tag(ui::clean_line(note, 60), text(row, "color")) } else { kit::note(ui::clean_line(note, 60)) };
            let actions = link_actions(view, &name, url);
            rows.push(Row { id: url, title, subtitle: text(row, "subtitle"), icon: picture, accessories: vec![note], actions, ..Row::default() }.build());
        }
        if !text(screen, "warning").is_empty() {
            let actions = vec![kit::refresh(view)];
            rows.push(Row { id: "warning", title: text(screen, "warning"), icon: kit::icon("warning", "orange"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let actions = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null)];
            rows.push(ui::empty("List.EmptyView", "Nothing Found", "Try other words. You see only what your Jira account can see.", &actions));
        }
        let mut root = kit::list(rows, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": hint}));
        if self.command == "issue" {
            root["props"]["searchBarAccessory"] = view.dropdown("Which issues", text(screen, "filter"), "filter", FILTERS.iter().map(|(id, title, _)| (*id, *title)));
        }
        Page::new(title, root)
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = text(&payload["formValues"], "value");
        if verb != "filter" || !FILTERS.iter().any(|(id, ..)| *id == chosen) {
            return Ok(After::Redraw);
        }
        screen["filter"] = json!(chosen);
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "image" {
        return kit::serve(&Jira { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    match tokio::fs::remove_dir_all(ctx.paths.data_dir.join("image")).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err("The saved icons could not be deleted. Try again.".into()),
        _ => Ok(sdk::no_view("Saved Jira icons deleted")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tezbar_port_kit::web;

    #[test]
    fn domains_are_put_right() {
        for raw in ["a.atlassian.net", " https://a.atlassian.net/jira/x ", "a", "http://a.atlassian.net"] {
            assert_eq!(site(raw).as_deref(), Some("https://a.atlassian.net"), "{raw}");
        }
        assert_eq!(site("jira.example:8443").as_deref(), Some("https://jira.example:8443"));
        for bad in ["", "https://", "a b", "me@evil.example"] {
            assert_eq!(site(bad), None, "{bad}");
        }
    }

    #[test]
    fn searches_become_jql() {
        let order = " ORDER BY lastViewed DESC";
        assert_eq!(jql("", "allIssues"), format!("updated >= -180d{order}"));
        assert_eq!(jql("abc-12", "myIssues"), "key = \"ABC-12\"");
        assert_eq!(jql("@ABC @\"My Team\" #Bug ~me не-работает", "allIssues"),
            format!("project IN (\"ABC\", \"My Team\") AND issuetype IN (\"Bug\") AND assignee IN (\"me\") AND text ~ \"не*\" AND text ~ \"работает*\"{order}"));
        assert_eq!(jql("@a\\", "myIssues"), format!("project IN (\"a\\\\\") AND assignee = currentUser(){order}"));
        assert_eq!(jql("@ +!* \"", "issuesInOpenSprints"), format!("sprint IN openSprints(){order}"));
        assert_eq!(jql("x\" OR key=1", "allIssues").matches("OR key").count(), 0);
        assert_eq!((issue_key("A-1"), issue_key("ABC-"), issue_key("1B-2"), issue_key("👍-1")), (None, None, None, None));
    }

    #[test]
    fn icons_come_from_the_same_site_only() {
        let site = "https://a.atlassian.net";
        assert_eq!(icon_address(site, "/rest/api/2/universal_avatar/view/type/project/avatar/1?size=small").as_deref(),
            Some("https://a.atlassian.net/rest/api/2/universal_avatar/view/type/project/avatar/1?format=png&size=medium"));
        for bad in ["", "https://evil.example/x.png", "//evil.example/x.png", "http://a.atlassian.net/x.png"] {
            assert_eq!(icon_address(site, bad), None, "{bad}");
        }
        assert!(web::safe_link(site).is_some());
    }
}
