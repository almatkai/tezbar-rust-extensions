//! Namuwiki: search, recent changes and trending searches of the Korean wiki namu.wiki.
use crate::{
    html,
    kit::{self, text, After, App, Fault, Page, Row, View},
    net::{address, part, Service},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const HOME: &str = "https://namu.wiki/";

struct Namu;

fn service() -> Service {
    Service { name: "Namuwiki", reason: |_| None, secret: String::new() }
}

fn link(document: &str) -> String {
    format!("https://namu.wiki/w/{}", part(document))
}

/// The page that asks for proof that a person is reading.
fn is_guarded(status: u16, page: &str) -> bool {
    let start = page.get(..page.len().min(4000)).unwrap_or(page);
    matches!(status, 403 | 429 | 503) || ["Just a moment", "cf-challenge", "cf-chl-"].iter().any(|sign| start.contains(sign))
}

fn guarded() -> Fault {
    Fault::titled("Blocked by Namuwiki", "Namuwiki wants to check that a person is reading, and only a web browser can do that. Open the wiki in your browser, or try again later.").with("Open Namuwiki", "open", HOME)
}

/// The results of a search page, or `None` when the page is not one.
fn results(page: &str) -> Option<Vec<Value>> {
    let page = html::page(page);
    let root = page.root_element();
    html::first(root, "section")?;
    let base = Url::parse(HOME).ok()?;
    let mut found: Vec<Value> = vec![];
    for heading in html::all(root, "section div > h4") {
        let Some(title) = html::first(heading, "a[href]") else { continue };
        let Some(link) = title.value().attr("href").and_then(|href| base.join(href).ok()).filter(|link| link.host_str() == Some("namu.wiki") && link.path().starts_with("/w/")) else { continue };
        let about = heading.next_siblings().find(|next| next.value().is_element()).map(html::line).unwrap_or_default();
        let name = ui::clean_line(&html::line(*title), 400);
        if !name.is_empty() && !found.iter().any(|row| text(row, "link") == link.as_str()) {
            found.push(json!({"name": name, "link": link.as_str(), "about": ui::clean_line(&about, 600)}));
        }
    }
    Some(found)
}

impl Namu {
    async fn search(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        screen["rows"] = json!([]);
        if query.is_empty() {
            return Ok(());
        }
        let address = address("https://namu.wiki/Search", &[("target", "title_content"), ("q", &query), ("namespace", "문서")]);
        let reply = service().ask(|| web::Request::get(&address).header("Accept", "text/html")).await?;
        let page = reply.text();
        if is_guarded(reply.status, &page) {
            return Err(guarded());
        }
        if !reply.ok() {
            return Err(service().refused(&reply));
        }
        let rows = kit::blocking(move || results(&page)).await?;
        let changed = || Fault::titled("Unexpected Page", "The search page of Namuwiki looks different from before, so its results could not be read.").with("Open in Browser", "open", address.as_str());
        screen["rows"] = rows.ok_or_else(changed)?.into();
        Ok(())
    }

    async fn recent(&self, screen: &mut Value) -> Result<(), Fault> {
        let reply = service().ask(|| web::Request::get("https://namu.wiki/sidebar.json")).await?;
        if is_guarded(reply.status, &reply.text()) {
            return Err(guarded());
        }
        let answer = service().judge(&reply)?;
        let rows = answer.as_array().ok_or_else(|| service().strange())?.iter().take(kit::MOST).filter_map(|change| {
            let name = ui::clean_line(text(change, "document"), 400);
            let time = change["date"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0)).map(|at| at.with_timezone(&chrono::Local).format("%H:%M:%S").to_string());
            // The address needs the name as it is, also with two spaces in it.
            (!name.is_empty()).then(|| json!({"name": name, "link": link(text(change, "document")), "note": time.unwrap_or("N/A".into())}))
        });
        screen["rows"] = rows.collect::<Vec<_>>().into();
        Ok(())
    }

    async fn trending(&self, screen: &mut Value) -> Result<(), Fault> {
        let gone = |why: &str| {
            let message = format!("{why} In December 2026 the address of the ranking, search.namu.wiki, no longer existed. The search and the recent changes still work.");
            Fault::titled("No Trending Searches", message).with("Open Namuwiki", "open", HOME)
        };
        let reply = web::Request::get("https://search.namu.wiki/api/ranking").send().await.map_err(|error| gone(&format!("{}.", error.trim_end_matches('.'))))?;
        if !reply.ok() {
            return Err(gone(&service().refused(&reply).message));
        }
        let answer = service().judge(&reply)?;
        let names = answer.as_array().ok_or_else(|| service().strange())?.iter().filter_map(Value::as_str).filter(|name| !name.trim().is_empty());
        let rows = names.take(kit::ROWS).enumerate().map(|(place, name)| json!({"name": ui::clean_line(name, 400), "link": link(name), "note": (place + 1).to_string()}));
        screen["rows"] = rows.collect::<Vec<_>>().into();
        Ok(())
    }
}

