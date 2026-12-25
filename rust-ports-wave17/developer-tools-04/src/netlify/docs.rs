//! The public documentation: a list of its pages, their text for searching, and bookmarks.
//!
//! The site has no search a program can use. It does offer every page as Markdown, so the text of
//! all pages is read once in the background and kept; after a day only changed pages are read again.
use super::api::STORE;
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://docs.netlify.com";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const AT_ONCE: usize = 8;
const STEP: usize = 100;
/// How long the list of pages stays good, and how long to wait before trying to read the text again.
const PAUSE: Duration = Duration::from_secs(600);
const GROUPS: [(&str, &str); 7] = [("start", "Start"), ("build", "Build"), ("deploy", "Deploy"), ("manage", "Manage"), ("extend", "Extend"), ("api-and-cli-guides", "API and CLI"), ("resources", "Resources")];
const FILLER: [&str; 26] = ["a", "an", "and", "are", "can", "do", "does", "docs", "for", "from", "how", "i", "in", "is", "it", "my", "netlify", "of", "on", "or", "the", "to", "what", "when", "with", "you"];
const SAME: [(&str, &str); 8] = [("env", "environment"), ("var", "variable"), ("ssl", "certificate"), ("lambda", "function"), ("fn", "function"), ("db", "database"), ("repo", "repositor"), ("rollback", "roll back")];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Doc {
    url: String,
    title: String,
    about: String,
}

/// The text of a page: heading, anchor and body of each part.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Body {
    etag: String,
    title: String,
    about: String,
    parts: Vec<(String, String, String)>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Library {
    /// When every page was last read, in milliseconds.
    at: i64,
    pages: BTreeMap<String, Body>,
}

/// A library with lower-case copies for searching. ASCII only, so that positions stay the same.
struct Shelf {
    library: Library,
    low: HashMap<String, Vec<(String, String)>>,
}

impl Shelf {
    fn new(library: Library) -> Self {
        let low = library.pages.iter().map(|(url, body)| (url.clone(), body.parts.iter().map(|(heading, _, text)| (heading.to_ascii_lowercase(), text.to_ascii_lowercase())).collect())).collect();
        Self { library, low }
    }
}

