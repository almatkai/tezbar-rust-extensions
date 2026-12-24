//! Better JSON: walks through a JSON document level by level, searches all of it, decodes JSON
//! that sits inside strings and copies any part.
use crate::{shared, tree::{self, Val}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Inspect JSON";
const LIMIT: usize = 4 * 1024 * 1024;
/// The largest text that the input field gets.
const EDITABLE: usize = 400 * 1024;
const PAGE: usize = 100;
/// More rows than this go to another window, because a view has a size limit.
const WINDOW: usize = 300;
const DRAFT: &str = "draft";
const KINDS: [(&str, &str); 7] = [
    ("all", "All Types"),
    ("object", "Objects"),
    ("array", "Arrays"),
    ("string", "Strings"),
    ("number", "Numbers"),
    ("boolean", "Booleans"),
    ("null", "Null"),
];

fn trimmed(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn wrapped(text: &str, quote: char) -> bool {
    text.len() > 1 && text.starts_with(quote) && text.ends_with(quote)
}

/// JSON as it is, or in the single quotes that logs and shells put around it, with or without
/// one layer of backslashes.
fn read(input: &str, depth: usize) -> Result<Val, String> {
    let direct = tree::json(input, depth);
    if direct.is_ok() || !wrapped(input, '\'') {
        return direct;
    }
    let inner = &input[1..input.len() - 1];
    let error = match tree::json(inner, depth) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let mut literal = String::from("\"");
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => literal.push_str("\\\""),
            '\\' => match chars.next() {
                Some('\'') => literal.push('\''),
                next => literal.extend(std::iter::once('\\').chain(next)),
            },
            c => literal.push(c),
        }
    }
    literal.push('"');
    match tree::json(&literal, 0) {
        Ok(Val::Str(text)) => tree::json(trimmed(&text), depth).map_err(|_| error),
        _ => Err(error),
    }
}

/// Replaces strings that hold an object, an array or another quoted string. Plain text such as
/// `123` or `true` stays a string.
fn decode(mut value: Val, depth: usize, count: &mut usize) -> Val {
    while let Val::Str(text) = &value {
        let input = trimmed(text);
        if !input.starts_with(['{', '[']) && !wrapped(input, '"') && !wrapped(input, '\'') {
            break;
        }
        let Ok(next) = read(input, depth) else { break };
        value = next;
        *count += 1;
    }
    match value {
        Val::List(rows) => Val::List(rows.into_iter().map(|row| decode(row, depth + 1, count)).collect()),
        Val::Map(rows) => Val::Map(rows.into_iter().map(|(key, row)| (key, decode(row, depth + 1, count))).collect()),
        value => value,
    }
}

/// The document and how many strings in it were decoded.
fn document(source: &str, nested: bool) -> Result<(Val, usize), String> {
    let input = trimmed(source);
    if input.is_empty() {
        return Err("Enter or paste JSON first".into());
    }
    if input.len() > LIMIT {
        return Err("This text is larger than 4 MB".into());
    }
    let value = read(input, 0)?;
    let mut count = 0;
    Ok(if nested { (decode(value, 0, &mut count), count) } else { (value, 0) })
}

fn looks_like_json(text: &str) -> bool {
    let text = trimmed(text);
    text.strip_prefix(['"', '\'']).unwrap_or(text).starts_with(['{', '['])
}

fn kind(value: &Val) -> &'static str {
    match value {
        Val::Null => "null",
        Val::Bool(_) => "boolean",
        Val::Num(_) => "number",
        Val::Str(_) => "string",
        Val::List(_) => "array",
        Val::Map(_) => "object",
    }
}

fn count(rows: usize, name: &str) -> String {
    format!("{rows} {name}{}", if rows == 1 { "" } else { "s" })
}

/// A value and the way to it. `id` holds the positions on that way, such as `0/3`.
#[derive(Clone)]
struct Spot<'a> {
    id: String,
    key: String,
    path: String,
    value: &'a Val,
}

impl<'a> Spot<'a> {
    fn root(value: &'a Val) -> Self {
        Spot { id: String::new(), key: "$".into(), path: "$".into(), value }
    }

