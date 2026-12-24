//! What the extensions of this lane share: list screens fed by a search service, sub-screens
//! with their own filter, cached catalogs, version order and small text tools.
use chrono::{DateTime, Local, NaiveDate, Utc};
use scraper::Html;
use serde_json::{json, Value};
use std::{
    cmp::Ordering,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// A search waits this long, so that typing a word sends one request instead of one per letter.
const TYPING_PAUSE: Duration = Duration::from_millis(250);
/// The most rows in one list. A view is limited in size.
pub const MOST_ROWS: usize = 300;
/// After a failed update the old copy is used this long before the next attempt.
const RETRY: i64 = 5 * 60;

// ---------------------------------------------------------------- Text and numbers

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the user typed, as one short line.
pub fn typed(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 200)
}

/// One field as a clean line; empty when it is missing.
pub fn line(value: &Value, key: &str, max_bytes: usize) -> String {
    ui::clean_line(ui::text(value, key), max_bytes)
}

/// At most `max` characters. The app gives a subtitle all the room it asks for.
pub fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}\u{2026}", cut.trim_end())
}

pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// 950, 12.3k, 4.0m, 1.2b.
pub fn compact(number: u64) -> String {
    match number {
        0..=999 => number.to_string(),
        1_000..=999_949 => format!("{:.1}k", number as f64 / 1e3),
        999_950..=999_949_999 => format!("{:.1}m", number as f64 / 1e6),
        _ => format!("{:.1}b", number as f64 / 1e9),
    }
}

/// "3 days ago", "5 months ago", "today".
pub fn ago(day: NaiveDate, today: NaiveDate) -> String {
    let days = (today - day).num_days().max(0);
    let (amount, unit) = match days {
        0 => return "today".into(),
        1..=30 => (days, "day"),
        31..=364 => (((days as f64) / 30.44).round().clamp(1.0, 11.0) as i64, "month"),
        _ => (((days as f64) / 365.25).round().max(1.0) as i64, "year"),
    };
    format!("{amount} {unit}{} ago", if amount == 1 { "" } else { "s" })
}

pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// The day at the start of `2026-12-14T...` or `2026-12-14 3:29pm GMT`.
pub fn day(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

pub fn local_date(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%b %-d, %Y").to_string()
}

/// Every word of `query` has to appear in one of `texts`.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

/// `https://host/path` with an encoded query.
pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    let mut out = base.to_owned();
    for (index, (key, value)) in query.iter().enumerate() {
        out.push(if index == 0 { '?' } else { '&' });
        out.push_str(&format!("{key}={}", sdk::encode_form_query(value)));
    }
    out
}

/// Path parts joined with `/`, each one encoded, so that `@scope/name` stays readable.
pub fn path(raw: &str) -> String {
    raw.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/").replace("%40", "@")
}

/// The text of a piece of HTML, with character references resolved.
pub fn plain(html: &str, max_bytes: usize) -> String {
    let html = ui::bounded(html, 200_000);
    if !html.contains(['<', '&']) {
        return ui::clean_line(&html, max_bytes);
    }
    let fragment = Html::parse_fragment(&html);
    let parts: Vec<&str> = fragment.root_element().text().collect();
    ui::clean_line(&parts.concat(), max_bytes)
}

/// Versions by their numbers; a pre-release comes before its release.
pub fn version_order(a: &str, b: &str) -> Ordering {
    fn parts(raw: &str) -> (Vec<u64>, Option<String>) {
        let raw = raw.trim().trim_start_matches(['v', 'V']);
        let raw = raw.split('+').next().unwrap_or_default();
        let end = raw.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(raw.len());
        let mut numbers: Vec<u64> = raw[..end].split('.').map(|n| n.parse().unwrap_or(0)).collect();
        while numbers.last() == Some(&0) {
            numbers.pop();
        }
        let rest = raw[end..].trim_start_matches(['-', '.', '_']);
        (numbers, (!rest.is_empty()).then(|| rest.to_lowercase()))
    }
    /// `beta.2` before `beta.10`.
    fn chunks(text: &str) -> Vec<(u64, String)> {
        text.split(['.', '-'])
            .map(|part| {
                let start = part.find(|c: char| c.is_ascii_digit()).unwrap_or(part.len());
                let word = part[..start].to_owned();
                (part[start..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0), word)
            })
            .collect()
    }
    let ((a, a_pre), (b, b_pre)) = (parts(a), parts(b));
    a.cmp(&b).then_with(|| match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let (x, y) = (chunks(&x), chunks(&y));
            let order = x.iter().zip(&y).map(|(a, b)| a.1.cmp(&b.1).then(a.0.cmp(&b.0))).find(|o| o.is_ne());
            order.unwrap_or_else(|| x.len().cmp(&y.len()))
        }
    })
}

