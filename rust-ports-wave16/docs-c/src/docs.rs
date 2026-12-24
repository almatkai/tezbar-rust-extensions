//! What the ports share: a daily copy of each public index, recent pages, search, paging and screens.
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    time::{Duration, Instant},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Rows added per page. The app asks for more when the selection nears the end.
pub const PAGE: u64 = 100;
const DAY: i64 = 86_400;
/// After a failed update, wait this long before asking the server again.
const RETRY: i64 = 60;

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub async fn get(url: &str, limit: usize) -> Result<String, String> {
    // A larger file may take longer.
    let seconds = 15 + (limit / (1024 * 1024)) as u64;
    let reply = web::Request::get(url).limit(limit).timeout(seconds).follow().send().await?;
    match reply.status {
        // These are public pages without an account, so a refusal means a limit, not a bad key.
        401 | 403 | 429 => Err(format!(
            "The server refused the request (HTTP {}). It may be limiting requests from your network; try again later.",
            reply.status
        )),
        _ => Ok(reply.success()?.text()),
    }
}

pub async fn get_json(url: &str, limit: usize) -> CoreResult {
    serde_json::from_str(&get(url, limit).await?).map_err(|_| "The server returned invalid JSON".into())
}

/// A page read a moment ago is shown again without asking the server, for example after Back.
pub async fn page(url: &str, limit: usize, force: bool) -> Result<Arc<String>, String> {
    type Pages = Vec<(String, Instant, Arc<String>)>;
    static PAGES: Mutex<Pages> = Mutex::new(vec![]);
    let lock = || PAGES.lock().unwrap_or_else(PoisonError::into_inner);
    let key = url.split('#').next().unwrap_or(url);
    if !force {
        let known = lock().iter().find(|(known, at, _)| known == key && at.elapsed() < Duration::from_secs(900)).cloned();
        if let Some((.., text)) = known {
            return Ok(text);
        }
    }
    let text = Arc::new(get(key, limit).await?);
    let mut pages = lock();
    pages.retain(|(known, ..)| known != key);
    if pages.len() >= 12 {
        pages.remove(0);
    }
    pages.push((key.to_owned(), Instant::now(), text.clone()));
    Ok(text)
}

pub struct Loaded {
    pub data: Arc<Value>,
    /// Set when the update failed and `data` is an older copy.
    pub warning: Option<String>,
}

type Saved = (i64, Arc<Value>);

