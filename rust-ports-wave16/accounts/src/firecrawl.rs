//! Makes an llms.txt file: Firecrawl finds the pages of a site and describes each one.
use crate::kit::{self, text, After, App, Fault, Page, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

const API: &str = "https://api.firecrawl.dev/v2";
const SERVICE: &str = "Firecrawl";
const SITE: &str = "https://firecrawl.dev";
const KEYS: (&str, &str) = ("Open Firecrawl API Keys", "https://www.firecrawl.dev/app/api-keys");
const PREVIEW: usize = 60_000;
/// A file larger than this is cut after a whole page.
const LARGEST: usize = 1_500_000;
const PATIENCE: u64 = 5;

struct Generator<'a> {
    key: &'a str,
}

impl Generator<'_> {
    fn judge(reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
        match reply.status {
            401 => Err(Fault::setup("API Key Refused", "Firecrawl did not accept the API key. Check it in the extension settings.", Some(KEYS))),
            402 => Err(Fault::titled("Not Enough Credits", "This needs more Firecrawl credits than the account has. Choose fewer pages or add credits.")),
            400 | 422 => Err(Fault::titled("Request Refused", "Firecrawl cannot read this address. Check it and try again.")),
            _ => {
                let answer = kit::judge(reply, SERVICE)?;
                if answer["success"] == false {
                    return Err(Fault::titled("Firecrawl Could Not Do This", ui::clean_line(text(&answer, "error"), 300)));
                }
                Ok(answer)
            }
        }
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let request = Request::post(format!("{API}{path}"), body).bearer(self.key).timeout(60);
        Self::judge(request.send().await?)
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        Self::judge(kit::read(|| Request::get(url).bearer(self.key).limit(32 * 1024 * 1024).timeout(40)).await?)
    }

    /// The pages of the site, the given one first.
    async fn pages(&self, site: &str, most: usize) -> Result<Vec<String>, Fault> {
        let answer = self.post("/map", json!({"url": site, "limit": most, "includeSubdomains": false})).await?;
        Ok(chosen(site, &answer["links"], most))
    }

    async fn start(&self, pages: &[String], full: bool) -> Result<String, Fault> {
        let mut formats = vec![json!({
            "type": "json",
            "prompt": "Name this page in three or four words and say in nine or ten words what it is useful for.",
            "schema": {"type": "object", "properties": {"title": {"type": "string"}, "description": {"type": "string"}}, "required": ["title", "description"]},
        })];
        if full {
            formats.push(json!("markdown"));
        }
        let answer = self.post("/batch/scrape", json!({"urls": pages, "formats": formats, "onlyMainContent": true})).await?;
        let id = text(&answer, "id");
        let valid = !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if valid { Ok(id.into()) } else { Err(Fault::titled("Unreadable Answer", "Firecrawl did not start the job. Try again later.")) }
    }

    async fn look(&self, screen: &mut Value) -> Result<(), Fault> {
        let first = format!("{API}/batch/scrape/{}", text(screen, "id"));
        let mut answer = self.get(&first).await?;
        screen["done"] = answer["completed"].clone();
        match text(&answer, "status") {
            "completed" => {}
            "failed" | "cancelled" => {
                return Err(Fault::titled("Firecrawl Stopped", "Firecrawl could not finish reading this site. Go back and try again."));
            }
            _ => return Ok(()),
        }
        let mut found = kit::array(&answer["data"]).to_vec();
        for _ in 0..50 {
            // The key only goes to Firecrawl, wherever the answer points.
            let next = text(&answer, "next").to_owned();
            if !next.starts_with(&format!("{API}/")) {
                break;
            }
            answer = self.get(&next).await?;
            found.extend(kit::array(&answer["data"]).iter().cloned());
        }
        let pages: Vec<&str> = kit::array(&screen["pages"]).iter().filter_map(Value::as_str).collect();
        let files = files(text(screen, "site"), &pages, &found);
        if files.count == 0 {
            return Err(Fault::titled("No Readable Pages", "Firecrawl could not read any page of this site."));
        }
        screen["result"] = json!({"index": files.index, "full": files.full, "count": files.count, "cut": files.cut});
        Ok(())
    }
}

/// What the user typed as a full address.
fn site(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    Url::parse(&full)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some_and(|host| host.contains('.')) && url.username().is_empty() && url.password().is_none())
        .filter(|_| !raw.is_empty() && raw.len() <= 2000)
        .map(Into::into)
        .ok_or_else(|| "Enter a web address such as https://example.com".into())
}

fn most(raw: &str) -> Result<usize, String> {
    match raw.trim() {
        "" => Ok(10),
        raw => raw.parse().ok().filter(|n| (1..=100).contains(n)).ok_or_else(|| "Enter a number from 1 to 100".into()),
    }
}