// ---------------------------------------------------------------- Searching

/// One page of results.
pub struct Found {
    pub rows: Vec<Value>,
    pub more: bool,
}

/// Notes what to search for and returns true when this call is a search.
pub async fn typing(op: &str, payload: &Value, state: &mut Value) -> bool {
    match op {
        RUN => {}
        SEARCH => tokio::time::sleep(TYPING_PAUSE).await,
        _ => return false,
    }
    state["query"] = json!(typed(payload));
    true
}

/// Keeps the first page of a search, or why there is none.
pub fn keep(state: &mut Value, found: Result<Found, String>) {
    state["page"] = json!(1);
    state["screen"] = json!("list");
    match found {
        Ok(found) => {
            state["more"] = json!(found.more && found.rows.len() < MOST_ROWS);
            state["rows"] = Value::Array(found.rows);
            state["error"] = Value::Null;
        }
        Err(reason) => {
            state["more"] = json!(false);
            state["rows"] = json!([]);
            state["error"] = json!(reason);
        }
    }
}

pub fn next_page(state: &Value) -> u64 {
    state["page"].as_u64().unwrap_or(1) + 1
}

/// Adds the next page. A row that moved between the pages is not shown twice.
pub fn append(state: &mut Value, found: Found, key: &str) {
    state["page"] = json!(next_page(state));
    let Some(rows) = state["rows"].as_array_mut() else { return };
    for row in found.rows {
        if !rows.iter().any(|known| known[key] == row[key]) {
            rows.push(row);
        }
    }
    let full = rows.len() >= MOST_ROWS;
    rows.truncate(MOST_ROWS);
    state["more"] = json!(found.more && !full);
}

/// The fixed texts of a search list.
pub struct Spec {
    pub title: &'static str,
    pub placeholder: &'static str,
    /// Shown before anything is typed.
    pub hint: &'static str,
}

/// The rows under a heading that names the search, since the search field can show another
/// text after a sub-screen was filtered.
pub fn rows_for(state: &Value, rows: Vec<Value>) -> Vec<Value> {
    if rows.is_empty() {
        return vec![];
    }
    let noun = if rows.len() == 1 { "result" } else { "results" };
    let mut heading = format!("{} {noun}", rows.len());
    let query = ui::text(state, "query");
    if !query.is_empty() {
        heading = format!("{heading} for \u{201c}{}\u{201d}", short(query, 60));
    }
    vec![ui::section(&heading, rows)]
}

/// The search screen: sections, or why there are none. `props` are added to the list's own.
pub fn results(mut view: ui::View, state: &mut Value, spec: &Spec, sections: Vec<Value>, props: Value) -> Value {
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let query = ui::text(state, "query").to_owned();
    let children = if !sections.is_empty() {
        sections
    } else if let Some(reason) = state["error"].as_str() {
        vec![ui::empty("List.EmptyView", "Could not load the results", reason, &[])]
    } else if query.is_empty() {
        vec![ui::empty("List.EmptyView", spec.title, spec.hint, &[])]
    } else {
        vec![ui::empty("List.EmptyView", "Nothing found", "Try another word", &[])]
    };
    let mut root = json!({
        "searchBarPlaceholder": spec.placeholder,
        "searchText": query,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": state["more"] == true,
        "actionIds": [refresh],
    });
    for (key, value) in props.as_object().into_iter().flatten() {
        root[key] = value.clone();
    }
    finish(view, state, spec.title, ui::node("List", root, children))
}

/// Opens a screen above the search. The app leaves the text in its search field, so a list
/// there starts unfiltered and filters only by what is typed from now on.
pub fn enter(state: &mut Value, screen: &str) {
    state["screen"] = json!(screen);
    state["filter"] = json!("");
    state["shown"] = json!(PAGE);
}

/// Rows per page of a list that is already loaded.
pub const PAGE: usize = 100;

pub fn shown(state: &Value) -> usize {
    state["shown"].as_u64().map_or(PAGE, |n| n as usize).clamp(PAGE, MOST_ROWS)
}

/// Filters or grows the open sub-screen; true when it has to be drawn again.
pub fn narrow(op: &str, payload: &Value, state: &mut Value) -> bool {
    match op {
        SEARCH => {
            state["filter"] = json!(typed(payload));
            state["shown"] = json!(PAGE);
        }
        MORE => state["shown"] = json!((shown(state) + PAGE).min(MOST_ROWS)),
        _ => return false,
    }
    true
}

/// True while a screen above the search is open.
pub fn above(op: &str, state: &Value) -> bool {
    op != RUN && !matches!(ui::text(state, "screen"), "" | "list")
}