#[derive(Default)]
struct Shared {
    docs: Option<(Instant, Arc<Vec<Doc>>)>,
    shelf: Option<Arc<Shelf>>,
    looked: bool,
    tried: Option<Instant>,
    /// Pages read so far and pages to read, while that goes on.
    progress: Option<(usize, usize)>,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn shared<T>(work: impl FnOnce(&mut Shared) -> T) -> T {
    work(SHARED.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(Shared::default))
}

// --- the list of pages ----------------------------------------------------------------------------

/// The one form of an address that is used as its key.
fn canonical(raw: &str) -> Option<String> {
    let rest = raw.trim().strip_prefix(SITE)?;
    let rest = rest.split(['?', '#']).next()?.trim_end_matches('/');
    let rest = rest.strip_suffix(".md").unwrap_or(rest);
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{SITE}{rest}/"))
}

fn parts(url: &str) -> Vec<&str> {
    url.trim_start_matches(SITE).split('/').filter(|part| !part.is_empty()).collect()
}

fn words_of(slug: &str) -> String {
    let words: Vec<String> = slug
        .split('-')
        .enumerate()
        .map(|(index, word)| match word {
            "ai" | "api" | "cdn" | "cli" | "dns" | "faq" | "mcp" | "saml" | "sdk" | "ssl" | "sso" | "url" => word.to_uppercase(),
            "and" | "for" | "of" | "the" | "to" | "with" if index > 0 => word.into(),
            _ => kit::title_case(word),
        })
        .collect();
    words.join(" ")
}

/// The part of the docs a page belongs to: its first folder, and the second when there is one.
fn area(url: &str) -> (usize, String) {
    let parts = parts(url);
    let first = parts.first().copied().unwrap_or("start");
    let (index, title) = GROUPS.iter().enumerate().find(|(_, (id, _))| *id == first).map_or((GROUPS.len(), "Other"), |(index, (_, title))| (index, *title));
    let title = match parts.get(1).filter(|_| parts.len() > 2 && index < GROUPS.len()) {
        Some(second) => format!("{title}: {}", words_of(second)),
        None => title.to_owned(),
    };
    (index, title)
}

fn title_of(url: &str) -> String {
    match parts(url).as_slice() {
        [] => "Netlify Docs".into(),
        [.., folder, "overview"] => format!("{} Overview", words_of(folder)),
        [.., last] => words_of(last),
    }
}

/// Every address of the sitemap, with the titles of `llms.txt` where it has them.
fn index(list: &str, sitemap: &str) -> Vec<Doc> {
    let mut known: HashMap<String, (String, String)> = HashMap::new();
    for line in list.lines() {
        let entry = line.trim().strip_prefix("- [").and_then(|rest| rest.split_once("](")).and_then(|(title, rest)| {
            let (url, rest) = rest.split_once(')')?;
            Some((canonical(url)?, (ui::clean_line(title, 200), ui::clean_line(rest.trim_start_matches(':'), 400))))
        });
        known.extend(entry);
    }
    let mut all: BTreeMap<String, Doc> = BTreeMap::new();
    for raw in sitemap.split("<loc>").skip(1).filter_map(|rest| rest.split_once("</loc>")) {
        let Some(url) = canonical(&raw.0.replace("&amp;", "&")) else { continue };
        let (title, about) = known.get(&url).cloned().unwrap_or_else(|| (title_of(&url), String::new()));
        all.insert(url.clone(), Doc { url, title, about });
    }
    all.into_values().collect()
}

async fn fetch_text(url: &str) -> Result<String, Fault> {
    let reply = kit::read(|| Request::get(url).limit(4 * 1024 * 1024).timeout(20)).await?;
    if reply.ok() { Ok(reply.text()) } else { Err(kit::judge(reply, "The Netlify documentation").err().unwrap_or_else(|| "No answer".into())) }
}

async fn docs() -> Result<Arc<Vec<Doc>>, Fault> {
    if let Some(docs) = shared(|s| s.docs.as_ref().filter(|(at, _)| at.elapsed() < PAUSE).map(|(_, docs)| docs.clone())) {
        return Ok(docs);
    }
    let (list, map) = (format!("{SITE}/llms.txt"), format!("{SITE}/sitemap-0.xml"));
    let (list, map) = tokio::join!(fetch_text(&list), fetch_text(&map));
    // Titles can be made from the addresses, but without the addresses there is nothing.
    let docs = Arc::new(index(&list.unwrap_or_default(), &map?));
    if docs.is_empty() {
        return Err(Fault::titled("Unreadable Answer", "The Netlify documentation did not send a list of its pages. Try again later."));
    }
    shared(|s| s.docs = Some((Instant::now(), docs.clone())));
    Ok(docs)
}

// --- the text of the pages --------------------------------------------------------------------------

fn markdown_url(url: &str) -> Option<String> {
    let path = url.strip_suffix('/')?;
    (path != SITE).then(|| format!("{path}.md"))
}

/// The front matter's title and description, and the text behind it.
fn front(markdown: &str) -> (String, String, &str) {
    let Some((head, body)) = markdown.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")) else {
        return (String::new(), String::new(), markdown);
    };
    let field = |name: &str| head.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':')).map(|value| ui::clean_line(value.trim().trim_matches(['"', '\'']), 400)).unwrap_or_default();
    (field("title"), field("description"), body)
}

/// Each line, and whether it is in a code block.
fn lines(markdown: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut code = false;
    markdown.lines().map(move |line| {
        let fence = line.trim_start().starts_with("```");
        let inside = code || fence;
        code ^= fence;
        (line, inside)
    })
}

fn heading(line: &str) -> Option<String> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let title = line.get(level..)?.strip_prefix(' ').filter(|_| (1..=6).contains(&level))?.trim();
    // These are boxes on the site and have no anchor.
    let first = title.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().to_lowercase();
    (!matches!(first.as_str(), "tip" | "note" | "important" | "caution" | "warning")).then(|| plain(title))
}

