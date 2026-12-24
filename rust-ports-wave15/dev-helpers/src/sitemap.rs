//! Sitemap: search the pages a website lists in its sitemap.
use crate::{shared, tab};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::Read,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const TITLE: &str = "Search Sitemap";
const MOST_PAGES: usize = 10_000;
const MOST_FILES: usize = 2_000;
const MOST_DEPTH: usize = 5;
const DOWNLOAD: usize = 24 * 1024 * 1024;
/// The sitemap format allows 50 MB for one file.
const UNPACKED: u64 = 52 * 1024 * 1024;
const AT_ONCE: usize = 6;
const DEADLINE: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, PartialEq)]
struct Page {
    url: String,
    title: String,
    changed: String,
    often: String,
    priority: String,
}

/// What one file holds: pages, or addresses of more files.
#[derive(Debug, Default, PartialEq)]
struct File {
    pages: Vec<Page>,
    files: Vec<Url>,
    foreign: usize,
    /// The host the file was read from.
    site: String,
}

#[derive(Default)]
struct Found {
    pages: Vec<Page>,
    /// What is missing from the list, in words.
    notes: Vec<String>,
}

/// The last sites looked at, newest first.
static LOADED: Mutex<Vec<(String, Arc<Found>)>> = Mutex::new(vec![]);

fn remembered(site: &str) -> Option<Arc<Found>> {
    let loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    loaded.iter().find(|(known, _)| known == site).map(|(_, found)| found.clone())
}

fn remember(site: &str, found: Arc<Found>) {
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    loaded.retain(|(known, _)| known != site);
    loaded.insert(0, (site.to_owned(), found));
    loaded.truncate(5);
}

// ---------------------------------------------------------------- Reading

/// Whether an address belongs to the website: the same host or one below it.
fn belongs(site: &str, url: &Url) -> bool {
    let bare = |host: &str| host.trim_start_matches("www.").trim_end_matches('.').to_owned();
    let (site, host) = (bare(site), bare(url.host_str().unwrap_or_default()));
    host == site || host.strip_suffix(&site).is_some_and(|rest| rest.ends_with('.'))
}