/// Addresses that only differ in the last slash are the same page.
fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn chosen(site: &str, links: &Value, most: usize) -> Vec<String> {
    let mut pages = vec![site.to_owned()];
    for link in kit::array(links) {
        let Some(url) = link.as_str().or(link["url"].as_str()) else { continue };
        if tezbar_port_kit::web::safe_link(url).is_some() && !pages.iter().any(|page| same(page, url)) {
            pages.push(url.into());
        }
    }
    pages.truncate(most);
    pages
}

#[derive(Debug, Default, PartialEq)]
struct Files {
    index: String,
    full: String,
    count: usize,
    cut: bool,
}

/// Both files, in the order of the site map. Pages that answered with an error are left out.
fn files(site: &str, pages: &[&str], found: &[Value]) -> Files {
    let source = |page: &Value| {
        let about = &page["metadata"];
        [text(about, "sourceURL"), text(about, "url")].into_iter().find(|url| !url.is_empty()).unwrap_or_default().to_owned()
    };
    let mut ordered: Vec<(usize, String, &Value)> = found
        .iter()
        .map(|page| (source(page), page))
        .filter(|(url, page)| !url.is_empty() && kit::number(&page["metadata"]["statusCode"]).is_none_or(|status| status < 400.0))
        .map(|(url, page)| (pages.iter().position(|known| same(known, &url)).unwrap_or(pages.len()), url, page))
        .collect();
    ordered.sort_by_key(|(place, ..)| *place);
    let mut files = Files { index: format!("# {site} llms.txt\n\n"), full: format!("# {site} llms-full.txt\n\n"), ..Files::default() };
    for (_, url, page) in ordered {
        let line = |name: &str| ui::clean_line(text(&page["json"], name), 300);
        let title = [line("title"), ui::clean_line(text(&page["metadata"], "title"), 300), url.clone()].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
        let title = title.replace(['[', ']'], "");
        let about = line("description");
        files.index.push_str(&format!("- [{title}]({url}){}\n", if about.is_empty() { String::new() } else { format!(": {about}") }));
        files.count += 1;
        let content = text(page, "markdown").trim();
        if !content.is_empty() {
            if files.full.len() + content.len() > LARGEST {
                files.cut = true;
            } else if !files.cut {
                files.full.push_str(&format!("## {title}\n{url}\n\n{content}\n\n"));
            }
        }
    }
    files
}

fn fence(content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}markdown\n{content}\n{fence}")
}