fn memory() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Saved>> {
    static MEMORY: OnceLock<Mutex<HashMap<PathBuf, Saved>>> = OnceLock::new();
    MEMORY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn is_fresh(saved_at: i64, now: i64) -> bool {
    (0..DAY).contains(&(now - saved_at))
}

/// An array fetched at most once a day. An older copy stands in when the update fails.
pub async fn cached(
    ctx: &ExtensionContext,
    name: &str,
    force: bool,
    fetch: impl Future<Output = Result<Vec<Value>, String>>,
) -> Result<Loaded, String> {
    let key = ctx.paths.data_dir.join(name);
    let now = Utc::now().timestamp();
    let mut saved = memory().get(&key).cloned();
    if saved.is_none() {
        match sdk::read_store(ctx, name).await {
            Ok(mut store) if !list(&store["data"]).is_empty() => {
                let copy = (store["fetchedAt"].as_i64().unwrap_or(0), Arc::new(store["data"].take()));
                memory().insert(key.clone(), copy.clone());
                saved = Some(copy);
            }
            Ok(_) => {}
            // A damaged copy would also block the next save.
            Err(_) => drop(tokio::fs::remove_file(key.join("storage.json")).await),
        }
    }
    if let Some((at, data)) = &saved {
        if !force && is_fresh(*at, now) {
            return Ok(Loaded { data: data.clone(), warning: None });
        }
    }
    match fetch.await {
        Ok(rows) => {
            let data = Arc::new(Value::Array(rows));
            memory().insert(key, (now, data.clone()));
            let copy = data.clone();
            // The list still works from memory when the disk is full or read-only.
            let _ = sdk::update_store(ctx, name, move |store| {
                *store = json!({"fetchedAt": now, "data": *copy});
                Ok(())
            })
            .await;
            Ok(Loaded { data, warning: None })
        }
        Err(reason) => {
            let (_, data) = saved.ok_or_else(|| reason.clone())?;
            memory().insert(key, (now - DAY + RETRY, data.clone()));
            Ok(Loaded { data, warning: Some(reason) })
        }
    }
}

// --- Session state ---------------------------------------------------------------------------

pub enum Step {
    Done(Value),
    /// Show the current screen; `true` asks for fresh data.
    Show(bool),
    /// An action or dropdown the port handles itself.
    Verb(String, Value),
}

/// Handles what is the same in every port. State: `query`, `shown`, `failed`, `screen`, `parent`.
/// A screen with `"page": true` is a document, which only changes on an explicit action.
pub async fn step(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> Result<Step, String> {
    let page = state["screen"]["page"] == true;
    let query = || ui::clean_line(ui::text(payload, "searchText"), 200);
    Ok(match op {
        "extension:run-command" => {
            *state = json!({"query": query(), "shown": PAGE});
            Step::Show(false)
        }
        "extension:search-text-changed" if !page => {
            state["query"] = query().into();
            state["shown"] = PAGE.into();
            // Typing must not hammer a server that just failed. Refresh tries again.
            if state["failed"] == true { Step::Done(sdk::unchanged()) } else { Step::Show(false) }
        }
        "extension:load-more" if !page => {
            state["shown"] = state["shown"].as_u64().unwrap_or(PAGE).saturating_add(PAGE).into();
            Step::Show(false)
        }
        "extension:refresh-session" if !page && state["failed"] != true => Step::Show(false),
        "extension:invoke-action" => match ui::route(state, payload) {
            None => Step::Show(false),
            Some((verb, data)) => match verb.as_str() {
                "open" => Step::Done(ui::open_url(ctx, data.as_str().unwrap_or_default()).await?),
                "copy" => Step::Done(ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await?),
                "refresh" => Step::Show(true),
                "back" => {
                    pop(state);
                    Step::Show(false)
                }
                _ => Step::Verb(verb, data),
            },
        },
        _ => Step::Done(sdk::unchanged()),
    })
}

pub fn push(state: &mut Value, screen: Value) {
    let mut parent = state.take();
    parent["actions"] = Value::Null;
    *state = json!({"query": "", "shown": PAGE, "screen": screen, "parent": parent});
}

fn pop(state: &mut Value) {
    if state["parent"].is_object() {
        *state = state["parent"].take();
    }
}

/// The value a dropdown was changed to.
pub fn chosen(payload: &Value) -> &str {
    ui::text(&payload["formValues"], "value")
}

pub async fn remember(ctx: &ExtensionContext, key: &'static str, value: &str) -> Result<(), String> {
    let value = value.to_owned();
    sdk::update_store(ctx, "settings", move |store| {
        store[key] = value.into();
        Ok(())
    })
    .await
    .map(drop)
    .map_err(|_| "The choice could not be saved".into())
}

pub async fn remembered(ctx: &ExtensionContext, key: &str) -> String {
    let store = sdk::read_store(ctx, "settings").await.unwrap_or_default();
    ui::text(&store, key).to_owned()
}

// --- Screens ---------------------------------------------------------------------------------

#[derive(Default)]
pub struct Listing<'a> {
    pub title: &'a str,
    pub placeholder: &'a str,
    pub dropdown: Option<Value>,
    pub detail: bool,
    pub back: bool,
    /// The rows come from this computer, so there is nothing to refresh.
    pub offline: bool,
    pub warning: Option<String>,
    /// Shown when the source itself has no rows.
    pub nothing: &'a str,
    /// Rank by this instead of the search text. Empty for rows that are in order already.
    pub query: Option<String>,
    /// Actions of every row, also offered when nothing was found.
    pub shared: Vec<String>,
}

fn root(view: &mut ui::View, state: &Value, listing: &Listing, children: Vec<Value>, more: bool) -> Value {
    let mut root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": listing.placeholder,
            "searchText": ui::text(state, "query"),
            "filtering": false,
            "__hasServerSearch": true,
            "__hasMore": more,
            "pagination": {"hasMore": more},
            "isShowingDetail": listing.detail,
        }),
        children,
    );
    if let Some(dropdown) = &listing.dropdown {
        root["props"]["searchBarAccessory"] = dropdown.clone();
    }
    if listing.back {
        root["props"]["backActionId"] = view.callback("back", Value::Null).into();
    }
    root
}

fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A searchable list. `row` builds one row; every row also gets Refresh.
/// Rows are grouped by `section` unless they are ranked by what the user typed.
pub fn show_list(
    mut view: ui::View,
    state: &mut Value,
    listing: Listing,
    entries: &[Value],
    mut row: impl FnMut(&mut ui::View, &Value) -> Value,
) -> Value {
    state["failed"] = false.into();
    let query = ui::text(state, "query").to_owned();
    let shown = state["shown"].as_u64().unwrap_or(PAGE) as usize;
    let found = rank(entries, listing.query.as_deref().unwrap_or(&query));
    let refresh = (!listing.offline).then(|| view.callback("refresh", Value::Null));
    let extra: Vec<String> = listing.shared.iter().chain(&refresh).cloned().collect();
    let (mut children, mut group, mut heading) = (vec![], vec![], "");
    for entry in found.iter().take(shown) {
        let mut node = row(&mut view, entry);
        if let Some(ids) = node["props"]["actionIds"].as_array_mut() {
            ids.extend(extra.iter().cloned().map(Value::from));
        }
        let section = if query.is_empty() || listing.query.is_some() { ui::text(entry, "section") } else { "" };
        if section != heading {
            close_group(&mut children, &mut group, heading);
            heading = section;
        }
        group.push(node);
    }
    close_group(&mut children, &mut group, heading);
    if children.is_empty() {
        let (title, description) = match (query.is_empty(), listing.offline) {
            (true, true) => (listing.nothing, ""),
            (true, false) => (listing.nothing, "Refresh to check again."),
            _ => ("No matches", "Try a shorter or different word."),
        };
        children.push(ui::empty("List.EmptyView", title, description, &extra));
    }
    if let Some(id) = refresh {
        view.actions.push(json!({"kind": "action", "id": id, "title": "Refresh"}));
    }
    let more = found.len() > shown;
    let root = root(&mut view, state, &listing, children, more);
    let mut reply = finish(view, state, listing.title, root);
    if let Some(reason) = &listing.warning {
        reply["effects"] = json!([{
            "kind": "toast", "style": "failure", "title": "Showing an older copy", "message": reason,
        }]);
    }
    reply
}

fn close_group(children: &mut Vec<Value>, group: &mut Vec<Value>, heading: &str) {
    if heading.is_empty() {
        children.append(group);
    } else if !group.is_empty() {
        children.push(ui::section(heading, std::mem::take(group)));
    }
}

/// The list could not be loaded. `link` is an extra "Open Website" action.
pub fn show_failure(mut view: ui::View, state: &mut Value, listing: Listing, reason: &str, link: &str) -> Value {
    state["failed"] = true.into();
    let actions = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Website", "open", link),
    ];
    let empty = ui::empty("List.EmptyView", "Could not load the list", reason, &actions);
    let listing = Listing { detail: false, warning: None, ..listing };
    let root = root(&mut view, state, &listing, vec![empty], false);
    finish(view, state, listing.title, root)
}

/// A document screen with the given actions and a way back.
pub fn show_page(
    mut view: ui::View,
    state: &mut Value,
    title: &str,
    markdown: &str,
    actions: Vec<String>,
    metadata: Vec<Value>,
) -> Value {
    let back = view.callback("back", Value::Null);
    let mut root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": actions, "backActionId": back}),
        vec![],
    );
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    finish(view, state, title, root)
}