    fn child(&self, at: usize) -> Option<Spot<'a>> {
        let (key, step, value) = match self.value {
            Val::List(rows) => (format!("[{at}]"), format!("[{at}]"), rows.get(at)?),
            Val::Map(rows) => {
                let (key, value) = rows.get(at)?;
                let simple = key.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'))
                    && key.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'));
                let step = if simple { format!(".{key}") } else { format!("[{}]", tree::quoted(key)) };
                (key.clone(), step, value)
            }
            _ => return None,
        };
        let id = if self.id.is_empty() { at.to_string() } else { format!("{}/{at}", self.id) };
        Some(Spot { id, key, path: format!("{}{step}", self.path), value })
    }

    fn find(root: &'a Val, id: &str) -> Option<Spot<'a>> {
        id.split('/').filter(|part| !part.is_empty()).try_fold(Spot::root(root), |spot, part| spot.child(part.parse().ok()?))
    }

    fn preview(&self) -> String {
        match self.value {
            Val::List(rows) => count(rows.len(), "item"),
            Val::Map(rows) => count(rows.len(), "field"),
            value => ui::clean_line(&tree::json_head(value, None, 160).0, 160),
        }
    }
}

/// Every value whose path, key, type or text holds all words. `wanted` is the window to keep.
struct Search<'a> {
    words: Vec<String>,
    kind: String,
    wanted: std::ops::Range<usize>,
    found: Vec<Spot<'a>>,
    total: usize,
}

impl<'a> Search<'a> {
    fn visit(&mut self, spot: Spot<'a>) {
        if (self.kind == "all" || self.kind == kind(spot.value)) && self.fits(&spot) {
            if self.wanted.contains(&self.total) {
                self.found.push(spot.clone());
            }
            self.total += 1;
        }
        for at in 0..spot.value.len() {
            if let Some(child) = spot.child(at) {
                self.visit(child);
            }
        }
    }

    fn fits(&self, spot: &Spot) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let value = match spot.value {
            Val::Str(text) | Val::Num(text) => text.as_str(),
            Val::Bool(true) => "true",
            Val::Bool(false) => "false",
            _ => "",
        };
        let text = format!("{}\n{}\n{}\n{value}", spot.path, spot.key, kind(spot.value)).to_lowercase();
        self.words.iter().all(|word| text.contains(word))
    }
}

struct Look<'a> {
    source: &'a str,
    decoded: String,
    full: bool,
    size: usize,
}

fn detail(spot: &Spot, limit: usize, look: &Look) -> Value {
    let (text, whole) = tree::json_head(spot.value, Some(2), limit);
    let mut markdown = shared::fence(&text, "json");
    if !whole {
        markdown.push_str("\n\nThis is only the beginning. The copy actions take the whole content.");
    }
    let mut rows = vec![("Path", shared::short(&spot.path, 400)), ("Source", look.source.to_owned()), ("Nested JSON", look.decoded.clone())];
    if look.full {
        rows.push(("Type", kind(spot.value).to_owned()));
        rows.push(("Children", spot.value.len().to_string()));
        rows.push(("Input Size", count(look.size, "byte")));
    }
    let mut node = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    node["metadata"] = shared::labels("List.Item.Detail", &rows);
    node
}

fn actions(view: &mut View, spot: &Spot, inside: bool) -> Vec<String> {
    let mut ids = vec![];
    if inside && spot.value.is_container() {
        ids.push(view.action("Enter", "enter", spot.id.as_str()));
    }
    let mut add = |title: &str, verb: &str, form: &str| ids.push(view.action(title, verb, json!({"id": spot.id, "form": form})));
    add("Copy Current Content", "copy", "pretty");
    if matches!(spot.value, Val::Str(_)) {
        add("Copy as Plain Text", "copy", "text");
    }
    add("Copy Compact JSON", "copy", "compact");
    add("Copy as JSON String", "copy", "string");
    add("Copy Path", "copy", "path");
    add("Paste Current Content", "paste", "pretty");
    ids
}