impl App for Generator<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your Firecrawl API Key", "Reading a whole site needs an API key. Create one at firecrawl.dev and paste it in the extension settings.", Some(KEYS)));
        }
        if text(screen, "kind") != "job" || screen["result"].is_object() {
            return Ok(());
        }
        match self.look(screen).await {
            Ok(()) => {
                screen["missed"] = json!(0);
                Ok(())
            }
            // The job goes on at Firecrawl, so a short network problem is no reason to stop looking.
            Err(fault) if screen["seen"] == true && !["Firecrawl Stopped", "No Readable Pages"].contains(&fault.title.as_str()) => {
                let missed = screen["missed"].as_u64().unwrap_or_default() + 1;
                screen["missed"] = json!(missed % PATIENCE);
                if missed >= PATIENCE { Err(fault) } else { Ok(()) }
            }
            Err(fault) => Err(fault),
        }?;
        screen["seen"] = json!(true);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "form" {
            let submit = view.submit("Generate", "generate", Value::Null);
            let fields = vec![
                kit::field("TextField", "url", "URL", screen, json!(""), json!({"required": true, "placeholder": "https://example.com"})),
                kit::field("Checkbox", "showFullText", "Options", screen, json!(false), json!({"label": "Get llms-full.txt", "info": "The whole text of every page instead of the list"})),
                kit::field("TextField", "maxUrls", "Max URLs", screen, json!("10"), json!({"placeholder": "1 to 100", "info": "Firecrawl charges credits for every page"})),
            ];
            return Page::new("Generate LLMs.txt", kit::form(fields, vec![submit]));
        }
        let result = &screen["result"];
        if result.is_object() { finished(screen, view) } else { running(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "generate" => {
                let form = &payload["formValues"];
                let (site, most) = (site(text(form, "url")), most(text(form, "maxUrls")));
                let errors: Vec<(&str, String)> =
                    [("url", site.as_ref().err()), ("maxUrls", most.as_ref().err())].into_iter().filter_map(|(field, error)| Some((field, error?.clone()))).collect();
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let (site, full) = (site?, form["showFullText"] == true);
                let pages = self.pages(&site, most?).await?;
                let id = self.start(&pages, full).await?;
                Ok(After::Push(json!({"kind": "job", "id": id, "site": site, "pages": pages, "wantsFull": full, "since": Utc::now().timestamp()})))
            }
            "copy-file" => {
                let name = if data == "full" { "full" } else { "index" };
                ui::checked(sdk::copy(ctx, text(&screen["result"], name)).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said(if name == "full" { "Copied llms-full.txt" } else { "Copied llms.txt" }.into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn running(screen: &Value, view: &mut View) -> Page {
    let total = kit::array(&screen["pages"]).len();
    let done = screen["done"].as_u64().unwrap_or_default();
    let seconds = (Utc::now().timestamp() - screen["since"].as_i64().unwrap_or_default()).clamp(0, 86_400);
    let refresh = kit::refresh(view);
    let markdown = format!(
        "# Reading {}\n\nFirecrawl has read {done} of {total} pages. This page updates by itself.\n\nTime so far: {}:{:02}",
        ui::escape_markdown(text(screen, "site")), seconds / 60, seconds % 60
    );
    let mut page = Page::new("Generating", kit::detail(&markdown, &[], vec![refresh]));
    page.poll = Some(2000);
    page
}

fn finished(screen: &Value, view: &mut View) -> Page {
    let result = &screen["result"];
    let full = screen["wantsFull"] == true;
    let content = text(result, if full { "full" } else { "index" }).trim();
    let shown = ui::bounded(content, PREVIEW);
    let mut markdown = fence(&shown);
    if shown.len() < content.len() {
        markdown.push_str("\n\nThis is the beginning. Copy the file to get all of it.");
    }
    if full && result["cut"] == true {
        markdown.push_str("\n\nThe site is very large, so the last pages are left out of the file.");
    }
    let mut actions = vec![view.action("Copy llms.txt", "copy-file", "index")];
    if full {
        actions.insert(0, view.action("Copy llms-full.txt", "copy-file", "full"));
    }
    let rows = [("Site", text(screen, "site").to_owned()), ("Pages", result["count"].to_string())];
    Page::new(if full { "llms-full.txt" } else { "llms.txt" }, kit::detail(&markdown, &rows, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-firecrawl" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, SITE).await?;
        return Ok(sdk::no_view("Opened Firecrawl"));
    }
    let app = Generator { key: text(&payload["preferences"], "apiKey").trim() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_checked() {
        assert_eq!(site(" example.com/a "), Ok("https://example.com/a".into()));
        for bad in ["", "localhost", "ftp://a.example", "https://u:p@a.example", "привет"] {
            assert!(site(bad).is_err(), "{bad}");
        }
        assert_eq!((most(""), most(" 25 ")), (Ok(10), Ok(25)));
        for bad in ["0", "101", "-1", "ten", "😀"] {
            assert!(most(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pages_are_chosen_once() {
        let links = json!([{"url": "https://a.example"}, "https://a.example/b", {"url": "https://a.example/b/"}, {"title": "x"}, {"url": "javascript:x"}, {"url": "https://a.example/c"}]);
        assert_eq!(chosen("https://a.example/", &links, 10), ["https://a.example/", "https://a.example/b", "https://a.example/c"]);
        assert_eq!(chosen("https://a.example/", &links, 1).len(), 1);
    }

    #[test]
    fn files_keep_the_order_of_the_site() {
        let page = |url: &str, title: &str, status: Value| json!({"metadata": {"sourceURL": url, "statusCode": status, "title": "Fallback"}, "json": {"title": title, "description": "О чём\nэто"}, "markdown": "Text 😀"});
        let found = [page("https://a.example/b", "B [1]", json!(200)), page("https://a.example/gone", "Gone", json!(404)), page("https://a.example", "", Value::Null), json!({})];
        let files = files("https://a.example/", &["https://a.example/", "https://a.example/b"], &found);
        assert_eq!(files.index, "# https://a.example/ llms.txt\n\n- [Fallback](https://a.example): О чём это\n- [B 1](https://a.example/b): О чём это\n");
        assert!(files.full.contains("## Fallback\nhttps://a.example\n\nText 😀\n\n## B 1") && files.count == 2 && !files.cut);
        assert_eq!(super::files("x", &[], &[]).count, 0);
    }

    #[test]
    fn a_huge_site_is_cut_at_a_page() {
        let page = json!({"metadata": {"sourceURL": "https://a.example"}, "markdown": "я".repeat(400_000)});
        let files = files("s", &[], &[page.clone(), page]);
        assert!(files.cut && files.count == 2 && files.full.ends_with("я\n\n"));
    }
}