fn unpack(body: Vec<u8>) -> Result<String, String> {
    let bytes = if body.starts_with(&[0x1f, 0x8b]) {
        let mut out = vec![];
        let read = flate2::read::MultiGzDecoder::new(body.as_slice()).take(UNPACKED + 1).read_to_end(&mut out);
        read.map_err(|_| "The compressed sitemap is damaged")?;
        if out.len() as u64 > UNPACKED {
            return Err("The sitemap is too large".into());
        }
        out
    } else {
        body
    };
    Ok(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').trim().to_owned())
}

fn page(url: &Url, changed: &str, often: &str, priority: &str) -> Page {
    let last = url.path_segments().and_then(|mut parts| parts.rfind(|p| !p.is_empty()));
    let title = last.map_or_else(|| url.host_str().unwrap_or_default().to_owned(), shared::unescaped);
    Page {
        url: url.as_str().to_owned(),
        title: ui::clean_line(&title, 300),
        // The day is enough; the time of day only makes the row longer.
        changed: ui::clean_line(changed, 100).chars().take(10).collect(),
        often: ui::clean_line(often, 20),
        priority: ui::clean_line(priority, 10),
    }
}

fn read(text: &str, at: &Url, site: &str) -> Result<File, String> {
    const NOT_ONE: &str = "The website did not answer with a sitemap";
    let mut file = File { site: site.to_owned(), ..File::default() };
    let address = |raw: &str| {
        let url = at.join(raw.trim()).ok()?;
        web::safe_link(url.as_str()).map(|_| url)
    };
    if !text.starts_with('<') {
        // The plain form: one address on each line.
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let url = shared::web_url(line).filter(|_| line.contains("://")).ok_or(NOT_ONE)?;
            if belongs(site, &url) {
                file.pages.push(page(&url, "", "", ""));
            } else {
                file.foreign += 1;
            }
        }
        return if file.pages.is_empty() && file.foreign == 0 { Err(NOT_ONE.into()) } else { Ok(file) };
    }
    let options = roxmltree::ParsingOptions { nodes_limit: 2_000_000, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(text, options).map_err(|_| NOT_ONE)?;
    let root = document.root_element();
    let index = match root.tag_name().name() {
        "urlset" => false,
        "sitemapindex" => true,
        _ => return Err(NOT_ONE.into()),
    };
    for entry in root.children().filter(|n| matches!(n.tag_name().name(), "url" | "sitemap")) {
        let get = |name: &str| {
            let child = entry.children().find(|c| c.tag_name().name() == name);
            child.and_then(|c| c.text()).unwrap_or_default().trim()
        };
        let Some(url) = address(get("loc")).filter(|_| !get("loc").is_empty()) else { continue };
        if !belongs(site, &url) {
            file.foreign += 1;
        } else if index {
            file.files.push(url);
        } else {
            file.pages.push(page(&url, get("lastmod"), get("changefreq"), get("priority")));
        }
    }
    Ok(file)
}

/// Loads one file.
async fn fetch(url: Url, site: String) -> Result<File, String> {
    let (reply, at) = shared::load(&url, "application/xml, text/xml, */*;q=0.5", DOWNLOAD, 20).await?;
    let reply = match reply.status {
        404 | 410 => return Err("The website has no sitemap at the usual address".into()),
        _ => reply.success()?,
    };
    // A website that moved lists its pages under the new host.
    let site = if belongs(&site, &at) { site } else { at.host_str().unwrap_or_default().to_owned() };
    tokio::task::spawn_blocking(move || read(&unpack(reply.body)?, &at, &site))
        .await
        .map_err(|_| "The sitemap could not be read")?
}

/// The `Sitemap:` lines of robots.txt.
async fn announced(site: &Url) -> Vec<Url> {
    let Ok(robots) = site.join("/robots.txt") else { return vec![] };
    let Ok((reply, at)) = shared::load(&robots, "text/plain, */*;q=0.5", 1024 * 1024, 12).await else { return vec![] };
    if !reply.ok() {
        return vec![];
    }
    named_in(&reply.text(), &at)
}

fn named_in(robots: &str, at: &Url) -> Vec<Url> {
    let named = robots.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        let value = value.split_whitespace().next()?;
        let url = at.join(value).ok().filter(|_| key.trim().eq_ignore_ascii_case("sitemap"))?;
        web::safe_link(url.as_str()).map(|_| url)
    });
    named.take(50).collect()
}

fn is_file(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    path.ends_with(".xml") || path.ends_with(".xml.gz")
}

/// The first file or files of a website.
async fn start(site: &Url) -> Result<Vec<File>, String> {
    let host = site.host_str().unwrap_or_default().to_owned();
    if is_file(site) {
        return Ok(vec![fetch(site.clone(), host).await?]);
    }
    let usual = site.join("/sitemap.xml").map_err(|_| "Invalid address")?;
    let reason = match fetch(usual, host.clone()).await {
        Ok(file) => return Ok(vec![file]),
        Err(reason) => reason,
    };
    let mut files = vec![];
    let named = announced(site).await.into_iter().filter(|url| belongs(&host, url)).collect();
    for answer in together(named, &host).await {
        files.extend(answer.ok());
    }
    if files.is_empty() { Err(reason) } else { Ok(files) }
}

/// Loads files a few at a time and keeps their order.
async fn together(urls: Vec<Url>, site: &str) -> Vec<Result<File, String>> {
    let mut answers = vec![];
    for group in urls.chunks(AT_ONCE) {
        let running: Vec<_> = group.iter().map(|url| tokio::spawn(fetch(url.clone(), site.to_owned()))).collect();
        for task in running {
            answers.push(task.await.unwrap_or_else(|_| Err("Interrupted".into())));
        }
    }
    answers
}

