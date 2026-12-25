//! What the documentation searches of this lane share: one kind of list, saved downloads and the
//! handling of ordinary events. The action helpers follow the accepted `developer-tools-03` lane.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    io::Write,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

/// Rows of one page; the app asks for the next page near the end of the list.
pub const PAGE: usize = 100;

pub trait Panel {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String;
    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String;
    fn shortcut(&mut self, id: &str, key: &str, shift: bool);
}

/// Ids depend on the content, so a click still finds its target after a new drawing.
impl Panel for View {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String {
        let data = data.into();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        data.to_string().hash(&mut hasher);
        let id = format!("{verb}-{:016x}", hasher.finish());
        self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.hook(verb, data);
        // The same target can be offered under two names, for example "Copy a" and "Copy All".
        let id = match self.actions.iter().find(|a| a["id"] == id.as_str()) {
            Some(known) if known["title"] != title => {
                let other = format!("{id}-{}", self.actions.len());
                let route = self.routes.get(&id).cloned().unwrap_or_default();
                self.routes.insert(other.clone(), route);
                other
            }
            Some(_) => return id,
            None => id,
        };
        self.actions.push(json!({"kind": "action", "id": id, "title": title}));
        id
    }

    fn shortcut(&mut self, id: &str, key: &str, shift: bool) {
        let mut modifiers = vec![if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }];
        if shift {
            modifiers.push("shift");
        }
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id) {
            action["shortcut"] = json!({"modifiers": modifiers, "key": key});
        }
    }
}

// ---------------------------------------------------------------- Events

/// What is left to do after the parts that are the same everywhere.
pub enum Next {
    Done(CoreResult),
    /// Draw the command. `true` means that the user asked for fresh data.
    Draw(bool),
    Act(String, Value),
}

/// Opens a command, follows the search field, and serves `open`, `copy`, `settings` and `refresh`.
pub async fn begin(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> Next {
    match op {
        "extension:run-command" => {
            *state = json!({"search": ui::text(payload, "searchText"), "limit": PAGE});
            Next::Draw(false)
        }
        "extension:search-text-changed" => {
            state["search"] = json!(ui::text(payload, "searchText"));
            state["limit"] = json!(PAGE);
            Next::Draw(false)
        }
        "extension:load-more" => {
            state["limit"] = json!(limit(state).saturating_add(PAGE));
            Next::Draw(false)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Next::Draw(false) };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => Next::Done(ui::open_url(ctx, text).await),
                "copy" => Next::Done(ui::copy_text(ctx, text, "Copied").await),
                "settings" => Next::Done(settings(ctx).await),
                "refresh" => Next::Draw(true),
                _ => Next::Act(verb, data),
            }
        }
        _ => Next::Done(Ok(sdk::unchanged())),
    }
}

async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub fn limit(state: &Value) -> usize {
    state["limit"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(PAGE).clamp(PAGE, 5000)
}

pub fn search(state: &Value) -> &str {
    ui::text(state, "search").trim()
}

// ---------------------------------------------------------------- Views

/// A list that searches by itself. The search field stays when there is nothing to show.
#[derive(Default)]
pub struct Listing<'a> {
    pub title: &'a str,
    pub hint: &'a str,
    pub dropdown: Option<Value>,
    pub rows: Vec<Value>,
    /// Title and explanation when there are no rows.
    pub empty: (&'a str, &'a str),
    /// Actions of the empty list besides Refresh.
    pub ways: Vec<String>,
    pub detail: bool,
    pub more: bool,
}

pub fn finish(mut view: View, state: &mut Value, listing: Listing) -> Value {
    let mut children: Vec<Value> = listing.dropdown.into_iter().collect();
    if listing.rows.is_empty() {
        let mut ways = listing.ways;
        ways.push(view.act("Refresh", "refresh", Value::Null));
        children.push(ui::empty("List.EmptyView", listing.empty.0, listing.empty.1, &ways));
    }
    children.extend(listing.rows);
    let props = json!({
        "filtering": false, "__hasServerSearch": true, "searchText": ui::text(state, "search"),
        "searchBarPlaceholder": listing.hint, "isShowingDetail": listing.detail,
        "pagination": {"hasMore": listing.more, "pageSize": PAGE},
    });
    view.finish(state, listing.title, ui::node("List", props, children))
}

/// `(value, title)` pairs in the search bar.
pub fn dropdown<'a>(view: &mut View, tooltip: &str, chosen: &str, verb: &str, options: impl Iterator<Item = (&'a str, &'a str)>) -> Value {
    let id = view.hook(verb, Value::Null);
    let rows = options.map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": chosen, "actionId": id}), rows)
}

