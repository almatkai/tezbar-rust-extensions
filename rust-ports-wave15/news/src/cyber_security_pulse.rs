//! Security news from several feeds, sorted into four levels by the words in title and summary.
use crate::{feed::{self, Entry}, markup, shared::{self, Row, ACTION, REFRESH, RUN}};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};
use tokio::task::JoinSet;

const DEFAULTS: &[(&str, &str)] = &[
    ("BleepingComputer", "https://www.bleepingcomputer.com/feed/"),
    ("The Hacker News", "https://feeds.feedburner.com/TheHackersNews"),
    ("Krebs on Security", "https://krebsonsecurity.com/feed/"),
    ("CISA Alerts", "https://www.cisa.gov/cybersecurity-advisories/all.xml"),
    ("Schneier on Security", "https://www.schneier.com/feed/atom/"),
    ("SANS ISC", "https://isc.sans.edu/rssfeed_full.xml"),
];
const MAX_FEEDS: usize = 40;
/// Items kept per feed. Some sites publish years of advisories in one file.
const PER_FEED: usize = 150;
const SUMMARY: usize = 400;
/// Rows of the most serious level on the first screen.
const TOP: usize = 5;
/// The key under which the sort order is remembered.
const SORT: &str = "pulse-sort";
const LEVELS: [(&str, &str); 4] = [("🔴", "Critical"), ("🟠", "High"), ("🟡", "Medium"), ("⚪", "Low")];

// Words that decide the level. A signal counts at the start of a word only, so `rce` is not found
// in `source`.
/// Attacks that are happening now. They count in the title only, because weekly reviews mention
/// them in the text.
const ATTACK: &[&str] = &[
    "actively exploited", "active exploitation", "exploited in the wild", "in the wild", "under active attack",
    "active attacks", "zero-day", "zero day", "0-day", "wormable", "exploitation observed", "being exploited",
    "cisa kev", "known exploited",
];
const REMOTE: &[&str] = &["remote code execution", "rce"];
const NO_LOGIN: &[&str] = &["unauthenticated", "pre-auth", "preauth", "without authentication", "no authentication"];
const HIGH: &[&str] = &[
    "ransomware", "backdoor", "supply chain", "cvss 9", "cvss 10", "rce", "privilege escalation", "data breach",
    "exploit", "exploited", "proof of concept", "poc",
];
const MEDIUM: &[&str] =
    &["vulnerability", "vulnerabilities", "flaw", "flaws", "patch", "security update", "advisory", "cve-"];
/// Advertising that borrows alarming words.
const PROMOTION: &[&str] = &[
    "webinar", "whitepaper", "white paper", "e-book", "ebook", "register now", "register today", "sign up",
    "sponsored", "on-demand", "on demand", "livestream", "live stream",
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"sort": shared::recall(ctx, SORT).await}),
        REFRESH => {}
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(state)) };
            match verb.as_str() {
                "refresh" => {}
                "copy-list" => {
                    let text = as_markdown(state, data.as_u64());
                    return ui::copy_text(ctx, &text, "Copied the list").await;
                }
                "sort" => {
                    let sort = shared::chosen(payload);
                    state["sort"] = json!(sort);
                    shared::remember(ctx, SORT, sort).await;
                    return Ok(draw(state));
                }
                "level" | "item" => {
                    state[verb.as_str()] = data;
                    state["shown"] = Value::Null;
                    return Ok(draw(state));
                }
                "back" => {
                    let screen = if state["item"].is_null() { "level" } else { "item" };
                    state[screen] = Value::Null;
                    return Ok(draw(state));
                }
                _ => return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged())),
            }
        }
        _ if shared::browse(op, payload, state) => return Ok(draw(state)),
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = load(&Rules::new(payload)).await;
    shared::keep(state, loaded)?;
    Ok(draw(state))
}

/// What the user set up for the command.
struct Rules {
    feeds: Vec<(String, String)>,
    /// None of the addresses in the settings could be used.
    fallback: bool,
    watch: Vec<Watch>,
    /// Extra signals for the first three levels.
    extra: [Vec<String>; 3],
    hidden: Vec<String>,
}

