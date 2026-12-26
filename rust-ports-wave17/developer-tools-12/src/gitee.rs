//! Repositories, issues and notifications of Gitee, through its API with the user's access token.
use crate::kit::{self, fact, key, linked, note, text, After, App, Fact, Fault, Page, Row, View};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as encode, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const SITE: &str = "https://gitee.com";
const API: &str = "https://gitee.com/api/v5";
const TOKENS: &str = "https://gitee.com/profile/personal_access_tokens";
const SERVICE: &str = "Gitee";
const REPOS: usize = 20;
const ISSUES: &[(&str, &str)] = &[("all", "All"), ("created", "Created"), ("assigned", "Assigned")];
const NOTICES: &[(&str, &str)] = &[("all", "All"), ("event", "Event"), ("referer", "@me")];

/// The token travels in a header only, so it never stands in an address.
struct Gitee(String);

fn choices(kind: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match kind {
        "issues" => Some(ISSUES),
        "notices" => Some(NOTICES),
        _ => None,
    }
}

/// The first ten characters of a time: its date.
fn day(row: &Value) -> String {
    text(row, "updated_at").chars().take(10).collect()
}

/// A picture from the web in a circle.
fn avatar(user: &Value) -> Value {
    match text(user, "avatar_url") {
        url if url.starts_with("https://") => json!({"source": url, "mask": "circle", "fallback": "raycast-person"}),
        _ => kit::icon("raycast-person", "secondary-text"),
    }
}

/// The fields of an answer that a screen needs.
fn pick(row: &Value, fields: &[&str]) -> Value {
    Value::Object(fields.iter().map(|field| ((*field).to_owned(), row[*field].clone())).collect())
}

fn person(user: &Value) -> Value {
    pick(user, &["name", "html_url", "avatar_url"])
}

fn repository(row: &Value) -> Value {
    let mut kept = pick(row, &["id", "human_name", "full_name", "name", "path", "description", "html_url", "stargazers_count", "forks_count", "open_issues_count", "updated_at", "language", "license"]);
    kept["owner"] = person(&row["owner"]);
    kept["space"] = row["namespace"]["path"].clone();
    kept["labels"] = kit::array(&row["project_labels"]).iter().take(100).filter_map(|label| label["name"].as_str()).collect();
    kept["members"] = kit::array(&row["members"]).iter().take(100).filter(|member| member.is_string()).cloned().collect();
    kept
}

fn issue(row: &Value, section: &str) -> Value {
    let mut kept = pick(row, &["id", "title", "number", "body", "html_url", "repository_url", "comments", "state", "updated_at"]);
    (kept["section"], kept["user"], kept["assignee"]) = (json!(section), person(&row["user"]), person(&row["assignee"]));
    kept["repository"] = row["repository"]["human_name"].clone();
    kept["labels"] = kit::array(&row["labels"]).iter().take(100).map(|label| pick(label, &["name", "color"])).collect();
    kept
}

fn notice(row: &Value) -> Value {
    let mut kept = pick(row, &["id", "content", "unread", "updated_at", "html_url"]);
    (kept["actor"], kept["repository"]) = (person(&row["actor"]), row["repository"]["human_name"].clone());
    kept
}

/// The text of a README, which the API sends as Base64 with or without line breaks.
fn readme(answer: &Value) -> Option<String> {
    let packed: String = text(answer, "content").split_whitespace().collect();
    base64::engine::general_purpose::STANDARD.decode(packed).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// A color such as `ff0000` from a label.
fn color(raw: &str) -> String {
    let raw = raw.trim_start_matches('#');
    if raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_hexdigit()) { format!("#{raw}") } else { "secondary-text".into() }
}

fn site(view: &mut View) -> String {
    let id = view.action("Go to Gitee", "open", SITE);
    key(view, &["shift", "cmd"], "g");
    id
}

fn nothing(screen: &Value, title: &str, view: &mut View) -> Value {
    let ids = [site(view), kit::refresh(view)];
    kit::nothing(screen, title, "", &ids)
}