/// Text without the signs of Markdown and without link targets.
fn plain(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once("](") {
        out.push_str(before);
        out.push(' ');
        rest = after.split_once(')').map_or("", |(_, rest)| rest);
    }
    out.push_str(rest);
    let mut tag = false;
    let kept: String = out
        .chars()
        .map(|c| {
            tag = (tag || c == '<') && c != '>';
            if tag || matches!(c, '>' | '`' | '*' | '#' | '[' | ']' | '|') { ' ' } else { c }
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn body(markdown: &str, etag: &str) -> Body {
    let (title, about, rest) = front(markdown);
    let mut parts: Vec<(String, String, String)> = vec![Default::default()];
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (line, code) in lines(rest) {
        if let Some(title) = (!code).then_some(line).and_then(heading) {
            let slug: String = title.to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).map(|c| if c == ' ' { '-' } else { c }).collect();
            let count = seen.entry(slug.clone()).or_default();
            let anchor = if *count == 0 { slug } else { format!("{slug}-{count}") };
            *count += 1;
            parts.push((title, anchor, String::new()));
        } else if let Some((_, _, body)) = parts.last_mut().filter(|_| !line.contains("complete documentation index")) {
            let line = plain(line);
            if !line.is_empty() {
                body.push_str(&line);
                body.push(' ');
            }
        }
    }
    parts.retain(|(heading, _, body)| !heading.is_empty() || !body.is_empty());
    Body { etag: etag.into(), title, about, parts }
}

fn file(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("docs.json")
}

fn save(path: &Path, library: &Library) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let part = path.with_extension("part");
    std::fs::write(&part, serde_json::to_vec(library)?)?;
    std::fs::rename(part, path)
}

/// The kept text, from memory or from disk.
async fn shelf(ctx: &ExtensionContext) -> Option<Arc<Shelf>> {
    if let Some(shelf) = shared(|s| if s.looked { Some(s.shelf.clone()) } else { None }) {
        return shelf;
    }
    let path = file(ctx);
    let found = tokio::task::spawn_blocking(move || {
        // A damaged file is as good as none: the text is read again.
        let library: Library = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        Some(Arc::new(Shelf::new(library)))
    })
    .await
    .ok()
    .flatten();
    shared(|s| {
        s.looked = true;
        s.shelf = s.shelf.take().or(found);
        s.shelf.clone()
    })
}

/// Asks for one page. `None` means that it has not changed.
async fn read_page(url: String, etag: String) -> Result<Option<(String, Body)>, String> {
    let address = markdown_url(&url).ok_or("This page has no text")?;
    let reply = kit::read(|| {
        let request = Request::get(address.as_str()).limit(2 * 1024 * 1024).timeout(20);
        if etag.is_empty() { request } else { request.header("If-None-Match", etag.as_str()) }
    })
    .await?;
    match reply.status {
        304 => Ok(None),
        200 => Ok(Some((url, body(&reply.text(), reply.header("etag").unwrap_or_default())))),
        status => Err(format!("HTTP {status}")),
    }
}

/// Clears the progress even when the work is dropped halfway.
struct Working;

impl Drop for Working {
    fn drop(&mut self) {
        shared(|s| s.progress = None);
    }
}

async fn keep(path: PathBuf, library: Library) {
    let shelf = tokio::task::spawn_blocking(move || {
        // Without a file the text is only read again next time.
        let _ = save(&path, &library);
        Arc::new(Shelf::new(library))
    })
    .await;
    if let Ok(shelf) = shelf {
        shared(|s| (s.shelf, s.looked) = (Some(shelf), true));
    }
}

async fn crawl(ctx: ExtensionContext, docs: Arc<Vec<Doc>>, old: Option<Arc<Shelf>>) {
    let working = Working;
    let urls: Vec<String> = docs.iter().map(|doc| doc.url.clone()).filter(|url| markdown_url(url).is_some()).collect();
    let mut library = old.map(|shelf| shelf.library.clone()).unwrap_or_default();
    // Pages that are not in the docs any more go.
    library.pages.retain(|url, _| urls.contains(url));
    let first = library.at == 0;
    let (total, mut failed, mut done) = (urls.len(), 0, 0);
    for step in urls.chunks(STEP) {
        let jobs: Vec<(String, String)> = step.iter().map(|url| (url.clone(), library.pages.get(url).map(|body| body.etag.clone()).unwrap_or_default())).collect();
        let results = kit::fan_out(jobs, AT_ONCE, |(url, etag)| read_page(url, etag)).await;
        let wrong = results.iter().filter(|result| result.is_err()).count();
        library.pages.extend(results.into_iter().filter_map(Result::ok).flatten());
        failed += wrong;
        done += step.len();
        shared(|s| s.progress = Some((done, total)));
        if wrong == step.len() {
            // The site or the connection is down: do not go on asking.
            failed += total - done;
            break;
        }
        if first && done < total {
            keep(file(&ctx), library.clone()).await;
            let _ = ctx.invalidate();
        }
    }
    if failed == 0 {
        library.at = chrono::Utc::now().timestamp_millis();
    }
    keep(file(&ctx), library).await;
    drop(working);
    let _ = ctx.invalidate();
    // The first call is lost when it meets a running action.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = ctx.invalidate();
}

/// Starts reading the text when there is none or when it is a day old.
fn keep_fresh(ctx: &ExtensionContext, docs: &Arc<Vec<Doc>>, shelf: &Option<Arc<Shelf>>) {
    let fresh = shelf.as_ref().is_some_and(|shelf| (0..DAY_MS).contains(&(chrono::Utc::now().timestamp_millis() - shelf.library.at)));
    let start = !fresh
        && shared(|s| {
            let go = s.progress.is_none() && s.tried.is_none_or(|at| at.elapsed() > PAUSE);
            if go {
                (s.tried, s.progress) = (Some(Instant::now()), Some((0, docs.len())));
            }
            go
        });
    if start && ctx.spawn(crawl(ctx.clone(), docs.clone(), shelf.clone())).is_err() {
        // Titles can still be searched.
        shared(|s| s.progress = None);
    }
}

// --- searching ----------------------------------------------------------------------------------------

/// The beginnings of words to look for, one list per word of the query.
fn wanted(query: &str) -> Vec<Vec<String>> {
    let all: Vec<String> = query.to_ascii_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect();
    let mut words: Vec<&String> = all.iter().filter(|word| !FILLER.contains(&word.as_str())).collect();
    if words.is_empty() {
        words = all.iter().collect();
    }
    words
        .into_iter()
        .take(12)
        .map(|word| {
            // Endings are cut, so that "deploys" also finds "deploying".
            let stem = ["ing", "es", "ed", "s"].iter().find_map(|end| word.strip_suffix(end).filter(|stem| stem.chars().count() > 3)).unwrap_or(word);
            let mut forms = vec![stem.to_owned()];
            let single = word.strip_suffix('s').unwrap_or(word);
            forms.extend(SAME.iter().filter(|(short, _)| [stem, word, single].contains(short)).map(|(_, long)| (*long).to_owned()));
            forms
        })
        .collect()
}

/// Where a word that begins with `start` stands, and how often.
fn hits(low: &str, start: &str) -> (Option<usize>, usize) {
    let mut found = low.match_indices(start).map(|(at, _)| at).filter(|at| !low[..*at].ends_with(char::is_alphanumeric));
    let first = found.next();
    (first, usize::from(first.is_some()) + found.take(20).count())
}

fn weight(low: &str, forms: &[String], points: f64) -> f64 {
    let count: usize = forms.iter().map(|form| hits(low, form).1).sum();
    // Repeating a word says little more than saying it once.
    if count == 0 { 0.0 } else { points * (1.0 + (count.min(20) as f64).ln() / 3.0) }
}

/// Text around the first place where a word stands.
fn snippet(body: &str, low: &str, words: &[Vec<String>]) -> String {
    let at = words.iter().flatten().filter_map(|form| hits(low, form).0).min().unwrap_or(0);
    let mut from = at.saturating_sub(40);
    while !body.is_char_boundary(from) {
        from -= 1;
    }
    let cut = body.get(from..).unwrap_or_default();
    let cut = if from == 0 { cut } else { cut.split_once(' ').map_or(cut, |(_, rest)| rest) };
    let short: String = cut.chars().take(160).collect();
    format!("{}{}", if from == 0 { "" } else { "…" }, short.trim())
}

fn hit(doc: &Doc, heading: &str, anchor: &str, line: &str) -> Value {
    json!({"url": doc.url, "title": doc.title, "about": doc.about, "heading": heading, "anchor": anchor, "line": line})
}

fn search(docs: &[Doc], shelf: Option<&Shelf>, query: &str) -> Vec<Value> {
    let words = wanted(query);
    if words.is_empty() {
        return vec![];
    }
    let phrase = words.iter().filter_map(|forms| forms.first()).cloned().collect::<Vec<_>>().join(" ");
    let empty = vec![];
    let mut candidates: Vec<(Vec<f64>, f64, &Doc, Option<usize>)> = vec![];
    let mut spread = vec![0usize; words.len()];
    let mut records = 0usize;
    for doc in docs {
        let (title, about) = (doc.title.to_ascii_lowercase(), doc.about.to_ascii_lowercase());
        let path = doc.url.trim_start_matches(SITE).to_ascii_lowercase();
        let page: Vec<f64> = words.iter().map(|forms| weight(&title, forms, 6.0) + weight(&path, forms, 2.0) + weight(&about, forms, 1.5)).collect();
        let bonus = if title == query.trim().to_ascii_lowercase() { 20.0 } else if title.contains(&phrase) { 4.0 } else { 0.0 };
        candidates.push((page.clone(), bonus, doc, None));
        for (index, (heading, body)) in shelf.and_then(|shelf| shelf.low.get(&doc.url)).unwrap_or(&empty).iter().enumerate() {
            let own: Vec<f64> = words.iter().map(|forms| weight(heading, forms, 4.0) + weight(body, forms, 1.0)).collect();
            if own.iter().any(|points| *points > 0.0) {
                let close = if words.len() > 1 && (heading.contains(&phrase) || body.contains(&phrase)) { 3.0 } else { 0.0 };
                candidates.push((own.iter().zip(&page).map(|(own, page)| own + page).collect(), bonus + close, doc, Some(index)));
            }
        }
    }
    for (points, ..) in &candidates {
        records += 1;
        for (count, points) in spread.iter_mut().zip(points) {
            *count += usize::from(*points > 0.0);
        }
    }
    // A rare word says more than a common one.
    let rare: Vec<f64> = spread.iter().map(|count| (1.0 + records as f64 / (1.0 + *count as f64)).ln()).collect();
    let mut best: HashMap<&str, (f64, &Doc, Option<usize>)> = HashMap::new();
    for (points, bonus, doc, part) in candidates.into_iter().filter(|(points, ..)| points.iter().all(|points| *points > 0.0)) {
        let score = bonus + points.iter().zip(&rare).map(|(points, rare)| points * rare).sum::<f64>();
        let entry = best.entry(&doc.url).or_insert((score, doc, part));
        if score > entry.0 {
            *entry = (score, doc, part);
        }
    }
    let mut ranked: Vec<_> = best.into_values().collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.url.cmp(&b.1.url)));
    ranked
        .into_iter()
        .take(kit::ROWS)
        .map(|(_, doc, part)| {
            let part = part.and_then(|index| Some((shelf?.library.pages.get(&doc.url)?.parts.get(index)?, shelf?.low.get(&doc.url)?.get(index)?)));
            match part {
                Some(((heading, anchor, body), (_, low))) => hit(doc, heading, anchor, &snippet(body, low, &words)),
                None => hit(doc, "", "", ""),
            }
        })
        .collect()
}