impl Rules {
    fn new(payload: &Value) -> Self {
        let raw = shared::pref(payload, "feeds");
        let feeds = feeds(&raw);
        Self {
            fallback: feeds.is_empty() && !raw.is_empty(),
            feeds: if feeds.is_empty() { defaults() } else { feeds },
            watch: watchlist(&shared::pref(payload, "watchlist")),
            extra: ["extraCritical", "extraHigh", "extraMedium"].map(|name| words(&shared::pref(payload, name))),
            hidden: words(&shared::pref(payload, "denylist")),
        }
    }
}

fn defaults() -> Vec<(String, String)> {
    DEFAULTS.iter().map(|(name, url)| ((*name).to_owned(), (*url).to_owned())).collect()
}

/// `Name|address` or only an address, separated by commas.
fn feeds(raw: &str) -> Vec<(String, String)> {
    let mut feeds: Vec<(String, String)> = vec![];
    for entry in raw.split(',') {
        let (name, address) = entry.split_once('|').unwrap_or(("", entry));
        let address = address.split('|').next().unwrap_or_default();
        let Some(url) = web::safe_link(address) else { continue };
        if feeds.len() >= MAX_FEEDS || feeds.iter().any(|(_, known)| *known == url) {
            continue;
        }
        let host = url::Url::parse(&url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
        let name = match ui::clean_line(name, 80) {
            name if name.is_empty() => host.strip_prefix("www.").unwrap_or(&host).to_owned(),
            name => name,
        };
        feeds.push((name, url));
    }
    feeds
}

fn words(raw: &str) -> Vec<String> {
    raw.split(',').map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).collect()
}

struct Watch {
    name: String,
    /// Lower case.
    aliases: Vec<String>,
}

/// `Linux|kernel, pkg:npm/express`: a name, other names for it, or a package address.
fn watchlist(raw: &str) -> Vec<Watch> {
    let entry = |entry: &str| {
        let mut name = String::new();
        let mut aliases: Vec<String> = vec![];
        for part in entry.split('|').map(str::trim).filter(|part| !part.is_empty()) {
            let names = package(part).unwrap_or_else(|| vec![part.to_owned()]);
            if name.is_empty() {
                name = names.first().cloned().unwrap_or_default();
            }
            aliases.extend(names.iter().map(|name| name.to_lowercase()).filter(|name| !name.is_empty()));
        }
        aliases.sort();
        aliases.dedup();
        (!aliases.is_empty()).then_some(Watch { name, aliases })
    };
    raw.split(',').filter_map(entry).collect()
}

/// `pkg:npm/@types/node@20.1?x#y` names the package `node` and its owner `types`.
fn package(token: &str) -> Option<Vec<String>> {
    let rest = token.get(4..).filter(|_| token[..4].eq_ignore_ascii_case("pkg:"))?;
    let path = rest.split(['#', '?']).next()?;
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    let (last, owners) = parts.split_last().filter(|(_, owners)| !owners.is_empty())?;
    let name = match last.rfind('@') {
        Some(at) if at > 0 => &last[..at],
        _ => last,
    };
    let mut names = vec![unescape(name)];
    if owners.len() > 1 {
        names.push(unescape(owners[owners.len() - 1]).trim_start_matches('@').to_owned());
    }
    Some(names)
}