/// One line beside a document.
pub fn fact(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

pub fn failure_text(title: &str, reason: &str) -> String {
    format!(
        "# {}\n\n{}\n\nPress Refresh to try again.",
        ui::escape_markdown(title),
        ui::escape_markdown(reason)
    )
}

// --- Search ----------------------------------------------------------------------------------

fn squash(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Whether `a` turns into `b` with a small number of typing mistakes for its length.
fn is_typo(a: &str, b: &str) -> bool {
    let (long, other) = (a.chars().count(), b.chars().count());
    let allowed = match long {
        0..=3 => return false,
        4..=7 => 1,
        _ => 2,
    };
    if long.abs_diff(other) > allowed || long > 40 {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // Edit distance where swapping two neighbours counts once.
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    rows[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + change);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()] <= allowed
}

struct Fields {
    title: String,
    squashed: String,
    strong: String,
    weak: String,
}

fn score(term: &str, fields: &Fields, typos: bool) -> Option<u32> {
    let short = squash(term);
    let title = &fields.title;
    Some(if title == term {
        100
    } else if title.starts_with(term) {
        80
    } else if words(title).any(|w| w.starts_with(term)) {
        70
    } else if title.contains(term) {
        60
    } else if short.chars().count() > 2 && fields.squashed.contains(&short) {
        55
    } else if words(&fields.strong).any(|w| w.starts_with(term)) {
        40
    } else if fields.strong.contains(term) {
        30
    } else if typos && words(title).any(|w| is_typo(term, w)) {
        25
    } else if fields.weak.contains(term) {
        15
    } else if typos && words(&fields.strong).any(|w| is_typo(term, w)) {
        10
    } else {
        return None;
    })
}

/// Entries that match every word of `query`, best first. The title counts most, then
/// `section`, `subtitle` and `keywords`, then `text`. Typing mistakes are only considered when
/// nothing matches as written.
pub fn rank<'a>(entries: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return entries.iter().collect();
    }
    let found = matching(entries, &query, false);
    // Comparing spellings is too slow for the largest lists.
    if found.is_empty() && entries.len() < 6000 { matching(entries, &query, true) } else { found }
}

fn matching<'a>(entries: &'a [Value], query: &str, typos: bool) -> Vec<&'a Value> {
    let mut found: Vec<(u32, &Value)> = entries
        .iter()
        .filter_map(|entry| {
            let title = ui::text(entry, "title").to_lowercase();
            let fields = Fields {
                squashed: squash(&title),
                strong: ["section", "subtitle", "keywords"].map(|k| ui::text(entry, k)).join(" ").to_lowercase(),
                weak: ui::text(entry, "text").to_lowercase(),
                title,
            };
            let mut total = match () {
                _ if fields.title == query => 300,
                _ if fields.title.starts_with(query) => 100,
                _ if fields.title.contains(query) => 50,
                _ => 0,
            };
            for term in query.split_whitespace() {
                total += score(term, &fields, typos)?;
            }
            Some((total, entry))
        })
        .collect();
    found.sort_by_key(|(total, _)| std::cmp::Reverse(*total));
    found.into_iter().map(|(_, entry)| entry).collect()
}

/// Entries of one section stay together, in the order in which the sections first appear.
pub fn group(entries: &mut [Value]) {
    let mut order: Vec<String> = vec![];
    for entry in entries.iter() {
        let section = ui::text(entry, "section");
        if !order.iter().any(|known| known == section) {
            order.push(section.to_owned());
        }
    }
    entries.sort_by_key(|entry| order.iter().position(|known| known == ui::text(entry, "section")));
}

/// Results of a search that a website does itself. They are in order already.
pub fn show_hits(
    view: ui::View,
    state: &mut Value,
    listing: Listing,
    found: Result<Vec<Value>, String>,
    website: &str,
    row: impl FnMut(&mut ui::View, &Value) -> Value,
) -> Value {
    let listing = Listing { query: Some(String::new()), ..listing };
    match found {
        Ok(rows) => show_list(view, state, listing, &rows, row),
        Err(reason) => {
            let reply = show_failure(view, state, listing, &reason, website);
            // Each search is a new request, so typing may try again.
            state["failed"] = false.into();
            reply
        }
    }
}