pub fn with_icon(mut row: Value, icon: &str) -> Value {
    row["props"]["icon"] = json!(icon);
    row
}

/// "Open in Browser" and "Copy URL", as every search of this lane offers them.
pub fn link_actions(view: &mut View, address: &str) -> Vec<String> {
    vec![view.act("Open in Browser", "open", address), view.act("Copy URL", "copy", address)]
}

/// The right-hand side of a row.
pub fn beside(markdown: &str, lines: Vec<Value>) -> Value {
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !lines.is_empty() {
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), lines);
    }
    detail
}

pub fn label(title: &str, text: &str) -> Value {
    ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

pub fn tag(title: &str, text: &str, color: &str) -> Value {
    let item = ui::node("List.Item.Detail.Metadata.TagList.Item", json!({"text": text, "color": color}), vec![]);
    ui::node("List.Item.Detail.Metadata.TagList", json!({"title": title}), vec![item])
}

pub fn separator() -> Value {
    ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![])
}

/// Adds a status line to a view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

/// Rows in sections that keep the order in which their names first appear.
pub fn sections(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for (name, row) in rows {
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, group)) => group.push(row),
            None => groups.push((name, vec![row])),
        }
    }
    groups.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect()
}

// ---------------------------------------------------------------- Texts

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Whether every word of the search is in the text, in any order and case.
pub fn matches(search: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    search.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

/// Cuts at a character boundary and marks the cut.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// The character references that documentation indexes use.
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(i, _)| i);
        let known = end.and_then(|end| Some((end, entity(&rest[1..end])?)));
        let (skip, character) = known.unwrap_or((0, '&'));
        out.push(character);
        rest = &rest[skip + 1..];
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let hex = number.strip_prefix(['x', 'X']);
        let code = hex.map_or_else(|| number.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok())?;
        return char::from_u32(code).filter(|c| !c.is_control());
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => return None,
    })
}

/// Percent-encodes everything that is not plain, for one part of an address.
pub fn encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// One page of a published page list (`llms.txt`): `- [Title](address): description` below headings.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub section: String,
    pub title: String,
    pub address: String,
    pub description: String,
}

/// Reads a page list. Only secure addresses count; an empty list is an error.
pub fn page_list(bytes: &[u8]) -> Result<Vec<Page>, String> {
    let (mut pages, mut section): (Vec<Page>, String) = (vec![], String::new());
    for line in String::from_utf8_lossy(bytes).lines() {
        let line = line.trim();
        if let Some(heading) = line.strip_prefix("## ") {
            section = link(heading.trim()).map_or_else(|| ui::clean_line(heading, 200), |(title, ..)| title);
        } else if let Some((title, address, rest)) = line.strip_prefix("- ").and_then(link) {
            if web::safe_link(&address).is_some_and(|address| address.starts_with("https://")) {
                let description = ui::clean_line(rest.trim_start_matches(':'), 400);
                pages.push(Page { section: section.clone(), title, address, description });
            }
        }
    }
    if pages.is_empty() { Err("The page list of this site cannot be read".into()) } else { Ok(pages) }
}

/// `[Title](address)rest`
fn link(text: &str) -> Option<(String, String, &str)> {
    let (title, rest) = text.strip_prefix('[')?.split_once("](")?;
    let (address, rest) = rest.split_once(')')?;
    Some((ui::clean_line(&title.replace('\\', ""), 200), address.trim().to_owned(), rest))
}

// ---------------------------------------------------------------- Saved downloads

/// Something that is downloaded whole, kept as a file and used again for some hours.
#[derive(Clone, Copy)]
pub struct Source {
    pub url: &'static str,
    pub file: &'static str,
    pub hours: u64,
    pub limit: usize,
}

pub struct Held<T> {
    data: Arc<T>,
    until: SystemTime,
}

/// What this process has already read, by file name.
pub type Shelf<T> = Mutex<BTreeMap<&'static str, Held<T>>>;
pub type Parse<T> = fn(&[u8]) -> Result<T, String>;

fn keep<T>(shelf: &Shelf<T>, file: &'static str, data: &Arc<T>, until: SystemTime) {
    shelf.lock().unwrap_or_else(PoisonError::into_inner).insert(file, Held { data: data.clone(), until });
}