/// Percent-encoding is allowed in package addresses.
fn unescape(part: &str) -> String {
    let encoded = part.replace('+', "%2B").replace('&', "%26");
    url::form_urlencoded::parse(format!("v={encoded}").as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// `text` and `word` are lower case.
fn has(text: &str, word: &str) -> bool {
    let bounded = word.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    text.match_indices(word).any(|(at, _)| {
        !bounded || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
    })
}

fn any<T: AsRef<str>>(text: &str, words: &[T]) -> bool {
    words.iter().any(|word| has(text, word.as_ref()))
}

/// The level (0 is critical) and a score for sorting inside the level.
fn rate(title: &str, body: &str, extra: &[Vec<String>; 3]) -> (usize, u64) {
    let (title, body) = (title.to_lowercase(), body.to_lowercase());
    let whole = format!("{title} {body}");
    let [critical, high, medium] = extra;
    let level = if (any(&title, ATTACK) && !any(&title, PROMOTION))
        || any(&whole, critical)
        || (any(&whole, REMOTE) && any(&whole, NO_LOGIN))
    {
        0
    } else if any(&whole, HIGH) || any(&whole, high) {
        1
    } else if any(&whole, MEDIUM) || any(&whole, medium) {
        2
    } else {
        3
    };
    let signals = [ATTACK, REMOTE, NO_LOGIN, HIGH, MEDIUM].into_iter().flatten().copied();
    let bonus: u64 = signals
        .chain(extra.iter().flatten().map(String::as_str))
        .map(|word| if has(&title, word) { 2 } else { u64::from(has(&body, word)) })
        .sum();
    (level, (3 - level as u64) * 100 + bonus)
}

/// CISA announces new entries of its list of exploited flaws under one general title. The names of
/// the affected products are in the text.
fn name_products(title: &str, body: &str) -> Option<String> {
    if !title.to_lowercase().contains("known exploited vulnerab") {
        return None;
    }
    let body = shared::shorten(body, 5000);
    let marks: Vec<_> = body.match_indices("CVE-").filter_map(|(at, _)| Some((at, cve(&body[at..])?))).collect();
    let mut found: Vec<String> = vec![];
    for (index, (at, id)) in marks.iter().enumerate() {
        let end = marks.get(index + 1).map_or(body.len(), |(next, _)| *next);
        let mut text = body.get(at + id.len()..end)?;
        for stop in [" These types", " This type", " Binding Operational"] {
            text = text.split(stop).next().unwrap_or(text);
        }
        let text = text.trim().trim_end_matches('.');
        let text = text.strip_suffix("Vulnerability").or_else(|| text.strip_suffix("Vulnerabilities")).unwrap_or(text).trim();
        found.push(if text.is_empty() { (*id).to_owned() } else { format!("{} ({id})", shared::shorten(text, 100)) });
    }
    let more = found.len().saturating_sub(3);
    found.truncate(3);
    let list = found.join("; ");
    (!list.is_empty()).then(|| if more > 0 { format!("CISA KEV: {list} +{more} more") } else { format!("CISA KEV: {list}") })
}

/// The number at the start of the text, such as `CVE-2026-12345`.
fn cve(text: &str) -> Option<&str> {
    let (year, rest) = (text.get(4..8)?, text.get(8..)?.strip_prefix('-')?);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (year.bytes().all(|byte| byte.is_ascii_digit()) && (3..=7).contains(&digits)).then(|| &text[..9 + digits])
}

async fn load(rules: &Rules) -> Result<Value, String> {
    let mut tasks = JoinSet::new();
    for (index, (name, url)) in rules.feeds.iter().cloned().enumerate() {
        tasks.spawn(async move { (index, name, feed::load(&url, 12 * 1024 * 1024).await) });
    }
    let mut answers = vec![];
    while let Some(answer) = tasks.join_next().await {
        answers.push(answer.map_err(|_| "Loading the feeds was interrupted")?);
    }
    answers.sort_by_key(|(index, ..)| *index);
    let mut notes = vec![];
    if rules.fallback {
        notes.push("Feed Sources in the settings has no usable address, so the default feeds are shown".to_owned());
    }
    let (mut items, mut failures, mut last) = (vec![], 0, String::new());
    for (_, name, answer) in answers {
        match answer {
            Ok(entries) => items.extend(entries.iter().take(PER_FEED).filter_map(|entry| item(entry, &name, rules))),
            Err(reason) => {
                failures += 1;
                notes.push(format!("{name}: {reason}"));
                last = reason;
            }
        }
    }
    if failures == rules.feeds.len() {
        return Err(format!("None of the feeds could be loaded. {last}"));
    }
    let mut seen = std::collections::HashSet::new();
    items.retain(|item: &Value| seen.insert(ui::text(item, "key").to_owned()));
    Ok(json!({"items": items, "notes": notes, "at": shared::now()}))
}

fn item(entry: &Entry, source: &str, rules: &Rules) -> Option<Value> {
    let body = markup::plain(entry.html());
    let title = name_products(&entry.title, &body).unwrap_or_else(|| entry.title.clone());
    let summary = shared::shorten(&body, SUMMARY);
    let text = format!("{title} {summary}").to_lowercase();
    if any(&text, &rules.hidden) {
        return None;
    }
    let (level, score) = rate(&title, &summary, &rules.extra);
    let watched = rules.watch.iter().find(|watch| any(&text, &watch.aliases)).map(|watch| watch.name.as_str());
    Some(json!({
        "key": if entry.link.is_empty() { &title } else { &entry.link },
        "title": title,
        "link": entry.link,
        "source": source,
        "published": entry.published,
        "summary": summary,
        "level": level,
        "score": score,
        "watched": watched,
    }))
}

fn level(item: &Value) -> usize {
    item["level"].as_u64().map_or(3, |level| level as usize).min(3)
}

/// The items of one level, or all, in the chosen order.
fn sorted<'a>(state: &Value, items: &'a [Value], only: Option<usize>) -> Vec<&'a Value> {
    let number = |item: &Value, key: &str| item[key].as_i64().unwrap_or_default();
    let by_score = ui::text(state, "sort") == "criticality";
    let mut items: Vec<_> = items.iter().filter(|item| only.is_none_or(|only| level(item) == only)).collect();
    items.sort_by_key(|item| {
        let score = if by_score { -number(item, "score") } else { 0 };
        (score, -number(item, "published"))
    });
    items
}