/// Lets fast typing pass. A newer key press cancels this call, so only the last one goes on.
pub async fn pause(op: &str) {
    if op == "extension:search-text-changed" {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// A row for a page of a website: title, subtitle and url.
pub fn link_row(view: &mut ui::View, entry: &Value, accessory: Option<&str>) -> Value {
    let url = ui::text(entry, "url");
    let actions = view.link_actions("Open in Browser", "Copy URL", url);
    ui::list_item(url, ui::text(entry, "title"), ui::text(entry, "subtitle"), accessory, actions)
}

/// The saved choice of a dropdown, read once per session.
pub async fn choice(ctx: &ExtensionContext, state: &mut Value, key: &str, default: &str) -> String {
    if !state[key].is_string() {
        state[key] = remembered(ctx, key).await.into();
    }
    let value = ui::text(state, key);
    if value.is_empty() { default.into() } else { value.into() }
}

/// Takes over what was picked in a dropdown.
pub async fn choose(ctx: &ExtensionContext, state: &mut Value, key: &'static str, payload: &Value) -> Result<(), String> {
    let value = chosen(payload).to_owned();
    remember(ctx, key, &value).await?;
    state[key] = value.into();
    state["shown"] = PAGE.into();
    Ok(())
}

/// The text with everything but letters, digits and `-._~` written as `%XX`.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// --- Recently opened pages -------------------------------------------------------------------

const RECENT: usize = 20;

pub async fn recent(ctx: &ExtensionContext) -> Vec<Value> {
    let store = sdk::read_store(ctx, "recent").await.unwrap_or_default();
    list(&store["items"]).iter().take(RECENT).cloned().collect()
}

/// Puts an opened page first, or takes it out. A full disk must not keep the page from opening.
pub async fn save_recent(ctx: &ExtensionContext, entry: Value, keep: bool) {
    let _ = sdk::update_store(ctx, "recent", move |store| {
        let mut items: Vec<Value> = list(&store["items"]).iter().filter(|e| e["url"] != entry["url"]).cloned().collect();
        if keep {
            items.insert(0, entry);
        }
        items.truncate(RECENT);
        *store = json!({"items": items});
        Ok(())
    })
    .await;
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "settings-extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(entries: &[Value], query: &str) -> Vec<String> {
        rank(entries, query).iter().map(|e| ui::text(e, "title").to_owned()).collect()
    }

    #[test]
    fn best_titles_come_first_and_every_word_must_match() {
        let entries = [
            json!({"title": "Cache Handler", "keywords": "middleware"}),
            json!({"title": "Middleware Upgrade"}),
            json!({"title": "Middleware"}),
            json!({"title": "Images", "text": "uses middleware"}),
        ];
        assert_eq!(titles(&entries, "middleware"), ["Middleware", "Middleware Upgrade", "Cache Handler", "Images"]);
        assert_eq!(titles(&entries, "MIDDLEWARE up"), ["Middleware Upgrade"]);
        assert_eq!(titles(&entries, "middlewrae")[..2], ["Middleware Upgrade", "Middleware"]);
        // Close spellings only stand in when nothing is spelled as typed.
        let close = [json!({"title": "queue"}), json!({"title": "queues"}), json!({"title": "quque"})];
        assert_eq!(titles(&close, "queue"), ["queue", "queues"]);
        assert!(titles(&entries, "zebra").is_empty());
        assert_eq!(rank(&entries, "  ").len(), 4);
    }

    #[test]
    fn joined_words_match_separate_ones() {
        let entries = [json!({"title": "Use Router"}), json!({"title": "make:model"})];
        assert_eq!(titles(&entries, "useRouter"), ["Use Router"]);
        assert_eq!(titles(&entries, "make model"), ["make:model"]);
    }

    #[test]
    fn unusual_queries_do_not_panic() {
        let entries = [json!({"title": "Привет мир 🚀"}), json!({"title": ""}), json!(null)];
        assert_eq!(titles(&entries, "ПРИВЕТ")[0], "Привет мир 🚀");
        assert_eq!(titles(&entries, "🚀").len(), 1);
        rank(&entries, &"я".repeat(50_000));
    }

    #[test]
    fn typing_mistakes_are_limited() {
        assert!(is_typo("migrte", "migrate"));
        assert!(is_typo("quuee", "queue"));
        assert!(!is_typo("make", "mono"));
        assert!(!is_typo("key", "kez"));
    }

    #[test]
    fn sections_are_gathered_in_order() {
        let mut entries = ["b", "a", "b", ""].map(|s| json!({"section": s})).to_vec();
        group(&mut entries);
        assert_eq!(entries.iter().map(|e| ui::text(e, "section")).collect::<Vec<_>>(), ["b", "b", "a", ""]);
    }

    #[test]
    fn copies_expire_after_a_day_and_when_the_clock_goes_back() {
        assert!(is_fresh(100, 100) && is_fresh(100, 99 + DAY));
        assert!(!is_fresh(100, 100 + DAY) && !is_fresh(100, 50));
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(encode("a b/\u{44f}&?#.."), "a%20b%2F%D1%8F%26%3F%23..");
    }
}