async fn collect(site: &Url) -> Result<Found, String> {
    let begun = Instant::now();
    let mut level = shared::within(40, start(site)).await?;
    let host = level.first().map(|file| file.site.clone()).unwrap_or_default();
    let mut pages: Vec<Page> = vec![];
    let mut listed: HashSet<String> = HashSet::new();
    let mut visited: HashSet<Url> = HashSet::new();
    let (mut foreign, mut failed, mut cut) = (0, 0, false);
    for depth in 0..=MOST_DEPTH {
        let mut next: Vec<Url> = vec![];
        for file in level.drain(..) {
            foreign += file.foreign;
            next.extend(file.files.into_iter().filter(|url| visited.insert(url.clone())));
            pages.extend(file.pages.into_iter().filter(|page| listed.insert(page.url.clone())));
        }
        if next.is_empty() {
            break;
        }
        if depth == MOST_DEPTH {
            cut = true;
            break;
        }
        for group in next.chunks(AT_ONCE) {
            let read: usize = pages.len() + level.iter().map(|f| f.pages.len()).sum::<usize>();
            if read >= MOST_PAGES || visited.len() > MOST_FILES || begun.elapsed() > DEADLINE {
                cut = true;
                break;
            }
            for answer in together(group.to_vec(), &host).await {
                match answer {
                    Ok(file) => level.push(file),
                    Err(_) => failed += 1,
                }
            }
        }
    }
    if pages.len() > MOST_PAGES {
        pages.truncate(MOST_PAGES);
        cut = true;
    }
    if pages.is_empty() && failed > 0 {
        return Err("The sitemap points to files that could not be loaded".into());
    }
    let mut notes = vec![];
    if cut {
        notes.push(format!("The sitemap is large: only the first {} pages are listed", pages.len()));
    }
    if failed > 0 {
        notes.push(format!("{failed} sitemap files could not be loaded"));
    }
    if foreign > 0 {
        notes.push(format!("{foreign} addresses of other websites were left out"));
    }
    Ok(Found { pages, notes })
}

// ---------------------------------------------------------------- Screen

fn matching<'a>(pages: &'a [Page], query: &str) -> Vec<&'a Page> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let fits = |page: &&Page| {
        let (title, url) = (page.title.to_lowercase(), page.url.to_lowercase());
        words.iter().all(|w| title.contains(w) || url.contains(w))
    };
    pages.iter().filter(fits).collect()
}

fn row(view: &mut ui::View, page: &Page) -> Value {
    let actions = vec![view.action("Open Page", "open", page.url.as_str()), view.action("Copy URL", "copy", page.url.as_str())];
    let mut row = ui::list_item(&page.url, &page.title, &page.url, None, actions);
    let mut facts = vec![];
    for (text, tooltip) in [(&page.often, "Change frequency"), (&page.priority, "Priority"), (&page.changed, "Last changed")] {
        if !text.is_empty() {
            facts.push(json!({"text": text, "tooltip": tooltip}));
        }
    }
    row["props"]["accessories"] = json!(facts);
    row
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let site = ui::text(state, "site").to_owned();
    let mut more = false;
    let children = match (state["problem"].as_str(), remembered(&site)) {
        (Some(reason), _) => vec![shared::nothing("Could not read a sitemap", reason, std::slice::from_ref(&refresh))],
        (None, None) => vec![shared::nothing("Nothing loaded yet", "Choose Refresh to load the sitemap", std::slice::from_ref(&refresh))],
        (None, Some(found)) => {
            let pages = matching(&found.pages, ui::text(state, "query"));
            more = shared::has_more(state, pages.len());
            let rows: Vec<Value> = pages.iter().take(shared::shown(state)).map(|page| row(&mut view, page)).collect();
            if rows.is_empty() {
                let text = if found.pages.is_empty() { "The sitemap lists no pages" } else { "Try another search" };
                vec![shared::nothing("No pages found", text, std::slice::from_ref(&refresh))]
            } else {
                vec![ui::section(&shared::counted(state, pages.len(), "pages"), rows)]
            }
        }
    };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search pages", "__hasServerSearch": true, "filtering": false,
               "__hasMore": more, "actionIds": [refresh]}),
        children,
    );
    let host = Url::parse(&site).ok().and_then(|u| u.host_str().map(str::to_owned));
    shared::finish(view, state, &host.map_or(TITLE.into(), |host| format!("Sitemap of {host}")), root)
}

