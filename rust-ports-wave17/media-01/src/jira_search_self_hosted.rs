//! Jira Search for a server of one's own: issues, boards and projects.
use crate::{
    net,
    shared::{self, account_key, cached, int, pages, query, show, wanted, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const TOKEN_HELP: &str = "https://confluence.atlassian.com/enterprise/using-personal-access-tokens-1026032365.html";
const PAGE: i64 = 50;

// ---- What is searched for ----

/// The query language of the search field: `@project`, `#type`, `!status`, `%assignee`, each also
/// in quotes, and plain words.
#[derive(Debug, Default, PartialEq)]
struct Typed {
    projects: Vec<String>,
    types: Vec<String>,
    statuses: Vec<String>,
    assignees: Vec<String>,
    words: Vec<String>,
}

fn parse(query: &str) -> Typed {
    let mut typed = Typed::default();
    let mut rest = query.trim_start();
    while let Some(first) = rest.chars().next() {
        let marked = "@#!%".contains(first);
        let body = if marked { &rest[first.len_utf8()..] } else { rest };
        let (value, after) = match body.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => body.split_once(char::is_whitespace).unwrap_or((body, "")),
        };
        let target = match first {
            '@' => &mut typed.projects,
            '#' => &mut typed.types,
            '!' => &mut typed.statuses,
            '%' => &mut typed.assignees,
            _ => &mut typed.words,
        };
        if marked {
            add(target, value.trim());
        } else {
            // Other characters have a meaning in Jira's text search and would break it.
            value.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\''))).for_each(|word| add(target, word.trim_matches(['.', '\''])));
        }
        rest = after.trim_start();
    }
    typed
}