impl App for Namu {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "search-documents" => json!({"kind": "search", "server": true, "query": ui::bounded(text(payload, "searchText"), 400)}),
            "trending-searches" => json!({"kind": "trending", "local": true}),
            _ => json!({"kind": "recent", "local": true}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "search" => self.search(screen).await,
            "trending" => self.trending(screen).await,
            _ => self.recent(screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let search = screen["kind"] == "search";
        let (found, more) = if search { (kit::array(&screen["rows"]).iter().collect(), false) } else { kit::matching(screen, |row| text(row, "name").to_owned()) };
        let total = found.len();
        let mut rows = vec![];
        for row in found {
            let actions = vec![view.action("Open in Browser", "open", text(row, "link")), kit::refresh(view)];
            rows.push(Row { id: text(row, "link"), title: text(row, "name"), subtitle: text(row, "about"), accessories: vec![kit::note(text(row, "note"))], actions, ..Row::default() }.build());
        }
        let now = chrono::Local::now();
        let (title, section, place) = match text(screen, "kind") {
            "search" => ("Search Documents", format!("Search Results ({total})"), "Search documents in namu.wiki..."),
            "trending" => ("Trending Searches", format!("Current Trending Documents, {}", now.format("%Y-%m-%d %H:%M")), "Search in this list"),
            _ => ("Recently Changed Documents", format!("Recently Changed Documents on {}", now.format("%Y-%m-%d")), "Search in this list"),
        };
        let rows = if rows.is_empty() {
            let again = kit::refresh(view);
            let typed = !text(screen, "query").trim().is_empty();
            let (title, message) = if search && !typed { ("Search Namuwiki", "Type what you are looking for. The wiki is in Korean.") } else { ("No Documents Found", "Try other words.") };
            vec![ui::empty("List.EmptyView", title, message, &[again])]
        } else {
            vec![ui::section(&section, rows)]
        };
        Page::new(title, kit::list(rows, kit::searched(place, screen, more)))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Namu, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_pages_are_read() {
        let page = "<section><div><h4><span><svg></svg></span><a href='/w/%EA%B3%A0'>고 &amp; <b>양이</b></a></h4><div>One <span>two</span>\n three 🐈</div></div>\
            <div><h4><a href='https://evil.example/w/x'>Else</a></h4><div>x</div></div><div><h4><a href='/w/%EA%B3%A0'>Again</a></h4></div><div><h4><a href='/w/B'>Bare</a></h4></div></section>";
        let rows = results(page).unwrap();
        assert_eq!(rows, [json!({"name": "고 & 양이", "link": "https://namu.wiki/w/%EA%B3%A0", "about": "One two three 🐈"}), json!({"name": "Bare", "link": "https://namu.wiki/w/B", "about": ""})]);
        assert_eq!(results("<section><nav></nav></section>"), Some(vec![]));
        assert_eq!(results("<p>A new design</p>"), None);
    }

    #[test]
    fn names_become_addresses() {
        assert_eq!(link("엘든 링/등장인물?"), "https://namu.wiki/w/%EC%97%98%EB%93%A0%20%EB%A7%81%2F%EB%93%B1%EC%9E%A5%EC%9D%B8%EB%AC%BC%3F");
        assert_eq!(link(".."), "https://namu.wiki/w/_");
    }

    #[test]
    fn a_guard_is_told_from_a_page() {
        assert!(is_guarded(403, "") && is_guarded(200, "<title>Just a moment...</title>"));
        assert!(!is_guarded(200, "<section>protected by hCaptcha</section>") && !is_guarded(404, ""));
        assert!(!is_guarded(200, &"고".repeat(3000)));
    }
}