/// The sub-screen itself, with a way back. `more` says that the list goes on.
pub fn sublist(mut view: ui::View, state: &mut Value, title: &str, more: bool, children: Vec<Value>, extra: Value) -> Value {
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let back = view.callback("back", Value::Null);
    let children = if children.is_empty() {
        vec![ui::empty("List.EmptyView", "Nothing found", "Try another word", &[])]
    } else {
        children
    };
    let mut root = json!({
        "searchBarPlaceholder": "Filter this list",
        "searchText": state["filter"].as_str().unwrap_or_default(),
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": more && shown(state) < MOST_ROWS,
        "backActionId": back,
        "actionIds": [refresh],
    });
    for (key, value) in extra.as_object().into_iter().flatten() {
        root[key] = value.clone();
    }
    finish(view, state, title, ui::node("List", root, children))
}

// ---------------------------------------------------------------- Screens

/// Finishes a view that only changes when the user does something.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A Detail above the list. `metadata` rows appear beside the text.
pub fn detail(mut view: ui::View, state: &mut Value, title: &str, markdown: &str, metadata: Vec<Value>, mut actions: Vec<String>) -> Value {
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let back = view.callback("back", Value::Null);
    let mut root =
        ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    finish(view, state, title, root)
}

/// A row with an icon and any number of short texts at its end.
pub fn row(id: &str, icon: &str, title: &str, subtitle: &str, notes: &[&str], actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, &short(subtitle, 90), None, actions);
    item["props"]["icon"] = json!(icon);
    let notes: Vec<Value> = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": n})).collect();
    if !notes.is_empty() {
        item["props"]["accessories"] = Value::Array(notes);
    }
    item
}

/// An action that opens a page, when the address is one a browser should open.
pub fn open(view: &mut ui::View, actions: &mut Vec<String>, title: &str, target: &str) {
    if let Some(target) = web::safe_link(target) {
        actions.push(view.action(title, "open", target));
    }
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn separator(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

/// A link row, or plain text when the address is not one a browser should open.
pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => {
            ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": text, "target": target}), vec![])
        }
        None => label(kind, title, text),
    }
}

pub fn tags(kind: &str, title: &str, texts: &[(&str, &str)]) -> Value {
    let children = texts
        .iter()
        .map(|(text, colour)| {
            ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": text, "color": colour}), vec![])
        })
        .collect();
    ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children)
}

/// An image for markdown, when its address is safe to load.
pub fn image(target: &str) -> Option<String> {
    let target = web::safe_link(target).filter(|t| t.starts_with("https://"))?;
    Some(format!("![]({})", target.replace('(', "%28").replace(')', "%29")))
}

/// Actions that mean the same in every extension of this lane.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied to clipboard").await,
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------- Cached catalogs

struct Entry<T> {
    until: i64,
    data: Arc<T>,
}

/// One downloaded catalog: in memory, and in the extension's data folder.
pub struct Catalog<T: 'static> {
    name: &'static str,
    max_age: i64,
    parse: fn(&Value) -> Result<T, String>,
    slot: Mutex<Option<Entry<T>>>,
}

pub struct Loaded<T> {
    pub data: Arc<T>,
    /// Why this is an older copy, when an update failed.
    pub notice: Option<String>,
}

impl<T> Catalog<T> {
    pub const fn new(name: &'static str, max_age: i64, parse: fn(&Value) -> Result<T, String>) -> Self {
        Self { name, max_age, parse, slot: Mutex::new(None) }
    }

    fn keep(&self, until: i64, notice: Option<String>, data: T) -> Loaded<T> {
        let data = Arc::new(data);
        *lock(&self.slot) = Some(Entry { until, data: data.clone() });
        Loaded { data, notice }
    }