// --- screens -------------------------------------------------------------------------------------------

/// The pages with the titles their own text gives.
fn titled(docs: &[Doc], shelf: Option<&Shelf>) -> Vec<Doc> {
    docs.iter()
        .map(|doc| {
            let mut doc = doc.clone();
            if let Some(body) = shelf.and_then(|shelf| shelf.library.pages.get(&doc.url)) {
                if !body.title.is_empty() {
                    doc.title.clone_from(&body.title);
                }
                if doc.about.is_empty() {
                    doc.about.clone_from(&body.about);
                }
            }
            doc
        })
        .collect()
}

pub async fn load(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let docs = docs().await?;
    let shelf = shelf(ctx).await;
    keep_fresh(ctx, &docs, &shelf);
    screen["bookmarks"] = kit::recall(ctx, STORE).await["bookmarks"].take();
    let progress = shared(|s| s.progress);
    screen["live"] = json!(progress.is_some());
    screen["progress"] = json!(progress.filter(|_| shelf.as_ref().is_none_or(|shelf| shelf.library.at == 0)));
    let query = text(screen, "query").to_owned();
    let (areas, found) = tokio::task::spawn_blocking(move || {
        let docs = titled(&docs, shelf.as_deref());
        if !query.is_empty() {
            return (vec![], search(&docs, shelf.as_deref(), &query));
        }
        let mut areas: BTreeMap<(usize, String), usize> = BTreeMap::new();
        for doc in &docs {
            *areas.entry(area(&doc.url)).or_default() += 1;
        }
        (areas.into_iter().map(|((_, title), count)| json!({"title": title, "count": count})).collect(), vec![])
    })
    .await
    .map_err(|error| error.to_string())?;
    (screen["areas"], screen["rows"]) = (json!(areas), json!(found));
    Ok(())
}