fn as_markdown(state: &Value, only: Option<u64>) -> String {
    let items = shared::list(&state["data"]["items"]);
    let mut out = format!("# Security News, {}\n", Local::now().format("%Y-%m-%d %H:%M"));
    for (index, (icon, name)) in LEVELS.iter().enumerate().filter(|(index, _)| only.is_none_or(|only| only == *index as u64)) {
        let items = sorted(state, items, Some(index));
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {icon} {name}\n"));
        for item in items {
            let source = ui::escape_markdown(ui::text(item, "source"));
            out.push_str(&format!("- {} ({source})\n", markup::link(ui::text(item, "title"), ui::text(item, "link"))));
        }
    }
    out
}

fn draw(state: &mut Value) -> Value {
    let data = state["data"].take();
    let items = shared::list(&data["items"]);
    let opened = items.iter().find(|item| item["key"] == state["item"]);
    let reply = match opened {
        Some(item) => draw_item(state, item),
        None => {
            state["item"] = Value::Null;
            draw_list(state, &data, items)
        }
    };
    state["data"] = data;
    reply
}

fn draw_list(state: &mut Value, data: &Value, items: &[Value]) -> Value {
    let mut view = View::default();
    let opened = state["level"].as_u64().map(|level| level as usize).filter(|level| *level < LEVELS.len());
    let query = shared::query(state);
    let limit = shared::shown(state);
    let sort = if ui::text(state, "sort") == "criticality" { "criticality" } else { "date" };
    let options = [("date", "Newest First"), ("criticality", "Highest Score First")].into_iter();
    let menu = view.dropdown("Order inside a level", sort, "sort", options);
    let copy = view.action("Copy List as Markdown", "copy-list", json!(opened));
    shared::key(&mut view, &copy, "c", &["cmd", "shift"]);
    let every = [copy, shared::refresh(&mut view)];
    let mut count = 0;
    let mut children = vec![];
    if let Some(reason) = state["error"].as_str() {
        children.push(shared::failed(&mut view, "Could not load the security news", reason));
    } else if opened.is_some() || !query.is_empty() {
        // One level, or search results from all levels.
        for (index, (icon, name)) in LEVELS.iter().enumerate().filter(|(index, _)| opened.is_none_or(|only| only == *index)) {
            let found: Vec<_> = sorted(state, items, Some(index)).into_iter().filter(|item| finds(&query, item)).collect();
            let room = limit.saturating_sub(count);
            let rows: Vec<_> = found.iter().take(room).map(|item| row(&mut view, "n", item, None, &every)).collect();
            count += found.len();
            if !rows.is_empty() {
                children.push(ui::section(&format!("{icon} {name} ({})", found.len()), rows));
            }
        }
    } else {
        overview(state, &mut view, items, &every, &mut children);
    }
    if children.is_empty() {
        let text = if query.is_empty() { "The feeds have no items that pass your settings." } else { "Try other words." };
        children.push(ui::empty("List.EmptyView", "No security news", text, &every));
    } else if opened.is_none() && query.is_empty() {
        let note = |(index, note): (usize, &Value)| {
            Row::new(format!("note-{index}"), "⚠️", note.as_str().unwrap_or_default()).actions(every[1..].to_vec())
        };
        let notes: Vec<_> = shared::list(&data["notes"]).iter().enumerate().map(note).collect();
        if !notes.is_empty() {
            children.push(ui::section("Feeds with a problem", notes));
        }
    }
    let mut props = json!({
        "searchBarPlaceholder": "Search the security news",
        "searchBarAccessory": menu,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": count > limit,
    });
    let mut title = "Cyber Security Pulse".to_owned();
    if let Some(level) = opened {
        props["backActionId"] = json!(shared::back(&mut view));
        title = format!("{} {}", LEVELS[level].0, LEVELS[level].1);
    } else if let Some(at) = data["at"].as_i64().and_then(shared::local) {
        title = format!("{title}, updated {}", at.format("%H:%M"));
    }
    view.finish(state, &title, ui::node("List", props, children))
}