fn repository_actions(view: &mut View, repo: &Value, detail: bool) -> Vec<String> {
    let mut ids = vec![];
    if detail {
        ids.push(view.action("Show Detail", "push", json!({"kind": "repo", "repo": repo})));
    }
    let url = text(repo, "html_url");
    kit::link(view, &mut ids, "Open in Browser", url);
    ids.push(kit::copy(view, "Copy Repository URL", url, "Copied"));
    key(view, &["shift", "cmd"], ",");
    ids.push(kit::copy(view, "Copy Clone Command", &format!("git clone {url}"), "Copied"));
    key(view, &["shift", "cmd"], ".");
    ids.push(kit::copy(view, "Copy Name with Owner", text(repo, "full_name"), "Copied"));
    key(view, &["ctrl", "cmd"], ".");
    ids.push(kit::copy(view, "Copy Repository Name", text(repo, "name"), "Copied"));
    ids.push(kit::copy(view, "Copy Repository Owner", text(&repo["owner"], "name"), "Copied"));
    ids.push(site(view));
    ids
}

fn repositories(screen: &Value, view: &mut View) -> Page {
    let search = screen["kind"] == "search";
    // The service has already searched; its hits need not contain the words.
    let filter = if search { json!({"shown": screen["shown"]}) } else { json!({"shown": screen["shown"], "query": screen["query"]}) };
    let words = |row: &&Value| format!("{} {} {}", text(row, "human_name"), text(row, "full_name"), text(row, "language"));
    let (found, hidden) = kit::window(&filter, kit::array(&screen["rows"]).iter(), words);
    let mut rows = vec![];
    for repo in found {
        let stars = repo["stargazers_count"].as_u64().filter(|n| *n > 0).map(|n| format!("🌟 {n}")).unwrap_or_default();
        let actions = repository_actions(view, repo, true);
        let accessories = vec![note(text(repo, "language")), note(day(repo))];
        rows.push(Row { id: &kit::id(&repo["id"]), title: text(repo, "human_name"), subtitle: &stars, icon: avatar(&repo["owner"]), accessories, actions }.build());
    }
    if rows.is_empty() {
        let title = if search && text(screen, "query").is_empty() { "Welcome to Gitee" } else { "No Repositories" };
        rows.push(nothing(&filter, title, view));
    }
    Page::new(if search { "Search Repositories" } else { "My Repositories" }, kit::searchable(screen, "Search repositories", hidden, rows))
}

fn issues(screen: &Value, view: &mut View) -> Page {
    let words = |row: &&Value| format!("{} #{}", text(row, "title"), kit::id(&row["number"]));
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
    let mut rows = vec![];
    for issue in found {
        let mut actions = vec![view.action("Show Detail", "push", json!({"kind": "issue", "issue": issue}))];
        kit::link(view, &mut actions, "Open in Browser", text(issue, "html_url"));
        actions.push(kit::refresh(view));
        let section = text(issue, "section");
        let icon = if section == "Open" { kit::icon("raycast-circle", "green") } else { kit::icon("raycast-two-arrows-clockwise", "yellow") };
        let count = kit::array(&screen["rows"]).iter().filter(|row| text(row, "section") == section).count();
        let accessories = vec![note(ui::clean_line(text(&issue["user"], "name"), 100)), note(day(issue))];
        let row = Row { id: &kit::id(&issue["id"]), title: text(issue, "title"), subtitle: &format!("#{}", kit::id(&issue["number"])), icon, accessories, actions };
        rows.push((format!("{section} · {}", kit::plural(count, "issue")), row.build()));
    }
    let children = if rows.is_empty() { vec![nothing(screen, "No Issues", view)] } else { kit::sections(rows) };
    Page::new("My Issues", kit::searchable(screen, "Search issues", hidden, children))
}

fn notices(screen: &Value, view: &mut View) -> Page {
    let words = |row: &&Value| format!("{} {}", text(row, "content"), text(row, "repository"));
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
    let mut rows = vec![];
    for notice in found {
        let (id, unread) = (kit::id(&notice["id"]), notice["unread"] == true);
        let mut actions = vec![];
        kit::link(view, &mut actions, "Open in Browser", text(notice, "html_url"));
        if unread {
            actions.push(view.action("Mark as Read", "read", id.clone()));
        }
        actions.push(kit::refresh(view));
        let row = Row { id: &id, title: text(notice, "content"), subtitle: text(notice, "repository"), icon: avatar(&notice["actor"]), accessories: vec![note(day(notice))], actions };
        rows.push(((if unread { "Unread" } else { "Read" }).to_owned(), row.build()));
    }
    let children = if rows.is_empty() { vec![nothing(screen, "No Notifications", view)] } else { kit::sections(rows) };
    Page::new("Notifications", kit::searchable(screen, "Search notifications", hidden, children))
}