fn number(state: &Value, key: &str) -> usize {
    state[key].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

/// Draws the current level or the search results. The source was read before, so an error can
/// only mean a damaged state and leads back to the editor.
fn browser(state: &mut Value) -> Value {
    let source = ui::text(state, "source").to_owned();
    let nested = state["nested"] == true;
    let (root, decoded) = match document(&source, nested) {
        Ok(found) => found,
        Err(error) => return editor(state, &source, "Manual Input", Some(&error)),
    };
    state["screen"] = json!("browser");
    let scope = Spot::find(&root, ui::text(state, "scope")).unwrap_or_else(|| Spot::root(&root));
    let (offset, shown) = (number(state, "offset"), number(state, "shown").clamp(PAGE, WINDOW));
    let filter = KINDS.iter().map(|(value, _)| *value).find(|value| *value == ui::text(state, "kind")).unwrap_or("all");
    let words: Vec<String> = ui::text(state, "query").to_lowercase().split_whitespace().map(str::to_owned).collect();
    let searching = !words.is_empty() || filter != "all";
    let (spots, total) = if searching {
        let mut search = Search { words, kind: filter.into(), wanted: offset..offset + shown, found: vec![], total: 0 };
        search.visit(Spot::root(&root));
        (search.found, search.total)
    } else {
        ((offset..offset + shown).map_while(|at| scope.child(at)).collect(), scope.value.len())
    };

    let mut view = View::default();
    let look = Look {
        source: ui::text(state, "origin"),
        decoded: if nested { format!("{} decoded", count(decoded, "string")) } else { "Kept as text".into() },
        full: state["meta"] == true,
        size: source.len(),
    };
    let limit = (450_000 / spots.len().max(1)).min(20_000);
    let mut rows = vec![];
    if !searching {
        let title = match (scope.id.is_empty(), scope.value) {
            (true, _) => "Entire Document",
            (_, Val::List(_)) => "Current Array",
            (_, Val::Map(_)) => "Current Object",
            _ => "Current Value",
        };
        let ids = actions(&mut view, &scope, false);
        let mut row = ui::list_item(&format!("${}", scope.id), title, &scope.preview(), None, ids);
        row["children"] = json!([detail(&scope, 40_000, &look)]);
        rows.push(row);
    }
    if offset > 0 {
        let id = view.action("Show Previous Items", "window", offset.saturating_sub(WINDOW));
        rows.push(ui::list_item("previous", "Previous items", &format!("Before number {}", offset + 1), None, vec![id]));
    }
    for spot in &spots {
        let subtitle = if searching { shared::short(&spot.path, 200) } else { spot.preview() };
        let ids = actions(&mut view, spot, true);
        let title = match shared::short(&ui::clean_line(&spot.key, 1000), 120) {
            title if title.is_empty() => "(empty key)".to_owned(),
            title => title,
        };
        let mut row = ui::list_item(&format!("${}", spot.id), &title, &subtitle, Some(kind(spot.value)), ids);
        row["children"] = json!([detail(spot, limit, &look)]);
        rows.push(row);
    }
    let end = offset + spots.len();
    let more = end < total;
    if more && shown == WINDOW {
        let id = view.action("Show Next Items", "window", offset + WINDOW);
        rows.push(ui::list_item("next", "Next items", &format!("{} more", total - end), None, vec![id]));
    }

    let mut common = vec![];
    let back = (!scope.id.is_empty()).then(|| view.action("Back to Previous Level", "up", Value::Null));
    common.extend(back.clone());
    if searching || !scope.id.is_empty() {
        common.push(view.action("Copy Entire Document", "copy", json!({"id": "", "form": "pretty"})));
    }
    common.push(view.action(if nested { "Restore Original Data Types" } else { "Deserialize All Nested JSON" }, "nested", !nested));
    common.push(view.action("Copy Original Input", "copy", json!({"id": "", "form": "source"})));
    common.push(view.action("Edit Input", "edit", Value::Null));
    common.push(view.action("Read Clipboard", "clipboard", Value::Null));
    common.push(view.action("New Input", "new", Value::Null));
    common.push(view.action(if look.full { "Hide Detail Metadata" } else { "Show Detail Metadata" }, "meta", !look.full));
    common.push(view.action("Open Settings", "settings", Value::Null));

    let heading = if searching {
        format!("Entire Document: {}", if total == 1 { "1 match".into() } else { format!("{total} matches") })
    } else if spots.is_empty() || (offset == 0 && !more) {
        shared::short(&scope.path, 200)
    } else {
        format!("{} ({}\u{2013}{end} of {total})", shared::short(&scope.path, 200), offset + 1)
    };
    let filled = !rows.is_empty();
    let content = if filled {
        vec![ui::section(&heading, rows)]
    } else {
        vec![ui::empty("List.EmptyView", "No Matching Fields", "Try other words or another type", &common)]
    };
    let menu = view.dropdown("Filter the Entire Document", filter, "kind", KINDS.into_iter());
    let title = if scope.id.is_empty() { TITLE.to_owned() } else { shared::short(&scope.path, 200) };
    let mut props = json!({"navigationTitle": title, "searchBarPlaceholder": "Search all fields, values, and paths",
        "__hasServerSearch": true, "filtering": false, "isShowingDetail": filled, "searchBarAccessory": menu,
        "pagination": {"hasMore": more && shown < WINDOW}, "actionIds": common});
    if let Some(back) = back {
        props["backActionId"] = json!(back);
    }
    shared::finish(view, state, &title, ui::node("List", props, content))
}

fn editor(state: &mut Value, source: &str, origin: &str, error: Option<&str>) -> Value {
    state["screen"] = json!("editor");
    state["typed_origin"] = json!(origin);
    let mut view = View::default();
    let mut ids = vec![shared::fixed(&mut view, "view", "View JSON")];
    ids.push(view.action("Read Clipboard", "clipboard", Value::Null));
    ids.push(view.action("Clear Input", "new", Value::Null));
    let back = state["source"].is_string().then(|| view.action("Back to Document", "document", Value::Null));
    ids.extend(back.clone());
    let changed = shared::fixed(&mut view, "changed", "");
    let large = source.len() > EDITABLE;
    let mut field = json!({"id": "input", "title": "JSON", "placeholder": "{\"name\": \"Tezbar\", \"items\": [1, 2, 3]}",
        "value": if large { "" } else { source }, "actionId": changed});
    let error = match error {
        Some(error) if large => Some(format!("{error}. The text is too long to edit here.")),
        None if large => Some("The text is too long to edit here".into()),
        error => error.map(str::to_owned),
    };
    if let Some(error) = error {
        field["error"] = json!(error);
    }
    let note = |title: &str, text: &str| ui::node("Form.Description", json!({"title": title, "text": text}), vec![]);
    let fields = vec![
        ui::node("Form.TextArea", field, vec![]),
        note("Source", origin),
        note("", "Press Ctrl+Enter to view the JSON. JSON inside strings is decoded at every level, and what you typed is kept until then."),
    ];
    let mut props = json!({"navigationTitle": "Edit JSON", "actionIds": ids});
    if let Some(back) = back {
        props["backActionId"] = json!(back);
    }
    shared::finish(view, state, "Edit JSON", ui::node("Form", props, fields))
}

/// Runs work on a possibly large document away from the message loop.
async fn heavy<T: Send + 'static>(state: &mut Value, work: impl FnOnce(&mut Value) -> T + Send + 'static) -> Result<T, String> {
    let mut own = state.clone();
    let done = tokio::task::spawn_blocking(move || {
        let result = work(&mut own);
        (own, result)
    });
    let (own, result) = done.await.map_err(|_| "This JSON could not be processed")?;
    *state = own;
    Ok(result)
}

