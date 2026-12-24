//! Bitbucket on a server of its own: repositories and open pull requests.
use crate::kit::{self, array, copy, icon, note, refresh, show, text, After, Api, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const PAGES: usize = 25;

struct Bitbucket {
    command: String,
    preferences: Value,
}

/// The first web address of a repository or a pull request.
fn link(thing: &Value) -> &str {
    array(&thing["links"]["self"]).iter().map(|l| text(l, "href")).find(|h| !h.is_empty()).unwrap_or_default()
}

fn repository(raw: &Value) -> Value {
    let url = link(raw).trim_end_matches('/');
    json!({
        "id": raw["id"], "name": raw["name"], "slug": raw["slug"], "description": raw["description"],
        "key": raw["project"]["key"], "project": raw["project"]["name"], "url": url.strip_suffix("/browse").unwrap_or(url),
    })
}

fn pull_request(raw: &Value) -> Value {
    let author = &raw["author"]["user"];
    json!({
        "id": raw["id"], "title": raw["title"], "description": raw["description"], "url": link(raw),
        "comments": raw["properties"]["commentCount"], "author": author.get("displayName").unwrap_or(&author["name"]),
        "repository": raw["toRef"]["repository"].get("name").unwrap_or(&raw["fromRef"]["repository"]["name"]),
        "from": raw["fromRef"]["displayId"], "to": raw["toRef"]["displayId"], "draft": raw["draft"],
    })
}

impl Bitbucket {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "baseURL", "Bitbucket URL")?;
        let token = kit::setting(&self.preferences, "token", "Bitbucket token", None)?;
        Ok(Api::at(format!("{base}/rest/api/latest")).signed("Authorization", "Bearer ", &token))
    }

    async fn all(&self, path: &str, needed: fn(&Value) -> Value) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut start) = (self.api()?, vec![], 0);
        let join = if path.contains('?') { '&' } else { '?' };
        for _ in 0..PAGES {
            let body = api.get(&format!("{path}{join}start={start}&limit=200")).await?;
            rows.extend(body["values"].as_array().ok_or("Bitbucket answered without a list")?.iter().map(needed));
            match body["nextPageStart"].as_u64().filter(|next| *next > start && body["isLastPage"] != true) {
                Some(next) => start = next,
                None => return Ok((rows, false)),
            }
        }
        Ok((rows, true))
    }

    fn draw_repositories(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |r| {
            ["name", "slug", "description", "key", "project"].map(|f| text(r, f)).join(" ")
        });
        let mut rows = vec![];
        for repo in &window.rows {
            let (name, url) = (text(repo, "name"), text(repo, "url"));
            let mut actions = vec![];
            for (title, end) in [("Open Repository", ""), ("Open Branches", "/branches"), ("Open Pull Requests", "/pull-requests")] {
                actions.push(view.action(title, "open", format!("{url}{end}")));
            }
            actions.push(view.action("Show Pull Requests", "push", json!({"name": "pulls", "repo": repo})));
            actions.push(copy(view, "Copy Repository Address", url, "Address copied"));
            actions.push(again.clone());
            let accessories = vec![note(show(&repo["project"]))];
            rows.push(Row { id: &kit::id(&repo["id"]), title: name, subtitle: text(repo, "description"), icon: icon("code", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Repositories", "Repositories that you may see appear here.", &[again]));
        }
        Page::new("Repositories", window.list("Search repositories", rows, json!({})))
    }

    fn draw_pulls(screen: &Value, view: &mut View) -> Page {
        let (again, repo) = (refresh(view), &screen["repo"]);
        let window = kit::window(screen, array(&screen["rows"]), |p| {
            ["title", "description", "author", "repository", "from"].map(|f| text(p, f)).join(" ")
        });
        let mut rows = vec![];
        for pull in &window.rows {
            let (number, name) = (kit::id(&pull["id"]), text(pull, "repository"));
            let url = match text(pull, "url") {
                "" => format!("{}/pull-requests/{number}", text(repo, "url")),
                url => url.to_owned(),
            };
            let actions = vec![view.action("Open Pull Request", "open", url.as_str()), copy(view, "Copy Pull Request Address", &url, "Address copied"), again.clone()];
            let comments = pull["comments"].as_u64().filter(|n| *n > 0).map(|n| if n == 1 { "1 comment".into() } else { format!("{n} comments") });
            let accessories = vec![
                note(if pull["draft"] == true { "Draft" } else { "" }),
                note(if repo.is_null() { name } else { "" }),
                note(comments.unwrap_or_default()),
                note(show(&pull["author"])),
            ];
            // Numbers repeat between repositories.
            let id = format!("{name} {number}");
            let keywords = vec![format!("#{number}")];
            rows.push(Row { id: &id, title: text(pull, "title"), subtitle: text(pull, "description"), icon: icon("arrow-right", "blue"), accessories, keywords, actions }.build());
        }
        let count = rows.len();
        let children = if count == 0 {
            vec![window.nothing("No Open Pull Requests", "There is nothing to review here.", &[again])]
        } else {
            vec![kit::section("Open Pull Requests", count, rows)]
        };
        let title = if repo.is_null() { "My Open Pull Requests".to_owned() } else { format!("Pull Requests of {}", text(repo, "name")) };
        Page::new(title, window.list("Search pull requests", children, json!({})))
    }
}

impl App for Bitbucket {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": if self.command == "searchRepositories" { "repositories" } else { "pulls" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let repo = &screen["repo"];
        let (rows, cut) = match text(screen, "name") {
            "repositories" => self.all("/repos", repository).await?,
            _ if repo.is_null() => self.all("/dashboard/pull-requests?state=OPEN", pull_request).await?,
            _ => {
                let path = format!("/projects/{}/repos/{}/pull-requests?state=OPEN&order=newest", kit::part(text(repo, "key"))?, kit::part(text(repo, "slug"))?);
                self.all(&path, pull_request).await?
            }
        };
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "repositories" { Self::draw_repositories(screen, view) } else { Self::draw_pulls(screen, view) }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Bitbucket { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_come_from_the_server() {
        let raw = json!({"id": 5, "name": "Сайт", "links": {"self": [{"href": "https://git.example/projects/A/repos/browse/browse"}]}});
        assert_eq!(repository(&raw)["url"], "https://git.example/projects/A/repos/browse");
        assert_eq!(repository(&Value::Null)["url"], "");
        assert_eq!((link(&json!({"links": {"self": []}})), link(&json!({"links": {"self": [{}, {"href": "x"}]}}))), ("", "x"));
    }

    #[test]
    fn a_pull_request_belongs_to_the_repository_it_goes_to() {
        let raw = json!({"id": 1, "author": {"user": {"name": "ann"}}, "fromRef": {"repository": {"name": "fork"}}, "toRef": {"repository": {"name": "main"}}});
        assert_eq!((&pull_request(&raw)["repository"], &pull_request(&raw)["author"]), (&json!("main"), &json!("ann")));
        assert_eq!(pull_request(&json!({"fromRef": {"repository": {"name": "fork"}}}))["repository"], "fork");
    }
}