/// The first screen: watched topics, the most serious news, and one row for each other level.
fn overview(state: &Value, view: &mut View, items: &[Value], every: &[String], children: &mut Vec<Value>) {
    let watched: Vec<_> = sorted(state, items, None).into_iter().filter(|item| item["watched"].is_string()).collect();
    if !watched.is_empty() {
        let rows = watched.iter().take(shared::PAGE).map(|item| row(view, "w", item, None, every)).collect();
        children.push(ui::section(&format!("⭐ Watched ({})", watched.len()), rows));
    }
    let mut levels = (0..LEVELS.len()).map(|level| (level, sorted(state, items, Some(level)))).filter(|(_, items)| !items.is_empty());
    let Some((top, news)) = levels.next() else { return };
    let (icon, name) = LEVELS[top];
    let mut rows: Vec<_> = news.iter().take(TOP).map(|item| row(view, "n", item, Some(top), every)).collect();
    if news.len() > TOP {
        rows.push(level_row(view, top, "…", &format!("Show all {} in {name}", news.len()), "", every));
    }
    children.push(ui::section(&format!("{icon} {name} ({})", news.len()), rows));
    let rest: Vec<_> = levels.map(|(level, news)| {
        let (icon, name) = LEVELS[level];
        level_row(view, level, icon, name, &news.len().to_string(), every)
    }).collect();
    if !rest.is_empty() {
        children.push(ui::section("More", rest));
    }
}

fn level_row(view: &mut View, level: usize, icon: &str, title: &str, note: &str, every: &[String]) -> Value {
    let mut ids = vec![view.action("Show All", "level", json!(level))];
    ids.extend_from_slice(every);
    Row::new(format!("level-{level}"), icon, title).note(note).actions(ids)
}

fn row(view: &mut View, prefix: &str, item: &Value, all: Option<usize>, every: &[String]) -> Value {
    let field = |key| ui::text(item, key);
    let mut ids = vec![view.action("Read Preview", "item", field("key"))];
    if !field("link").is_empty() {
        ids.push(view.action("Open in Browser", "open", field("link")));
        ids.push(view.action("Copy Link", "copy", field("link")));
    }
    if let Some(level) = all {
        let id = view.action(&format!("Show All {}", LEVELS[level].1), "level", json!(level));
        shared::key(view, &id, "a", &["cmd", "shift"]);
        ids.push(id);
    }
    ids.extend_from_slice(every);
    Row::new(format!("{prefix}-{}", field("key")), LEVELS[level(item)].0, field("title"))
        .tag(field("source"))
        .note(&shared::ago(item["published"].as_i64().unwrap_or_default()))
        .actions(ids)
}

fn finds(query: &str, item: &Value) -> bool {
    shared::matches(query, &["title", "summary", "source", "watched"].map(|key| ui::text(item, key)))
}