fn repository_page(screen: &Value, view: &mut View) -> Page {
    let repo = &screen["repo"];
    let tags = |list: &Value, color: &str| kit::strings(list).into_iter().map(|name| (name, color.to_owned())).collect();
    let facts = vec![
        linked("Owner", text(&repo["owner"], "name"), text(&repo["owner"], "html_url")),
        fact("Star", kit::id(&repo["stargazers_count"])),
        fact("Fork", kit::id(&repo["forks_count"])),
        fact("Open Issue", kit::id(&repo["open_issues_count"])),
        fact("Last Update", day(repo)),
        fact("Language", text(repo, "language")),
        fact("License", text(repo, "license")),
        Fact::Tags("Labels".into(), tags(&repo["labels"], "orange")),
        Fact::Tags("Members".into(), tags(&repo["members"], "green")),
    ];
    let markdown = format!("{}\n\n---\n\n{}", ui::escape_markdown(text(repo, "description")), text(screen, "readme"));
    let actions = repository_actions(view, repo, false);
    Page::new(ui::clean_line(text(repo, "human_name"), 200), kit::detail(&markdown, facts, actions))
}

fn issue_page(screen: &Value, view: &mut View) -> Page {
    let issue = &screen["issue"];
    let labels = kit::array(&issue["labels"]).iter().map(|label| (text(label, "name").to_owned(), color(text(label, "color")))).collect();
    let facts = vec![
        linked("Number", &format!("#{}", kit::id(&issue["number"])), text(issue, "html_url")),
        linked("Owner", text(&issue["user"], "name"), text(&issue["user"], "html_url")),
        linked("Assignee", text(&issue["assignee"], "name"), text(&issue["assignee"], "html_url")),
        linked("Repository", text(issue, "repository"), text(issue, "repository_url")),
        fact("Comments", kit::id(&issue["comments"])),
        fact("State", text(issue, "state")),
        fact("Last Update", day(issue)),
        Fact::Tags("Labels".into(), labels),
    ];
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open in Browser", text(issue, "html_url"));
    let title = text(issue, "title");
    Page::new(ui::clean_line(title, 200), kit::detail(&format!("# {}\n\n{}", ui::escape_markdown(title), text(issue, "body")), facts, ids))
}

impl Gitee {
    async fn get(&self, path: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
        let url = if pairs.is_empty() { format!("{API}{path}") } else { kit::address(&format!("{API}{path}"), pairs) };
        kit::judge(kit::read(|| self.signed(Request::get(&url))).await?, SERVICE)
    }

    fn signed(&self, request: Request) -> Request {
        request.header("Authorization", format!("token {}", self.0))
    }

    async fn issues(&self, filter: &str, state: &str, count: &str, section: &str) -> Result<Vec<Value>, Fault> {
        let pairs = [("filter", filter), ("state", state), ("sort", "created"), ("direction", "desc"), ("page", "1"), ("per_page", count)];
        let rows = kit::listed(self.get("/issues", &pairs).await?, SERVICE)?;
        Ok(rows.iter().map(|row| issue(row, section)).collect())
    }

    /// The details of a repository are known already, so a missing README does not take them away.
    async fn readme(&self, repo: &Value) -> String {
        let path = format!("/repos/{}/{}/readme", encode(text(repo, "space")), encode(text(repo, "path")));
        let shown = match self.get(&path, &[]).await {
            Ok(answer) => readme(&answer),
            Err(fault) if fault.title == "Not Found" => None,
            Err(fault) => Some(format!("*The README could not be loaded.* {}", ui::escape_markdown(&fault.message))),
        };
        ui::bounded(&shown.unwrap_or_else(|| "*This repository has no README.*".into()), 300_000)
    }
}