pub async fn load_area(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let docs = titled(&docs().await?, shelf(ctx).await.as_deref());
    screen["bookmarks"] = kit::recall(ctx, STORE).await["bookmarks"].take();
    let mut rows: Vec<&Doc> = docs.iter().filter(|doc| area(&doc.url).1 == text(screen, "area")).collect();
    // The overview of the area comes first.
    rows.sort_by_key(|doc| (!doc.url.ends_with("/overview/") || parts(&doc.url).len() > 3, doc.title.to_lowercase()));
    screen["rows"] = rows.into_iter().map(|doc| hit(doc, "", "", "")).collect();
    Ok(())
}

fn is_marked(screen: &Value, url: &str) -> bool {
    array(&screen["bookmarks"]).iter().any(|one| one["url"] == url)
}

fn page_actions(view: &mut View, screen: &Value, row: &Value, read: bool) -> Vec<String> {
    let url = match text(row, "anchor") { "" => text(row, "url").to_owned(), anchor => format!("{}#{anchor}", text(row, "url")) };
    let mut ids = vec![view.action("Open in Browser", "open", url.as_str())];
    if read && markdown_url(text(row, "url")).is_some() {
        ids.push(view.action("Read Here", "push", json!({"kind": "doc", "doc": row, "bookmarks": screen["bookmarks"]})));
    }
    let marked = is_marked(screen, text(row, "url"));
    ids.push(view.action(if marked { "Remove Bookmark" } else { "Add Bookmark" }, "bookmark", json!({"on": !marked, "url": row["url"], "title": row["title"], "about": row["about"]})));
    ids.push(kit::copy(view, "Copy Link", &url, "Copied the link"));
    ids
}