async fn save_draft(ctx: &ExtensionContext, text: String) -> Result<(), String> {
    let saved = sdk::update_store(ctx, DRAFT, move |store| {
        *store = json!({"source": if text.trim().is_empty() { String::new() } else { text }});
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "The draft could not be saved. Keep this window open until you are done.".into())
}

async fn draft(ctx: &ExtensionContext) -> String {
    let store = sdk::read_store(ctx, DRAFT).await.unwrap_or_default();
    ui::text(&store, "source").to_owned()
}

/// Opens `source` in the browser, or in the editor with what is wrong with it.
async fn accept(state: &mut Value, source: String, origin: &'static str) -> CoreResult {
    let open = move |state: &mut Value| {
        if let Err(error) = document(&source, true) {
            return editor(state, &source, origin, Some(&error));
        }
        let (meta, typed) = (state["meta"].take(), state["typed"].take());
        *state = json!({"source": source, "origin": origin, "nested": true, "meta": meta, "typed": typed});
        browser(state)
    };
    heavy(state, open).await
}

async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    *state = json!({"meta": payload["preferences"]["showMetadata"] == true});
    let draft = draft(ctx).await;
    if !draft.trim().is_empty() {
        return Ok(editor(state, &draft, "Restored Draft", None));
    }
    match shared::clipboard(ctx).await {
        Ok(text) if document_like(&text).await => accept(state, text, "Clipboard").await,
        Ok(_) => Ok(editor(state, "", "Manual Input", None)),
        Err(error) => Ok(editor(state, "", "Manual Input", Some(&error))),
    }
}