/// The saved file, if it can be used, and until when it counts as fresh.
fn saved<T>(path: &Path, source: Source, parse: Parse<T>) -> Option<(Arc<T>, SystemTime)> {
    let about = path.metadata().ok().filter(|about| about.len() <= source.limit as u64)?;
    let fresh = Duration::from_secs(source.hours * 3600);
    // A file from the future says nothing about its age.
    let until = about.modified().ok().filter(|at| *at <= SystemTime::now()).map_or(SystemTime::UNIX_EPOCH, |at| at + fresh);
    Some((Arc::new(parse(&std::fs::read(path).ok()?).ok()?), until))
}

fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the data was interrupted".into())
}

/// The data, and a remark when it is older than it should be. `again` asks the site in any case.
pub async fn load<T: Send + Sync + 'static>(
    ctx: &ExtensionContext,
    shelf: &'static Shelf<T>,
    source: Source,
    again: bool,
    parse: Parse<T>,
) -> Result<(Arc<T>, Option<String>), String> {
    let path = ctx.paths.data_dir.join(source.file);
    let held = shelf.lock().unwrap_or_else(PoisonError::into_inner).get(source.file).map(|held| (held.data.clone(), held.until));
    let known = match held {
        Some(held) => Some(held),
        None => {
            let path = path.clone();
            blocking(move || saved(&path, source, parse)).await?
        }
    };
    if let Some((data, until)) = known.as_ref().filter(|(_, until)| !again && *until > SystemTime::now()) {
        keep(shelf, source.file, data, *until);
        return Ok((data.clone(), None));
    }
    let request = web::Request::get(source.url).follow().limit(source.limit).timeout(40);
    let fetched = async {
        let body = request.send().await?.success()?.body;
        blocking(move || {
            let data = parse(&body)?;
            // Without the file the next start downloads it again, which is no reason to fail.
            let _ = save(&path, &body);
            Ok::<_, String>(Arc::new(data))
        })
        .await?
    };
    match (fetched.await, known) {
        (Ok(data), _) => {
            keep(shelf, source.file, &data, SystemTime::now() + Duration::from_secs(source.hours * 3600));
            Ok((data, None))
        }
        (Err(reason), Some((data, _))) => {
            // The next letter in the search field must not wait for the site again.
            keep(shelf, source.file, &data, SystemTime::now() + Duration::from_secs(300));
            Ok((data, Some(format!("Showing the saved copy. {reason}"))))
        }
        (Err(reason), None) => Err(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_two_names_stay_apart() {
        let render = || {
            let mut view = View::default();
            let ids = [view.act("Copy a", "copy", "a"), view.act("Copy a", "copy", "a"), view.act("Copy All", "copy", "a")];
            assert_eq!(view.actions.len(), 2);
            assert_eq!(view.routes[&ids[2]]["data"], "a");
            ids
        };
        let ids = render();
        assert_eq!(ids, render());
        assert!(ids[0] == ids[1] && ids[0] != ids[2]);
    }

    #[test]
    fn entities_are_decoded_once() {
        assert_eq!(decode_entities("a &amp;lt; b &lt;i&gt; &#039;x&#x27; &nbsp;| & &unknown; &"), "a &lt; b <i> 'x'  | & &unknown; &");
        assert_eq!(decode_entities("Привет &"), "Привет &");
        assert_eq!(decode_entities("&#0;&#xffffffff;"), "&#0;&#xffffffff;");
    }

    #[test]
    fn words_match_in_any_order() {
        assert!(matches("ФАЙЛЫ  поиск", "Поиск: файлы"));
        assert!(matches("", "x") && !matches("a b", "a"));
        assert_eq!((clip("Привет", 5), clip("👋", 2), clip("ok", 2)), ("Пр…".into(), "…".into(), "ok".into()));
        assert_eq!(encoded("a b/ю"), "a%20b%2F%D1%8E");
    }

    #[test]
    fn a_page_list_is_read() {
        let text = "# Site\n\n> About\n\n## [Start](https://a.example/s)\n\n- [In\\_stall](https://a.example/i): How to\n  - [Deep](https://a.example/d)\n## Other\n- [Bad](javascript:alert(1))\n- no link\n- [Open";
        let pages = page_list(text.as_bytes()).unwrap();
        let brief: Vec<_> = pages.iter().map(|p| (p.section.as_str(), p.title.as_str(), p.description.as_str())).collect();
        assert_eq!(brief, [("Start", "In_stall", "How to"), ("Start", "Deep", "")]);
        assert!(page_list(b"<html></html>").is_err() && page_list(&[0xff, 0xfe]).is_err());
    }
}
