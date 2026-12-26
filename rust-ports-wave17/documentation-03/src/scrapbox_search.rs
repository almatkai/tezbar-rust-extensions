//! Searches the pages of one Scrapbox (Cosense) project and opens them in the browser.
use crate::kit::{self, text, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "Scrapbox";
const HOST: &str = "https://scrapbox.io";

struct Pages;

/// What a page of the service is called in an address.
fn page_url(project: &str, title: &str) -> String {
    let title = title.trim().replace(' ', "_");
    format!("{HOST}/{}/{}", sdk::encode_component(project), sdk::encode_component(&title))
}

/// The session cookie, also when the user copied it with its name.
fn cookie(raw: &str) -> &str {
    let raw = raw.trim().trim_end_matches(';');
    raw.strip_prefix("connect.sid=").unwrap_or(raw)
}

fn project(preferences: &Value) -> Result<&str, Fault> {
    let name = kit::setting(preferences, "projectName").unwrap_or_default();
    // Some people paste the whole address of the project.
    let name = name.strip_prefix("https://scrapbox.io/").or_else(|| name.strip_prefix("https://cosen.se/")).unwrap_or(name).trim_matches('/');
    if name.is_empty() || name.contains(['/', '?', '#', '\\']) || name.starts_with('.') {
        return Err(Fault::setup("Project Name Needed", "Put the name of your Scrapbox project into the extension settings. It is the first part of its address after scrapbox.io/."));
    }
    Ok(name)
}

/// Asks the service. The cookie goes to this host only: redirects are not followed.
async fn ask(preferences: &Value, path: &str, pairs: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
    let project = sdk::encode_component(project(preferences)?);
    let url = kit::address(&format!("{HOST}/api/pages/{project}{path}"), pairs);
    let token = kit::setting(preferences, "token").map(cookie).unwrap_or_default();
    if !token.is_empty() && (!kit::printable(token) || token.contains([';', ',', '"'])) {
        return Err(Fault::setup("Session Cookie Not Usable", "The cookie in the extension settings has characters that cannot be sent. Copy the value of connect.sid again."));
    }
    let request = || {
        let request = Request::get(&url).limit(6 * 1024 * 1024);
        if token.is_empty() { request } else { request.header("Cookie", format!("connect.sid={token}")) }
    };
    let reply = kit::read(request).await?;
    if matches!(reply.status, 401 | 403) {
        return Err(Fault::setup("No Access to This Project", "A private project needs the cookie of your own session, and it may have expired. Sign in to Scrapbox in the browser and copy the value of the cookie connect.sid into the extension settings."));
    }
    if reply.status == 404 {
        return Err(Fault::setup("Project Not Found", "Scrapbox has no project with this name. Check the name in the extension settings."));
    }
    let answer = kit::judge(&reply, SERVICE)?;
    let pages = kit::rows(&answer["pages"], SERVICE)?;
    let slim = |page: &Value| json!({"title": kit::show(&page["title"]), "line": kit::show(page["lines"].get(0).unwrap_or(&Value::Null))});
    Ok(pages.iter().map(slim).filter(|page| !text(page, "title").is_empty()).collect())
}

/// Those with every word of the query in the title, or all of them when there is none.
fn recent<'a>(query: &str, pages: &'a [Value]) -> Vec<&'a Value> {
    let found: Vec<&Value> = pages.iter().filter(|page| !query.is_empty() && kit::matches(query, text(page, "title"))).collect();
    if found.is_empty() { pages.iter().collect() } else { found }
}