/// Finds the website, loads its sitemap and draws it.
async fn open(state: &mut Value, fresh: bool) -> Value {
    let answer = async {
        let site = match state["site"].as_str() {
            Some(site) => Url::parse(site).ok(),
            None => {
                let page = tab::current().await?;
                shared::web_url(&page)
            }
        };
        let site = site.ok_or("The browser is not showing a website. Open one, or type its address.")?;
        let found = match remembered(site.as_str()).filter(|_| !fresh) {
            Some(found) => found,
            None => Arc::new(collect(&site).await?),
        };
        Ok::<_, String>((site, found))
    };
    match answer.await {
        Ok((site, found)) => {
            remember(site.as_str(), found.clone());
            state["site"] = json!(site.as_str());
            state["problem"] = Value::Null;
            let reply = show(state);
            if found.notes.is_empty() { reply } else { shared::with_toast(reply, &found.notes.join(". "), true) }
        }
        Err(reason) => {
            state["problem"] = json!(reason);
            show(state)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => {
            *state = json!({"query": ui::text(payload, "searchText"), "shown": shared::PAGE});
            let typed = ui::text(&payload["argumentValues"], "url").trim();
            if !typed.is_empty() {
                let site = shared::web_url(typed).ok_or("Type a website address, such as example.com")?;
                state["site"] = json!(site.as_str());
            }
            Ok(open(state, false).await)
        }
        shared::SEARCH => {
            state["query"] = json!(shared::cut(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(shared::PAGE);
            Ok(show(state))
        }
        shared::MORE => {
            shared::show_more(state);
            Ok(show(state))
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(state)) };
            let url = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, url).await,
                "copy" => ui::copy_text(ctx, url, "Copied the page address").await,
                _ => Ok(open(state, true).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn at() -> Url {
        Url::parse("https://example.com/sitemap.xml").unwrap()
    }

    #[test]
    fn pages_are_read_with_their_facts() {
        let text = "<?xml version=\"1.0\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:i=\"x\">\
            <url><loc> https://www.example.com/blog/%D0%BF%D1%80%D0%B8 </loc><lastmod>2026-01-02T03:04:05Z</lastmod>\
            <changefreq>daily</changefreq><priority>0.8</priority><i:image><i:loc>https://example.com/i.png</i:loc></i:image></url>\
            <url><loc>https://example.com/</loc></url><url><loc>https://evil.test/x</loc></url>\
            <url><loc></loc></url><url><loc>javascript:x</loc></url></urlset>";
        let file = read(text, &at(), "example.com").unwrap();
        assert_eq!(file.foreign, 1);
        assert_eq!(file.pages.len(), 2);
        let first = &file.pages[0];
        assert_eq!((first.title.as_str(), first.changed.as_str(), first.often.as_str(), first.priority.as_str()), ("при", "2026-01-02", "daily", "0.8"));
        assert_eq!(file.pages[1].title, "example.com");
    }

    #[test]
    fn indexes_and_plain_lists_are_read() {
        let index = "<sitemapindex><sitemap><loc>/a.xml</loc></sitemap></sitemapindex>";
        assert_eq!(read(index, &at(), "example.com").unwrap().files, [at().join("/a.xml").unwrap()]);
        assert_eq!(read("https://example.com/a\nhttps://example.com/b", &at(), "example.com").unwrap().pages.len(), 2);
        for bad in ["", "<html><body>404</body></html>", "Not found", "<urlset><url>", "<!DOCTYPE a [<!ENTITY b \"c\">]><urlset/>"] {
            assert!(read(bad, &at(), "example.com").is_err(), "{bad}");
        }
    }

    #[test]
    fn compressed_files_are_unpacked() {
        let mut packer = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        packer.write_all("<urlset/> й".as_bytes()).unwrap();
        let packed = packer.finish().unwrap();
        assert_eq!(unpack(packed.clone()).unwrap(), "<urlset/> й");
        assert!(unpack(packed[..12].to_vec()).is_err());
    }

    #[test]
    fn only_the_website_itself_belongs() {
        let test = |site: &str, url: &str| belongs(site, &Url::parse(url).unwrap());
        assert!(test("www.example.com", "https://example.com/a"));
        assert!(test("example.com", "https://docs.example.com/a"));
        assert!(!test("example.com", "https://notexample.com/a"));
    }

    #[test]
    fn robots_names_sitemaps() {
        let robots = "User-agent: *\nDisallow: /x\nSITEMAP: https://example.com/one.xml # main\nSitemap: /two.xml\nSitemap:";
        let named: Vec<String> = named_in(robots, &at()).into_iter().map(String::from).collect();
        assert_eq!(named, ["https://example.com/one.xml", "https://example.com/two.xml"]);
    }
}