fn page_row(view: &mut View, screen: &Value, row: &Value, prefix: &str) -> Value {
    let url = text(row, "url");
    let mut ids = page_actions(view, screen, row, true);
    ids.push(kit::refresh(view));
    let subtitle = match (text(row, "heading"), text(row, "line")) {
        ("", "") => text(row, "about").to_owned(),
        ("", line) => line.to_owned(),
        (heading, line) => format!("{heading}: {line}"),
    };
    let icon = if is_marked(screen, url) { kit::icon("star", "yellow") } else { kit::icon("document", "blue") };
    Row { id: &format!("{prefix}{url}"), title: text(row, "title"), subtitle: &subtitle, icon, accessories: vec![kit::note(area(url).1)], actions: ids }.build()
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let searching = !text(screen, "query").is_empty();
    let mut children = vec![];
    if searching {
        let rows = array(&screen["rows"]);
        children.extend(rows.iter().map(|row| page_row(view, screen, row, "")));
        if rows.is_empty() {
            let ids = vec![kit::refresh(view), view.action("Open the Documentation", "open", SITE)];
            children.push(kit::nothing(screen, "No Results", "", &ids));
        }
    } else {
        let marked: Vec<Value> = array(&screen["bookmarks"]).iter().map(|row| page_row(view, screen, row, "marked-")).collect();
        if !marked.is_empty() {
            children.push(ui::section("Bookmarks", marked));
        }
        let areas = array(&screen["areas"])
            .iter()
            .map(|one| {
                let title = text(one, "title");
                let ids = vec![view.action("Show Pages", "push", kit::listing("docs-area", json!({"area": title}))), kit::refresh(view)];
                let count = one["count"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                Row { id: title, title, subtitle: "", icon: kit::icon("folder", "blue"), accessories: vec![kit::note(kit::plural(count, "page"))], actions: ids }.build()
            })
            .collect();
        children.push(ui::section("Browse", areas));
    }
    if let (true, Some(done), Some(total)) = (searching, screen["progress"][0].as_u64(), screen["progress"][1].as_u64()) {
        // Until everything is read, a page may be missing here because its text is not known yet.
        let line = format!("{done} of {total} pages are read. The others are found by their titles for now.");
        let row = Row { id: "progress", title: "Still Reading the Docs", subtitle: &line, icon: kit::icon("clock", "secondarytext"), actions: vec![kit::refresh(view)], ..Row::default() }.build();
        // An empty view shows only when it is alone.
        if !array(&screen["rows"]).is_empty() {
            children.push(row);
        }
    }
    Page::new("Netlify Docs", kit::searchable(screen, "Search the Netlify documentation", false, children))
}

pub fn draw_area(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{}\n{}", text(row, "title"), text(row, "about")));
    let mut children: Vec<Value> = rows.into_iter().map(|row| page_row(view, screen, row, "")).collect();
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Pages", "These pages are gone.", &[kit::refresh(view)]));
    }
    Page::new(text(screen, "area"), kit::searchable(screen, "Search these pages by title", hidden, children))
}