impl App for Gitee {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "my-issues" => kit::listing("issues", json!({})),
            "my-repositories" => kit::listing("repos", json!({})),
            "notifications" => kit::listing("notices", json!({})),
            _ => json!({"kind": "search", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0.is_empty() {
            return Err(Fault::setup("Access Token Missing", "Create a personal access token on Gitee and enter it in the settings.", Some(("Create a Token on Gitee", TOKENS))));
        }
        let kind = text(screen, "kind").to_owned();
        if let Some(known) = choices(&kind).filter(|_| screen["filter"].is_null()) {
            let last = kit::remembered(ctx, &kind).await;
            screen["filter"] = json!(known.iter().find(|(value, _)| *value == last).unwrap_or(&known[0]).0);
        }
        let filter = text(screen, "filter").to_owned();
        match kind.as_str() {
            "issues" => {
                let (open, progressing) = tokio::try_join!(self.issues(&filter, "open", "20", "Open"), self.issues(&filter, "progressing", "40", "Progressing"))?;
                screen["rows"] = open.into_iter().chain(progressing).collect();
            }
            "notices" => {
                let answer = self.get("/notifications/threads", &[("type", &filter), ("page", "1"), ("per_page", "40")]).await?;
                let mut rows: Vec<Value> = answer["list"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?.iter().map(notice).collect();
                rows.sort_by_key(|row| row["unread"] != true);
                screen["rows"] = rows.into();
            }
            "repos" => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
                let found = kit::listed(self.get("/user/repos", &[("sort", "full_name"), ("page", &page.to_string()), ("per_page", "20")]).await?, SERVICE)?;
                (screen["page"], screen["more"]) = (json!(page), json!(found.len() >= REPOS));
                let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                rows.extend(found.iter().map(repository));
                screen["rows"] = rows.into();
            }
            "search" => {
                let query = text(screen, "query").to_owned();
                screen["rows"] = json!([]);
                if !query.is_empty() {
                    let pairs = [("q", query.as_str()), ("page", "1"), ("per_page", "20"), ("order", "desc")];
                    screen["rows"] = kit::listed(self.get("/search/repositories", &pairs).await?, SERVICE)?.iter().map(repository).collect();
                }
            }
            "repo" => screen["readme"] = json!(self.readme(&screen["repo"]).await),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut page = match text(screen, "kind") {
            "issues" => issues(screen, view),
            "notices" => notices(screen, view),
            "repo" => repository_page(screen, view),
            "issue" => issue_page(screen, view),
            _ => repositories(screen, view),
        };
        if let (Some(menu), Some(children)) = (self.menu(screen, view), page.root["children"].as_array_mut()) {
            children.push(menu);
        }
        page
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let kind = text(screen, "kind");
        let tooltip = if kind == "issues" { "Issues Filter" } else { "Notifications Filter" };
        choices(kind).map(|known| view.dropdown(tooltip, text(screen, "filter"), "filter", known.iter().copied()))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                let (kind, choice) = (text(screen, "kind").to_owned(), kit::given(payload, "value"));
                let known = choices(&kind).is_some_and(|known| known.iter().any(|(value, _)| *value == choice));
                if !known || text(screen, "filter") == choice {
                    return Ok(After::Stay);
                }
                screen["filter"] = json!(choice);
                kit::remember(ctx, &kind, choice).await?;
                Ok(After::Reload)
            }
            "read" => {
                let url = format!("{API}/notifications/threads/{}", encode(data.as_str().unwrap_or_default()));
                let request = Request::new(Method::PATCH, url).body(Body::Json(json!({})));
                kit::judge(kit::write(self.signed(request)).await?, SERVICE)?;
                kit::changed("Marked as Read", "")
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Gitee(text(&payload["preferences"], "accessToken").trim().to_owned());
    let payload = kit::with(payload.clone(), json!({"command": command}));
    kit::serve(&app, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_with_holes_are_understood() {
        for row in [json!({}), json!(null), json!([1]), json!({"owner": null, "namespace": 5, "members": "x"})] {
            let (repo, issue, notice) = (repository(&row), issue(&row, "Open"), notice(&row));
            assert!(repo["owner"].is_object() && issue["user"].is_object() && notice["actor"].is_object());
            assert_eq!(day(&repo), "");
        }
        let repo = repository(&json!({"members": [null, "Аня"], "project_labels": [{"name": "x"}, 3], "updated_at": "2026-01-02T03:04:05+08:00"}));
        assert_eq!((&repo["members"], &repo["labels"], day(&repo).as_str()), (&json!(["Аня"]), &json!(["x"]), "2026-01-02"));
    }

    #[test]
    fn a_readme_is_unpacked() {
        assert_eq!(readme(&json!({"content": "IyDQn9GA\n0LjQstC10YI="})).unwrap(), "# Привет");
        assert_eq!(readme(&json!({"content": ""})).unwrap(), "");
        assert!(readme(&json!({"content": "%%"})).is_none());
        assert_eq!((color("FF00aa"), color("#ff00aa"), color("red")), ("#FF00aa".into(), "#ff00aa".into(), "secondary-text".to_owned()));
    }
}