impl App for Pages {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "remote", "shown": kit::ROWS})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        let name = project(preferences)?;
        screen["project"] = json!(name);
        screen["page"] = json!(kit::setting(preferences, "defaultPage").unwrap_or_default());
        if !screen["recent"].is_array() || screen["afresh"] == true {
            match ask(preferences, "", &[("sort", "accessed"), ("limit", "1000")]).await {
                Ok(pages) => {
                    let pages: Vec<Value> = pages.iter().map(|page| json!({"title": page["title"]})).collect();
                    kit::save(ctx, "recent", json!({"project": name, "pages": pages})).await?;
                    screen["recent"] = pages.into();
                }
                Err(fault) => {
                    // The titles of last time are still useful while the network is away.
                    let saved = kit::saved(ctx, "recent").await;
                    if fault.settings || saved["project"] != name || !saved["pages"].is_array() {
                        return Err(fault);
                    }
                    screen["recent"] = saved["pages"].clone();
                }
            }
        }
        let query = text(screen, "query").trim().to_owned();
        screen["found"] = if query.is_empty() { Value::Null } else { ask(preferences, "/search/query", &[("q", &query)]).await?.into() };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (project, query) = (text(screen, "project"), text(screen, "query").trim());
        let refresh = kit::refresh(view);
        let mut line = |id: String, title: &str, subtitle: &str, icon: &str, url: &str| {
            let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy Link", url, "Link copied"), refresh.clone()];
            Row { id: &id, title, subtitle, icon: kit::icon(icon, "primaryText"), actions, ..Row::default() }.build()
        };
        let mut parts = vec![];
        let found = kit::array(&screen["found"]);
        if query.is_empty() {
            let page = text(screen, "page");
            let (title, url) = if page.is_empty() { (project.to_owned(), format!("{HOST}/{}/", sdk::encode_component(project))) } else { (format!("{project}/{page}"), page_url(project, page)) };
            parts.push(ui::section("Open Default Page", vec![line("home".into(), &title, "", "⌂", &url)]));
        } else if found.is_empty() {
            parts.push(ui::section("Create New Page", vec![line("new".into(), query, "", "✎",&page_url(project, query))]));
        }
        let mut rows = vec![];
        for (index, page) in found.iter().take(kit::ROWS).enumerate() {
            let title = text(page, "title");
            rows.push(line(format!("f{index}"), title, text(page, "line"), "magnifyingglass", &page_url(project, title)));
        }
        if !rows.is_empty() {
            parts.push(ui::section("Search", rows));
        }
        let titles = recent(query, kit::array(&screen["recent"]));
        let shown = screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(kit::ROWS);
        let mut rows = vec![];
        for (index, page) in titles.iter().take(shown).enumerate() {
            let title = text(page, "title");
            rows.push(line(format!("r{index}"), title, "", "clock", &page_url(project, title)));
        }
        if !rows.is_empty() {
            parts.push(ui::section("Recent Titles", rows));
        }
        ("Search Scrapbox".into(), kit::list(parts, kit::props(screen, "Search pages", titles.len() > shown)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Pages, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_keep_foreign_titles_whole() {
        assert_eq!(page_url("my-team", "План / 2026?"), "https://scrapbox.io/my-team/%D0%9F%D0%BB%D0%B0%D0%BD_%2F_2026%3F");
        assert_eq!([cookie("s%3Aabc.def"), cookie(" connect.sid=s%3Aabc; ")], ["s%3Aabc.def", "s%3Aabc"]);
    }

    #[test]
    fn a_project_is_one_part_of_an_address() {
        let read = |name: &str| project(&json!({"projectName": name})).map(str::to_owned).ok();
        assert_eq!([read("help-jp"), read("https://scrapbox.io/help-jp/"), read(""), read("a/b"), read("..")], [Some("help-jp".into()), Some("help-jp".into()), None, None, None]);
    }

    #[test]
    fn recent_titles_are_narrowed_or_all_shown() {
        let pages = [json!({"title": "Дом и сад"}), json!({"title": "Plan"})];
        assert_eq!(recent("САД дом", &pages), [&pages[0]]);
        assert_eq!(recent("none", &pages).len(), 2);
        assert_eq!(recent("", &pages).len(), 2);
    }
}