/// The page as it can be shown here: without front matter and layout tags, with full links.
fn readable(markdown: &str, url: &str) -> String {
    let (title, _, rest) = front(markdown);
    let mut out = String::new();
    let mut blank = false;
    for (line, code) in lines(rest) {
        let trimmed = line.trim();
        let layout = !code && (trimmed.contains("complete documentation index") || (trimmed.starts_with('<') && trimmed.ends_with('>')));
        if layout || (trimmed.is_empty() && blank && !code) {
            continue;
        }
        blank = trimmed.is_empty();
        if code {
            out.push_str(line);
        } else {
            out.push_str(&line.replace("](/", &format!("]({SITE}/")).replace("](#", &format!("]({url}#")));
        }
        out.push('\n');
    }
    let out = out.trim();
    if title.is_empty() || out.starts_with("# ") { out.to_owned() } else { format!("# {}\n\n{out}", ui::escape_markdown(&title)) }
}

pub async fn load_doc(screen: &mut Value) -> Result<(), Fault> {
    let url = text(&screen["doc"], "url").to_owned();
    let address = markdown_url(&url).ok_or("This page can only be opened in the browser")?;
    let markdown = fetch_text(&address).await.map_err(|fault| Fault { link: Some(("Open in Browser".into(), url.clone())), ..fault })?;
    screen["text"] = json!(readable(&ui::bounded(&markdown, 800_000), &url));
    Ok(())
}

pub fn draw_doc(screen: &Value, view: &mut View) -> Page {
    let doc = &screen["doc"];
    let mut ids = page_actions(view, screen, doc, false);
    ids.push(view.action("Copy as Markdown", "copy-page", Value::Null));
    ids.push(kit::refresh(view));
    Page::new(text(doc, "title"), kit::detail(text(screen, "text"), &[], ids))
}