fn draw_item(state: &mut Value, item: &Value) -> Value {
    let mut view = View::default();
    let field = |key| ui::text(item, key);
    let (icon, name) = LEVELS[level(item)];
    let back = shared::back(&mut view);
    let mut ids = shared::link_ids(&mut view, field("link"));
    ids.push(shared::refresh(&mut view));
    let summary = match field("summary") {
        "" => "*The feed has no summary for this item.*".to_owned(),
        text => ui::escape_markdown(text),
    };
    let markdown = format!("# {}\n\n{summary}", ui::escape_markdown(field("title")));
    let published = match shared::stamp(item["published"].as_i64().unwrap_or_default()) {
        text if text.is_empty() => "Unknown".into(),
        text => text,
    };
    let mut facts = vec![
        shared::label("Source", field("source")),
        shared::label("Severity", &format!("{icon} {name}")),
        shared::label("Score", &item["score"].to_string()),
        shared::label("Published", &published),
    ];
    if !field("watched").is_empty() {
        facts.push(shared::label("Watched as", field("watched")));
    }
    facts.extend(shared::web_link("Article", "Open", field("link")));
    view.finish(state, "Preview", shared::detail(&markdown, facts, Some(back), ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [Vec<String>; 3] = [vec![], vec![], vec![]];

    #[test]
    fn levels_follow_the_words() {
        for (title, body, level) in [
            ("Zero-day in X", "", 0),
            ("Webinar: the zero-day problem", "", 3),
            ("Weekly review", "a zero-day was patched", 2),
            ("Flaw in X", "Unauthenticated remote code execution", 0),
            ("New RCE", "", 1),
            ("Open source tools", "sources", 3),
            ("Security Update for X", "", 2),
            ("", "", 3),
        ] {
            assert_eq!(rate(title, body, &NONE).0, level, "{title}");
        }
        // Title words count twice: "exploited", "exploit" and "in the wild" plus its longer form.
        assert_eq!(rate("Exploited in the wild", "patch", &NONE), (0, 300 + 8 + 1));
        let extra = [vec!["мой банк".into()], vec![".net".into()], vec![]];
        assert_eq!(rate("Взломан Мой Банк", "", &extra).0, 0);
        assert_eq!(rate("Bug in ASP.NET", "", &extra).0, 1);
    }

    #[test]
    fn words_start_at_a_boundary() {
        assert!(has("a poc here", "poc") && has("poc", "poc") && has("pocs", "poc"));
        assert!(!has("epoch", "poc") && !has("я_poc", "poc") && !has("", "poc"));
        assert!(has("epoch poc", "poc"));
    }

    #[test]
    fn feed_setting() {
        let parsed = feeds("A|https://a.org/f, https://www.b.org/x ,bad, C|ftp://c.org, D|https://a.org/f, |http://e.org");
        let expected = [("A", "https://a.org/f"), ("b.org", "https://www.b.org/x"), ("e.org", "http://e.org/")];
        assert_eq!(parsed, expected.map(|(name, url)| (name.to_owned(), url.to_owned())));
        let rules = Rules::new(&json!({"preferences": {"feeds": "nothing useful"}}));
        assert!(rules.fallback && rules.feeds.len() == DEFAULTS.len());
        assert!(!Rules::new(&json!({})).fallback);
    }

    #[test]
    fn watchlist_setting() {
        let list = watchlist("Linux|kernel, pkg:npm/%40types/node@20?x#y, OpenSSL ,|,, pkg:, пакет");
        let names: Vec<_> = list.iter().map(|watch| (watch.name.as_str(), watch.aliases.join("+"))).collect();
        assert_eq!(names, [
            ("Linux", "kernel+linux".into()), ("node", "node+types".into()), ("OpenSSL", "openssl".into()),
            ("pkg:", "pkg:".into()), ("пакет", "пакет".to_owned()),
        ]);
    }

    #[test]
    fn cisa_titles_name_the_products() {
        let body = "CISA has added two: CVE-2026-1234 Acme Router Buffer Overflow Vulnerability CVE-2026-99999 Ü 🎉 Thing \
            Vulnerability These types of flaws are common CVE-20x";
        assert_eq!(
            name_products("CISA Adds Two Known Exploited Vulnerabilities to Catalog", body).unwrap(),
            "CISA KEV: Acme Router Buffer Overflow (CVE-2026-1234); Ü 🎉 Thing (CVE-2026-99999)"
        );
        assert_eq!(name_products("Known Exploited Vulnerability", "nothing"), None);
        assert_eq!(name_products("Other", body), None);
        assert_eq!(cve("CVE-2026-12"), None);
        assert_eq!(cve("CVE-é026-1234"), None);
    }

    #[test]
    fn items_are_filtered_and_marked() {
        let mut rules = Rules::new(&json!({"preferences": {"watchlist": "Linux|kernel", "denylist": "crypto"}}));
        rules.extra = NONE;
        let entry = |title: &str, body: &str| Entry { title: title.into(), summary: body.into(), ..Entry::default() };
        let news = item(&entry("Bug", &format!("<p>In the <b>Kernel</b> &amp; {}</p>", "я".repeat(500))), "S", &rules).unwrap();
        assert_eq!((&news["watched"], &news["key"]), (&json!("Linux"), &json!("Bug")));
        assert_eq!(ui::text(&news, "summary").chars().count(), SUMMARY + 1);
        assert!(item(&entry("Crypto theft", ""), "S", &rules).is_none());
    }
}