/// Whether the clipboard is meant as JSON. Broken JSON counts, so that its error is shown.
async fn document_like(text: &str) -> bool {
    if looks_like_json(text) {
        return true;
    }
    let text = text.to_owned();
    tokio::task::spawn_blocking(move || document(&text, false).is_ok()).await.unwrap_or(false)
}

fn content(state: &Value, data: &Value) -> Result<String, String> {
    let source = ui::text(state, "source");
    let form = ui::text(data, "form");
    if form == "source" {
        return Ok(source.to_owned());
    }
    let (root, _) = document(source, state["nested"] == true)?;
    let spot = Spot::find(&root, ui::text(data, "id")).ok_or("This part of the document is gone")?;
    Ok(match (form, spot.value) {
        ("path", _) => spot.path,
        ("text", Val::Str(text)) => text.clone(),
        ("string", value) => tree::quoted(&tree::to_json(value, None)),
        ("pretty", value) => tree::to_json(value, Some(2)),
        (_, value) => tree::to_json(value, None),
    })
}

fn go(state: &mut Value, scope: &str, offset: usize, query: &str) {
    state["scope"] = json!(scope);
    state["offset"] = json!(offset);
    state["query"] = json!(query);
    state["shown"] = json!(PAGE);
    state["kind"] = json!("all");
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    match verb.as_str() {
        "changed" => {
            state["typed_origin"] = json!("Manual Input");
            save_draft(ctx, ui::text(&payload["formValues"], "value").to_owned()).await?;
            return Ok(sdk::unchanged());
        }
        "view" => {
            let source = ui::text(&payload["formValues"], "input").to_owned();
            let origin = if ui::text(state, "typed_origin") == "Clipboard" { "Clipboard" } else { "Manual Input" };
            let reply = accept(state, source, origin).await?;
            if state["screen"] == "browser" {
                // The document is open now, so the draft has done its work.
                let _ = save_draft(ctx, String::new()).await;
            }
            return Ok(reply);
        }
        "clipboard" => {
            let text = shared::clipboard(ctx).await?;
            if text.trim().is_empty() {
                return Err("The clipboard is empty. Your current input was kept.".into());
            }
            let reply = accept(state, text, "Clipboard").await?;
            if state["screen"] == "browser" {
                let _ = save_draft(ctx, String::new()).await;
            }
            return Ok(reply);
        }
        "new" => {
            save_draft(ctx, String::new()).await?;
            return Ok(editor(state, "", "Manual Input", None));
        }
        "edit" => {
            let draft = draft(ctx).await;
            if !draft.trim().is_empty() {
                return Ok(editor(state, &draft, "Restored Draft", None));
            }
            let (source, origin) = (ui::text(state, "source").to_owned(), ui::text(state, "origin").to_owned());
            return Ok(editor(state, &source, &origin, None));
        }
        "copy" | "paste" => {
            let text = heavy(state, move |state| content(state, &data)).await??;
            return if verb == "copy" { ui::copy_text(ctx, &text, "Copied").await } else { shared::paste(ctx, &text).await };
        }
        "settings" => return shared::open_settings(ctx).await,
        "enter" => {
            let from = json!({"scope": state["scope"], "offset": state["offset"], "query": state["query"]});
            match state["trail"].as_array_mut() {
                Some(trail) => trail.push(from),
                None => state["trail"] = json!([from]),
            }
            // The app keeps the text in its search field; it counts again once it changes.
            go(state, data.as_str().unwrap_or_default(), 0, "");
        }
        "up" => {
            let from = state["trail"].as_array_mut().and_then(Vec::pop).unwrap_or_default();
            let query = if from["query"] == state["typed"] { ui::text(&from, "query") } else { "" };
            go(state, ui::text(&from, "scope"), number(&from, "offset"), query);
        }
        "window" => {
            state["offset"] = data;
            state["shown"] = json!(PAGE);
        }
        "kind" => {
            state["kind"] = payload["formValues"]["value"].clone();
            state["offset"] = json!(0);
            state["shown"] = json!(PAGE);
        }
        "meta" => state["meta"] = data,
        "nested" => {
            state["nested"] = data;
            state["trail"] = Value::Null;
            go(state, "", 0, "");
        }
        _ if state["screen"] == "editor" && verb != "document" => return Ok(sdk::unchanged()),
        _ => {}
    }
    heavy(state, browser).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => return start(ctx, payload, state).await,
        "extension:invoke-action" => return act(ctx, payload, state).await,
        _ if state["screen"] != "browser" => return Ok(sdk::unchanged()),
        "extension:search-text-changed" => {
            let text = ui::text(payload, "searchText");
            state["typed"] = json!(text);
            state["query"] = json!(text);
            state["offset"] = json!(0);
            state["shown"] = json!(PAGE);
        }
        "extension:load-more" => state["shown"] = json!((number(state, "shown").max(PAGE) + PAGE).min(WINDOW)),
        _ => return Ok(sdk::unchanged()),
    }
    heavy(state, browser).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compact(source: &str, nested: bool) -> String {
        document(source, nested).map(|(value, count)| format!("{count} {}", tree::to_json(&value, None))).unwrap_or_else(|e| e)
    }

    #[test]
    fn nested_strings_are_decoded_only_when_they_hold_json() {
        let source = r#"{"a":"{\"b\":\"[1,2]\"}","n":"123","t":"true","q":"\"x\"","bad":"{oops","s":"'[1]'"}"#;
        assert_eq!(compact(source, true), r#"4 {"a":{"b":[1,2]},"n":"123","t":"true","q":"x","bad":"{oops","s":[1]}"#);
        assert_eq!(compact(source, false), format!("0 {source}"));
        assert_eq!(compact(r#""{\"a\":1}""#, true), r#"1 {"a":1}"#);
        assert_eq!(compact("\u{feff} [1] \n", true), "0 [1]");
    }

    #[test]
    fn logs_may_wrap_json_in_single_quotes() {
        assert_eq!(compact(r#"'{"a":"it"}'"#, true), r#"0 {"a":"it"}"#);
        assert_eq!(compact(r#"'{\"a\":\"it\'s \\\"x\\\" \u00e9\"}'"#, true), r#"0 {"a":"it's \"x\" é"}"#);
        for bad in ["'", "''", "'{'", "", "'\\"] {
            assert!(document(bad, true).is_err(), "{bad}");
        }
        assert!(looks_like_json("'{") && looks_like_json(" [") && !looks_like_json("hello"));
    }

    #[test]
    fn deep_nesting_ends_with_an_error_or_text() {
        assert!(compact(&"[".repeat(300_000), true).contains("deeply"));
        let mut text = String::from("1");
        for _ in 0..12 {
            text = tree::quoted(&format!("[{text}]"));
        }
        assert!(document(&text, true).is_ok());
    }

    #[test]
    fn paths_lead_back_to_their_value() {
        let (root, _) = document(r#"{"a":{"b c":[10,{"имя":null}]}}"#, true).unwrap();
        let spot = Spot::find(&root, "0/0/1/0").unwrap();
        assert_eq!((spot.path.as_str(), spot.value), (r#"$.a["b c"][1].имя"#, &Val::Null));
        assert!(Spot::find(&root, "0/7").is_none() && Spot::find(&root, "x").is_none());
        let mut search = Search { words: vec!["b".into(), "number".into()], kind: "all".into(), wanted: 0..9, found: vec![], total: 0 };
        search.visit(Spot::root(&root));
        assert_eq!((search.total, search.found[0].id.as_str()), (1, "0/0/0"));
    }

    #[test]
    fn a_view_of_a_large_document_stays_small() {
        let rows: Vec<Value> = (0..300).map(|n| json!({"n": n, "text": "\\\"\n".repeat(1500)})).collect();
        let mut state = json!({"source": Value::from(rows).to_string(), "nested": true, "shown": 300, "origin": "Clipboard"});
        let view = browser(&mut state);
        assert!(view.to_string().len() < 1_900_000);
    }
}