pub async fn bookmark(ctx: &ExtensionContext, data: Value, screen: &mut Value) -> Result<After, Fault> {
    let on = data["on"] == true;
    let marks = kit::change(ctx, STORE, move |saved| {
        let mut marks = array(&saved["bookmarks"]).to_vec();
        marks.retain(|one| one["url"] != data["url"]);
        if on {
            marks.push(json!({"url": data["url"], "title": data["title"], "about": data["about"]}));
        }
        saved["bookmarks"] = json!(marks);
        Ok(saved["bookmarks"].clone())
    })
    .await?;
    screen["bookmarks"] = marks;
    Ok(After::Said(if on { "Added the Bookmark" } else { "Removed the Bookmark" }.into(), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "# Netlify\n- [Deploys overview](https://docs.netlify.com/deploy/overview.md): How deploys work\n- [Old](https://docs.netlify.com/gone/)\n- [Elsewhere](https://evil.example/x)\nnot a line";
    const MAP: &str = "<urlset><url><loc>https://docs.netlify.com/</loc></url><url><loc>https://docs.netlify.com/deploy/overview/</loc></url><url><loc>https://docs.netlify.com/build/functions/get-started/</loc></url><url><loc>https://docs.netlify.com.evil.example/x/</loc></url>";
    const PAGE: &str = "---\ntitle: \"Manage deploys\"\ndescription: Change what is live\n---\n> For the complete documentation index, see x\n\nIntro with [a link](/deploy/x) here.\n\n## Rollbacks\n\nReturn to an earlier deploy с помощью кнопки.\n\n```bash\n# not a heading\n```\n\n### Tip\n\nBox.\n\n## Rollbacks\n\n<Aside>\n\nAgain.";

    #[test]
    fn the_sitemap_decides_which_pages_exist() {
        let docs = index(LIST, MAP);
        assert_eq!(docs.iter().map(|doc| doc.title.as_str()).collect::<Vec<_>>(), ["Netlify Docs", "Get Started", "Deploys overview"]);
        assert_eq!((docs[2].about.as_str(), index("", "<html>").len()), ("How deploys work", 0));
        assert_eq!((area(&docs[0].url).1, area(&docs[1].url).1, area(&docs[2].url).1), ("Start".into(), "Build: Functions".into(), "Deploy".into()));
        assert_eq!((words_of("build-with-ai"), title_of("https://docs.netlify.com/build/caching/overview/")), ("Build with AI".into(), "Caching Overview".into()));
        assert_eq!((markdown_url("https://docs.netlify.com/a/b/"), markdown_url("https://docs.netlify.com/")), (Some("https://docs.netlify.com/a/b.md".into()), None));
    }

    #[test]
    fn pages_are_split_at_their_headings() {
        let body = body(PAGE, "\"1\"");
        assert_eq!((body.title.as_str(), body.about.as_str(), body.etag.as_str()), ("Manage deploys", "Change what is live", "\"1\""));
        assert_eq!(body.parts.iter().map(|(heading, anchor, _)| (heading.as_str(), anchor.as_str())).collect::<Vec<_>>(), [("", ""), ("Rollbacks", "rollbacks"), ("Rollbacks", "rollbacks-1")]);
        assert_eq!(body.parts[0].2.trim(), "Intro with a link here.");
        assert!(body.parts[1].2.contains("not a heading") && body.parts[1].2.contains("Box."));
        let shown = readable(PAGE, "https://docs.netlify.com/a/");
        assert!(shown.starts_with("# Manage deploys\n\nIntro with [a link](https://docs.netlify.com/deploy/x)"), "{shown}");
        assert!(!shown.contains("Aside") && !shown.contains("complete documentation") && shown.contains("# not a heading"));
    }

    fn shelf_of(pages: &[(&str, &str)]) -> (Vec<Doc>, Shelf) {
        let docs = pages.iter().map(|(url, _)| Doc { url: (*url).into(), title: title_of(url), about: String::new() }).collect();
        (docs, Shelf::new(Library { at: 1, pages: pages.iter().map(|(url, markdown)| ((*url).to_owned(), body(markdown, ""))).collect() }))
    }

    #[test]
    fn the_best_part_of_a_page_is_found() {
        let (docs, shelf) = shelf_of(&[("https://docs.netlify.com/deploy/manage/", PAGE), ("https://docs.netlify.com/build/caching/", "## Purge\n\nDeploying clears the cache."), ("https://docs.netlify.com/build/environment-variables/", "Text")]);
        let find = |query: &str| search(&titled(&docs, Some(&shelf)), Some(&shelf), query);
        let first = &find("rollback a deploy")[0];
        assert_eq!((&first["anchor"], &first["title"]), (&json!("rollbacks"), &json!("Manage deploys")));
        assert!(text(first, "line").contains("помощью"));
        assert_eq!(find("deploys cache")[0]["title"], "Caching");
        assert_eq!(find("env vars")[0]["title"], "Environment Variables");
        assert!(find("кнопки zzz").is_empty() && find("  ").is_empty() && find("the")[0]["url"].is_string());
        // Without the text the titles still work.
        assert_eq!(search(&docs, None, "Caching")[0]["anchor"], "");
    }

    #[test]
    fn long_pages_in_other_alphabets_are_cut_between_letters() {
        let body = format!("{} rollback {}", "ы".repeat(90), "🚀".repeat(300));
        let line = snippet(&body, &body.to_ascii_lowercase(), &wanted("rollback"));
        assert!(line.contains("rollback") && line.chars().count() <= 161, "{line}");
    }
}