    pub async fn load<Fut>(&self, ctx: &ExtensionContext, force: bool, fetch: Fut) -> Result<Loaded<T>, String>
    where
        Fut: Future<Output = Result<Value, String>>,
    {
        let now = Utc::now().timestamp();
        if !force {
            if let Some(entry) = lock(&self.slot).as_ref().filter(|e| now < e.until) {
                return Ok(Loaded { data: entry.data.clone(), notice: None });
            }
        }
        // A damaged copy counts as none: it is written anew after the download.
        let stored = sdk::read_store(ctx, self.name).await.unwrap_or_default();
        let previous = Some(&stored["value"]).filter(|v| !v.is_null()).and_then(|v| (self.parse)(v).ok());
        let age = now - stored["checkedAt"].as_i64().unwrap_or_default();
        let previous = match previous {
            Some(parsed) if !force && (0..self.max_age).contains(&age) => {
                return Ok(self.keep(now - age + self.max_age, None, parsed));
            }
            other => other,
        };
        let fresh = fetch.await.and_then(|value| (self.parse)(&value).map(|parsed| (value, parsed)));
        match (fresh, previous) {
            (Ok((value, data)), _) => {
                let entry = json!({"checkedAt": now, "value": value});
                // Without a stored copy the next start downloads again; that is not an error now.
                let _ = sdk::update_store(ctx, self.name, move |store| {
                    *store = entry;
                    Ok(())
                })
                .await;
                Ok(self.keep(now + self.max_age, None, data))
            }
            (Err(error), Some(old)) => Ok(self.keep(now + RETRY, Some(error), old)),
            (Err(error), None) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_sort_by_number() {
        let mut found = vec!["1.10.0", "1.9.0", "2.0.0-beta.10", "2.0.0", "2.0.0-beta.2", "v1.9", "1.10.0.1", "trunk", ""];
        found.sort_by(|a, b| version_order(a, b));
        assert_eq!(found, ["trunk", "", "1.9.0", "v1.9", "1.10.0", "1.10.0.1", "2.0.0-beta.2", "2.0.0-beta.10", "2.0.0"]);
        assert_eq!(version_order("\u{1F40D}", "\u{0444}1"), version_order("\u{1F40D}", "\u{0444}1"));
        assert_eq!(version_order("99999999999999999999999", "1"), Ordering::Less);
    }

    #[test]
    fn numbers_and_distances_read_naturally() {
        assert_eq!([thousands(0), thousands(999), thousands(1234567)], ["0", "999", "1,234,567"]);
        assert_eq!([compact(999), compact(1500), compact(999_999), compact(2_002_868_247)], ["999", "1.5k", "1.0m", "2.0b"]);
        let at = |text| day(text).unwrap();
        let today = at("2026-12-24");
        for (then, said) in [("2026-12-24", "today"), ("2026-12-23", "1 day ago"), ("2026-11-20", "1 month ago"),
            ("2025-12-26", "11 months ago"), ("2023-01-01", "4 years ago"), ("2027-01-01", "today")] {
            assert_eq!(ago(at(then), today), said, "{then}");
        }
        assert_eq!(day("2026-12-14 3:29pm GMT"), day("2026-12-14T03:29:00Z"));
        assert!(day("\u{0434}\u{0430}\u{0442}\u{0430} \u{1F389}").is_none() && day("").is_none());
    }

    #[test]
    fn long_text_is_cut_on_characters() {
        assert_eq!(short("\u{043F}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}", 4), "\u{043F}\u{0440}\u{0438}\u{2026}");
        assert_eq!(short("abc", 3), "abc");
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(address("https://a.org/s", &[("q", "a&b c"), ("n", "1")]), "https://a.org/s?q=a%26b+c&n=1");
        assert_eq!(path("@scope/a b"), "@scope/a%20b");
    }

    #[test]
    fn markup_becomes_text() {
        assert_eq!(plain("Yoast SEO &#8211; <b>fast</b> &amp; good", 200), "Yoast SEO \u{2013} fast & good");
        assert_eq!(plain("<a href=\"https://a.org\">Team</a>", 200), "Team");
        assert_eq!(plain("no markup \u{1F40D}", 200), "no markup \u{1F40D}");
        assert_eq!(plain("1 < 2", 200), "1 < 2");
    }

    #[test]
    fn a_page_is_added_once() {
        let row = |id: u32| json!({"id": id});
        let mut state = json!({});
        keep(&mut state, Ok(Found { rows: vec![row(1), row(2)], more: true }));
        append(&mut state, Found { rows: vec![row(2), row(3)], more: false }, "id");
        assert_eq!((list(&state["rows"]).len(), &state["page"], &state["more"]), (3, &json!(2), &json!(false)));
        append(&mut state, Found { rows: (10..900).map(row).collect(), more: true }, "id");
        assert_eq!((list(&state["rows"]).len(), &state["more"]), (MOST_ROWS, &json!(false)));
        keep(&mut state, Err("No network".into()));
        assert_eq!((list(&state["rows"]).len(), &state["error"]), (0, &json!("No network")));
    }

    #[test]
    fn unusable_links_become_text() {
        assert_eq!(link("Detail", "Home", "x", "javascript:alert(1)")["type"], "Detail.Metadata.Label");
        assert_eq!(link("Detail", "Home", "x", "https://a.org")["props"]["target"], "https://a.org/");
        assert_eq!(image("https://a.org/x(1).png").as_deref(), Some("![](https://a.org/x%281%29.png)"));
        assert!(image("http://a.org/x.png").is_none() && image("file:///c:/x.png").is_none());
    }
}