fn add(list: &mut Vec<String>, value: &str) {
    if !value.is_empty() && !list.iter().any(|known| known == value) {
        list.push(value.to_owned());
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn setting(payload: &Value, name: &str) -> Vec<String> {
    let mut values = vec![];
    shared::preference(payload, name).split(',').for_each(|value| add(&mut values, value.trim()));
    values
}

/// What was typed wins over the settings, and included values win over excluded ones.
fn condition(payload: &Value, field: &str, typed: &[String], setting_name: &str) -> Option<String> {
    let join = |values: &[String]| values.iter().map(|value| quoted(value)).collect::<Vec<_>>().join(", ");
    if !typed.is_empty() {
        return Some(format!("{field} IN ({})", join(typed)));
    }
    let include = setting(payload, &format!("defaultInclude{setting_name}"));
    if !include.is_empty() {
        return Some(format!("{field} IN ({})", join(&include)));
    }
    let exclude = setting(payload, &format!("defaultExclude{setting_name}"));
    (!exclude.is_empty()).then(|| format!("{field} NOT IN ({})", join(&exclude)))
}

fn is_project_key(text: &str) -> bool {
    text.len() >= 2 && text.starts_with(|c: char| c.is_ascii_alphabetic()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn jql(payload: &Value, query: &str, mine: bool) -> String {
    let query = query.trim();
    if query.split_once('-').is_some_and(|(project, number)| is_project_key(project) && is_number(number)) {
        return format!("key = {}", quoted(&query.to_uppercase()));
    }
    if is_number(query) {
        let keys: Vec<String> = setting(payload, "defaultIncludeProjects").iter().filter(|key| is_project_key(key)).map(|key| quoted(&format!("{}-{query}", key.to_uppercase()))).collect();
        if !keys.is_empty() {
            return format!("key IN ({})", keys.join(", "));
        }
    }
    let typed = parse(query);
    let mut parts: Vec<String> = [
        condition(payload, "project", &typed.projects, "Projects"),
        condition(payload, "issueType", &typed.types, "IssueTypes"),
        condition(payload, "status", &typed.statuses, "Statuses"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if mine {
        parts.extend(["assignee = currentUser()".into(), "statusCategory != Done".into()]);
    } else {
        parts.extend(condition(payload, "assignee", &typed.assignees, "Assignees"));
    }
    parts.extend(typed.words.iter().map(|word| format!("text ~ {}", quoted(&format!("{word}*")))));
    format!("{} ORDER BY lastViewed DESC", parts.join(" AND ")).trim_start().to_owned()
}

// ---- The server ----

struct Server {
    base: String,
    token: String,
    unverified: bool,
}

/// `your.server/path` from the settings, also when it was entered with `https://`.
fn address(raw: &str) -> Result<String, String> {
    const HELP: &str = "The Jira domain in the extension settings is not valid. Enter it without https://, for example jira.example.com or example.com/jira.";
    let raw = raw.trim();
    let raw = raw.strip_prefix("https://").unwrap_or(raw).trim_end_matches('/');
    if raw.starts_with("http://") {
        return Err("Jira is only reached over https. Remove http:// from the Jira domain in the extension settings.".into());
    }
    let url = Url::parse(&format!("https://{raw}")).map_err(|_| HELP)?;
    let plain = url.host_str().is_some() && url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    if !plain || raw.contains(char::is_whitespace) {
        return Err(HELP.into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

impl Server {
    /// `None` when something is not set yet.
    fn read(payload: &Value) -> Result<Option<Self>, String> {
        let domain = shared::preference(payload, "domain");
        let Some(token) = shared::key(payload, "token").filter(|_| !domain.is_empty()) else { return Ok(None) };
        Ok(Some(Self { base: address(&domain)?, token, unverified: shared::checked(payload, "unsafeHTTPS") }))
    }

    async fn get(&self, path: &str, parameters: &[(&str, &str)], fresh: bool) -> Result<Value, String> {
        let mut url = Url::parse(&format!("{}{path}", self.base)).map_err(|_| "Invalid address")?;
        if !parameters.is_empty() {
            url.query_pairs_mut().extend_pairs(parameters);
        }
        let place = account_key(&self.token, url.as_str());
        let data = cached(&place, fresh, async {
            let request = web::Request::get(url).bearer(&self.token).header("Accept", "application/json").timeout(20);
            let reply = if self.unverified { net::get_unverified(request).await? } else { request.send().await? };
            match reply.status {
                400 => {
                    let body = reply.json().unwrap_or_default();
                    let said = show(&body["errorMessages"][0]);
                    Err(if said.is_empty() { "Jira did not understand the search".into() } else { format!("Jira did not understand the search: {said}") })
                }
                300..=399 => Err("The server sent the request to another address. Check the Jira domain in the extension settings.".into()),
                401 => Err("Jira rejected the access token. Check it in the extension settings.".into()),
                403 => Err("Jira refused the request (HTTP 403). Check the access token in the extension settings, or sign in once in the browser.".into()),
                404 => Err("There is no Jira at that address. Check the Jira domain in the extension settings.".into()),
                _ => reply.success()?.json().map_err(|_| "The server did not answer like Jira. Check the domain and the token in the extension settings.".into()),
            }
        })
        .await?;
        Ok(data.as_ref().clone())
    }
}

// ---- The lists ----

fn type_icon(name: &str) -> &'static str {
    let name = name.to_lowercase();
    let has = |part: &str| name.contains(part);
    match () {
        () if has("bug") => "🐞",
        () if has("epic") => "⚡",
        () if has("story") => "📗",
        () if has("sub") => "🔹",
        () if has("task") => "☑️",
        () => "📌",
    }
}

fn status(value: &Value) -> String {
    let light = match value["statusCategory"]["key"].as_str() {
        Some("done") => "🟢",
        Some("indeterminate") => "🔵",
        _ => "⚪",
    };
    format!("{light} {}", show(&value["name"])).trim_end().to_owned()
}

/// What a row needs: `{id, title, subtitle, icon, note, url, text}`.
fn issue(base: &str, issue: &Value) -> Option<Value> {
    let (key, fields) = (show(&issue["key"]), &issue["fields"]);
    if key.is_empty() {
        return None;
    }
    let (summary, kind) = (show(&fields["summary"]), show(&fields["issuetype"]["name"]));
    let subtitle = if kind.is_empty() { key.clone() } else { format!("{key} · {kind}") };
    Some(json!({"id": key, "title": summary, "subtitle": subtitle, "icon": type_icon(&kind), "note": status(&fields["status"]),
                "url": format!("{base}/browse/{key}"), "text": format!("{key}: {summary}")}))
}

fn board(base: &str, board: &Value) -> Option<Value> {
    let (id, name) = (int(&board["id"])?, show(&board["name"]));
    let place = &board["location"];
    let subtitle = [show(&place["displayName"]), show(&place["projectName"])].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    Some(json!({"id": id.to_string(), "title": name, "subtitle": subtitle, "icon": "📋", "note": show(&board["type"]),
                "url": format!("{base}/secure/RapidBoard.jspa?rapidView={id}"), "text": name}))
}

fn project(base: &str, project: &Value) -> Option<Value> {
    let (key, name) = (show(&project["key"]), show(&project["name"]));
    (!key.is_empty()).then(|| json!({"id": key, "title": name, "subtitle": key, "icon": "📁", "note": "", "url": format!("{base}/browse/{key}"), "text": name}))
}

async fn load(server: &Server, command: &str, payload: &Value, query: &str, page: i64, fresh: bool) -> Result<Value, String> {
    let (start, most) = (((page - 1) * PAGE).to_string(), PAGE.to_string());
    let base = &server.base;
    Ok(match command {
        "board" => {
            let mut parameters = vec![("startAt", start.as_str()), ("maxResults", most.as_str())];
            if !query.is_empty() {
                parameters.push(("name", query));
            }
            let data = server.get("/rest/agile/1.0/board", &parameters, fresh).await?;
            let rows: Vec<Value> = shared::list(&data["values"]).iter().filter_map(|entry| board(base, entry)).collect();
            json!({"rows": rows, "more": data["isLast"] == false && !rows.is_empty()})
        }
        "project" => {
            let data = server.get("/rest/api/2/project", &[], fresh && page == 1).await?;
            let found = shared::list(&data).iter().filter_map(|entry| project(base, entry));
            let all: Vec<Value> = found.filter(|row| shared::matches(query, &[ui::text(row, "title"), ui::text(row, "id")])).collect();
            let skip = usize::try_from((page - 1) * PAGE).unwrap_or_default();
            let take = usize::try_from(PAGE).unwrap_or_default();
            json!({"more": all.len() > skip + take, "rows": all.into_iter().skip(skip).take(take).collect::<Vec<_>>()})
        }
        _ => {
            let jql = jql(payload, query, command == "open-issues");
            let parameters = [("jql", jql.as_str()), ("fields", "summary,issuetype,status"), ("startAt", &start), ("maxResults", &most)];
            let data = server.get("/rest/api/2/search", &parameters, fresh).await?;
            let issues = data["issues"].as_array().ok_or("The server did not answer like Jira. Check the domain in the extension settings.")?;
            let rows: Vec<Value> = issues.iter().filter_map(|entry| issue(base, entry)).collect();
            json!({"more": !issues.is_empty() && page * PAGE < int(&data["total"]).unwrap_or_default(), "rows": rows})
        }
    })
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn draw(command: &str, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let (title, hint) = match command {
        "board" => ("Search Boards", "Name of a board"),
        "project" => ("Search Projects", "Name or key of a project"),
        "open-issues" => ("Open Issues", "Words, @project, #type or !status"),
        _ => ("Search Issues", "Words, @project, #type, !status or %assignee"),
    };
    let server = match Server::read(payload) {
        Ok(Some(server)) => server,
        Ok(None) => {
            let text = "Enter the domain of your Jira server and a personal access token in the extension settings.";
            return Ok(shared::needs_key(state, "Connect your Jira server", text, TOKEN_HELP));
        }
        Err(reason) => return Ok(shared::failed(state, "Check the settings", &reason)),
    };
    let query = query(state);
    let result = match pages(wanted(state), |page| load(&server, command, payload, &query, page, fresh)).await {
        Ok(result) => result,
        Err(reason) => return Ok(shared::failed(state, "The search did not work", &reason)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if result.rows.is_empty() {
        let text = if query.is_empty() { "Jira has nothing to show here." } else { "Try other words or fewer filters." };
        return Ok(shared::notice(state, view, "Nothing found", text, &[refresh], None));
    }
    let mut rows = vec![];
    for (index, entry) in result.rows.iter().enumerate() {
        let part = |name| ui::text(entry, name);
        let (url, text) = (part("url"), part("text"));
        let label = text.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
        let actions = [
            view.action("Open in Browser", "open", url),
            view.action("Copy URL", "copy", url),
            view.action("Copy Markdown Link", "copy", format!("[{label}]({url})")),
            view.action("Copy HTML Link", "copy", format!("<a href=\"{}\">{}</a>", html(url), html(text))),
            refresh.clone(),
        ];
        // Two pages can overlap when something changes in between, so the position is part of the id.
        let id = format!("{index}-{}", part("id"));
        rows.push(shared::row(&id, part("title"), part("subtitle"), part("icon"), &[part("note").to_owned()], &actions));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": hint}), rows);
    let mut reply = shared::finish(state, view, title, root);
    result.attach(state, &mut reply);
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Show { fresh } => draw(command, payload, state, fresh).await,
        Step::Verb(..) => draw(command, payload, state, false).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(preferences: Value) -> Value {
        json!({"preferences": preferences})
    }

    #[test]
    fn the_query_language_is_understood() {
        let typed = parse(r#"  login  @DEV #Bug !"In Progress" %dev@example.com "two words" C++ @DEV hello! вход 🎉 "#);
        assert_eq!(typed.projects, ["DEV"]);
        assert_eq!(typed.types, ["Bug"]);
        assert_eq!(typed.statuses, ["In Progress"]);
        assert_eq!(typed.assignees, ["dev@example.com"]);
        assert_eq!(typed.words, ["login", "two", "words", "C", "hello", "вход"]);
        assert_eq!(parse(r#"@ ! !"open"#).statuses, ["open"]);
        assert_eq!(parse(""), Typed::default());
    }

    #[test]
    fn typed_filters_replace_the_settings() {
        let settings = with(json!({"defaultIncludeProjects": "DEV, IT ,DEV", "defaultExcludeProjects": "OLD", "defaultExcludeStatuses": "Done",
                                   "defaultIncludeAssignees": "Jane Doe"}));
        assert_eq!(
            jql(&settings, "", false),
            r#"project IN ("DEV", "IT") AND status NOT IN ("Done") AND assignee IN ("Jane Doe") ORDER BY lastViewed DESC"#
        );
        assert_eq!(
            jql(&settings, "@OPS !Open crash", false),
            r#"project IN ("OPS") AND status IN ("Open") AND assignee IN ("Jane Doe") AND text ~ "crash*" ORDER BY lastViewed DESC"#
        );
        // One's own open issues ignore every filter by person.
        let mine = jql(&settings, "%bob", true);
        assert!(mine.contains("assignee = currentUser() AND statusCategory != Done") && !mine.contains("bob") && !mine.contains("Jane"), "{mine}");
        assert_eq!(jql(&with(json!({})), "", false), "ORDER BY lastViewed DESC");
    }

    #[test]
    fn issue_keys_and_numbers_are_looked_up_directly() {
        let settings = with(json!({"defaultIncludeProjects": "dev, My Project, IT"}));
        assert_eq!(jql(&settings, " ab2-17 ", false), r#"key = "AB2-17""#);
        assert_eq!(jql(&settings, "42", true), r#"key IN ("DEV-42", "IT-42")"#);
        assert_eq!(jql(&with(json!({})), "42", false), r#"text ~ "42*" ORDER BY lastViewed DESC"#);
        for not_a_key in ["a-1", "2a-1", "ab-1x", "ab-"] {
            assert!(jql(&settings, not_a_key, false).contains("text ~"), "{not_a_key}");
        }
    }

    #[test]
    fn a_value_cannot_leave_its_quotes() {
        assert_eq!(quoted(r#"a" OR key = "\"#), r#""a\" OR key = \"\\""#);
        assert!(!jql(&with(json!({})), r#"x\" OR project=SECRET"#, false).contains("project="));
    }

    #[test]
    fn the_domain_may_have_a_path_and_a_scheme() {
        for (raw, expected) in [
            ("jira.example.com", "https://jira.example.com"),
            (" https://example.com/jira/ ", "https://example.com/jira"),
            ("10.0.0.5:8443", "https://10.0.0.5:8443"),
        ] {
            assert_eq!(address(raw).unwrap(), expected);
        }
        for bad in ["", "http://jira.example.com", "a b", "user:pass@example.com", "example.com?x=1", "https://"] {
            assert!(address(bad).unwrap_err().contains("settings"), "{bad}");
        }
    }
}
