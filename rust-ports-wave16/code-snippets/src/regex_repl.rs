//! RegEx REPL: try a JavaScript regular expression on a text while typing it.
use crate::shared;
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::{io::Read, ops::Range, process::Stdio, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::io::AsyncWriteExt;

/// The argument that makes this program run one search and exit.
pub const SEARCH: &str = "--regex-search";
const FIRST_PATTERN: &str = r"([A-Z])\w+";
/// The longest search.
const LONGEST: Duration = Duration::from_secs(2);
const TEXT_LIMIT: usize = 200_000;
const PATTERN_LIMIT: usize = 10_000;
const MATCH_LIMIT: usize = 10_000;
const PREVIEW: usize = 20_000;
const LISTED: usize = 200;
const HISTORY: usize = 100;
const FIELDS: [&str; 3] = ["pattern", "flags", "text"];
const FLAGS: [(&str, &str); 6] = [
    ("g", "g: all matches"),
    ("i", "i: ignore case"),
    ("m", "m: ^ and $ at each line"),
    ("s", "s: dot matches line breaks"),
    ("u", "u: Unicode"),
    ("y", "y: sticky"),
];
const REFERENCE: &[(&str, &str, &str)] = &[
    ("Characters", "[abc]", "One of a, b or c"),
    ("Characters", "[^abc]", "Any character but a, b and c"),
    ("Characters", "[a-z]", "One character from a to z"),
    ("Characters", "[a-zA-Z]", "One Latin letter, small or capital"),
    ("Characters", ".", "Any character but a line break"),
    ("Characters", r"\s", "A space, tab or line break"),
    ("Characters", r"\S", "Anything that is not blank"),
    ("Characters", r"\d", "A digit"),
    ("Characters", r"\D", "Anything that is not a digit"),
    ("Characters", r"\w", "A Latin letter, a digit or _"),
    ("Characters", r"\W", "Anything that is not a letter, digit or _"),
    ("Characters", r"\p{L}", "A letter of any alphabet (with the u flag)"),
    ("Positions", "^", "The start of the text, or of a line with the m flag"),
    ("Positions", "$", "The end of the text, or of a line with the m flag"),
    ("Positions", r"\b", "The edge of a word"),
    ("Positions", "(?=...)", "Followed by ..."),
    ("Positions", "(?!...)", "Not followed by ..."),
    ("Groups", "(...)", "A group that is captured"),
    ("Groups", "(?:...)", "A group that is not captured"),
    ("Groups", "(?<name>...)", "A captured group with a name"),
    ("Groups", "(a|b)", "Either a or b"),
    ("Repeats", "a?", "a once or not at all"),
    ("Repeats", "a*", "a any number of times, also none"),
    ("Repeats", "a+", "a at least once"),
    ("Repeats", "a*?", "As few a as possible"),
    ("Repeats", "a{3}", "a three times"),
    ("Repeats", "a{3,}", "a three times or more"),
    ("Repeats", "a{3,6}", "a three to six times"),
];

fn flags(value: &Value) -> String {
    let set = |flag: &str| value.as_array().is_some_and(|list| list.iter().any(|item| item == flag));
    FLAGS.iter().map(|(flag, _)| *flag).filter(|flag| set(flag)).collect()
}

fn find(pattern: &str, flags: &str, text: &str) -> Result<Vec<Range<usize>>, String> {
    let regex = regress::Regex::with_flags(pattern, flags).map_err(|error| error.to_string())?;
    let limit = if flags.contains('g') { MATCH_LIMIT } else { 1 };
    let sticky = flags.contains('y');
    let mut expected = 0;
    let found = regex.find_iter(text).map(|found| found.range()).take_while(|range| {
        let fits = !sticky || range.start == expected;
        expected = range.end;
        fits
    });
    Ok(found.take(limit).collect())
}

/// The other side of `search`: the request comes on stdin, the answer goes to stdout. It ends itself
/// when the search takes too long, so a slow start on a busy computer does not count.
pub fn search_process() -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin().take(1_500_000).read_to_string(&mut input).map_err(|error| error.to_string())?;
    std::thread::spawn(|| {
        std::thread::sleep(LONGEST);
        println!("{}", json!({"slow": true}));
        std::process::exit(0);
    });
    let ask: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
    let answer = match find(ui::text(&ask, "pattern"), ui::text(&ask, "flags"), ui::text(&ask, "text")) {
        Ok(found) => json!({"ranges": found.iter().map(|range| [range.start, range.end]).collect::<Vec<_>>()}),
        Err(error) => json!({"error": error}),
    };
    println!("{answer}");
    Ok(())
}

/// Some patterns never finish on some texts. A process of its own can be ended.
async fn search(values: &Value) -> Result<Vec<Range<usize>>, String> {
    let (pattern, text) = (ui::text(values, "pattern"), ui::text(values, "text"));
    if pattern.is_empty() {
        return Ok(vec![]);
    }
    if pattern.len() > PATTERN_LIMIT || text.len() > TEXT_LIMIT {
        return Err("Too long. The limit is 10 KB for the expression and 200 KB for the text.".into());
    }
    let failed = |_| "The search could not be started".to_owned();
    let mut command = tokio::process::Command::new(std::env::current_exe().map_err(failed)?);
    command.arg(SEARCH).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let ask = json!({"pattern": pattern, "flags": flags(&values["flags"]), "text": text}).to_string();
    let run = async {
        let mut child = command.spawn().map_err(failed)?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(ask.as_bytes()).await.map_err(failed)?;
        }
        child.wait_with_output().await.map_err(failed)
    };
    let output = tokio::time::timeout(Duration::from_secs(15), run).await.map_err(|_| "The search did not start in time. Try again.")??;
    let answer: Value = serde_json::from_slice(&output.stdout).map_err(|_| "The search stopped without a result")?;
    if answer["slow"] == true {
        return Err("This expression takes too long on this text".into());
    }
    if let Some(error) = answer["error"].as_str() {
        return Err(format!("Not a valid expression: {}", ui::clean_line(error, 200)));
    }
    let range = |pair: &Value| Some(usize::try_from(pair[0].as_u64()?).ok()?..usize::try_from(pair[1].as_u64()?).ok()?);
    Ok(answer["ranges"].as_array().into_iter().flatten().filter_map(range).collect())
}

/// `text` with every match and every other part rewritten.
fn mark(text: &str, ranges: &[Range<usize>], hit: impl Fn(&str) -> String, other: impl Fn(&str) -> String) -> String {
    let (mut out, mut at) = (String::new(), 0);
    for range in ranges.iter().filter(|range| !range.is_empty()) {
        if let (Some(before), Some(found)) = (text.get(at..range.start), text.get(range.clone())) {
            out.push_str(&other(before));
            out.push_str(&hit(found));
            at = range.end;
        }
    }
    out + &other(text.get(at..).unwrap_or_default())
}

fn count(number: usize) -> String {
    match number {
        1 => "1 match".into(),
        MATCH_LIMIT => format!("The first {MATCH_LIMIT} matches"),
        number => format!("{number} matches"),
    }
}

/// The part of `text` that is shown, with the matches that lie in it.
fn visible<'a>(text: &'a str, ranges: &[Range<usize>]) -> (&'a str, Vec<Range<usize>>) {
    let shown = shared::head(text, PREVIEW);
    (shown, ranges.iter().filter(|range| range.end <= shown.len()).cloned().collect())
}

async fn form(state: &mut Value, fill: bool) -> Value {
    state["page"] = json!("form");
    let values = state["values"].clone();
    let found = search(&values).await;
    let mut view = View::default();
    let actions: Vec<_> = [
        ("details", "Show Details"),
        ("reference", "Show Quick Reference"),
        ("history", "Show History"),
        ("save", "Save to History"),
        ("clear", "Clear History"),
        ("settings", "Open Extension Settings"),
    ]
    .iter()
    .map(|(id, title)| shared::fixed(&mut view, id, title))
    .collect();
    let mut field = |kind: &str, id: &str, mut props: Value, children: Vec<Value>| {
        props["id"] = json!(id);
        props["actionId"] = json!(shared::fixed(&mut view, id, ""));
        if fill || id == "flags" {
            props["value"] = values[id].clone();
        }
        ui::node(kind, props, children)
    };
    let mut pattern = json!({"title": "Expression", "placeholder": "Regular expression, without slashes"});
    if let Err(error) = &found {
        pattern["error"] = json!(error);
    }
    let mut fields = vec![
        field("Form.TextField", "pattern", pattern, vec![]),
        field("Form.TagPicker", "flags", json!({"title": "Flags"}), shared::options("Form.TagPicker.Item", &FLAGS)),
        ui::node("Form.Separator", json!({}), vec![]),
        field("Form.TextArea", "text", json!({"title": "Text", "placeholder": "Text to search in"}), vec![]),
    ];
    let text = ui::text(&values, "text");
    if let (Ok(ranges), false) = (&found, text.is_empty()) {
        let (shown, inside) = visible(text, ranges);
        let mut preview = mark(shown, &inside, |hit| format!("«{hit}»"), str::to_owned);
        if shown.len() < text.len() {
            preview.push('…');
        }
        for (title, text) in [("Found", count(ranges.len())), ("Preview", preview)] {
            fields.push(ui::node("Form.Description", json!({"title": title, "text": text}), vec![]));
        }
    }
    let root = ui::node("Form", json!({"navigationTitle": "RegEx REPL", "actionIds": actions}), fields);
    shared::finish(view, state, "RegEx REPL", root)
}

fn raw(pattern: &str, flags: &str) -> String {
    let (mut out, mut escaped, mut class) = (String::new(), false, false);
    for c in pattern.chars() {
        if c == '/' && !escaped && !class {
            out.push('\\');
        }
        match c {
            '[' if !escaped => class = true,
            ']' if !escaped => class = false,
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    format!("/{out}/{flags}")
}

async fn details(state: &mut Value) -> CoreResult {
    let values = state["values"].clone();
    let (pattern, text) = (ui::text(&values, "pattern"), ui::text(&values, "text"));
    if pattern.is_empty() || text.is_empty() {
        let missing = if pattern.is_empty() { "Enter an expression first" } else { "Enter a text to search in first" };
        return Err(missing.into());
    }
    let ranges = search(&values).await?;
    let (shown, inside) = visible(text, &ranges);
    let plain = |text: &str| ui::escape_markdown(text).replace('\n', "\n\n");
    let mut markdown = mark(shown, &inside, shared::code, plain);
    if shown.len() < text.len() {
        markdown.push_str("…\n\n*The text goes on. All of it was searched.*");
    }
    if !ranges.is_empty() {
        markdown.push_str("\n\n**Matches**\n\n");
        for (at, range) in ranges.iter().take(LISTED).enumerate() {
            let hit = text.get(range.clone()).unwrap_or_default();
            let hit = if hit.is_empty() { "(empty)".into() } else { shared::code(&shared::short(hit, 1000)) };
            markdown.push_str(&format!("{}. {hit}\n", at + 1));
        }
        if ranges.len() > LISTED {
            markdown.push_str(&format!("\n*And {} more.*", ranges.len() - LISTED));
        }
    }
    let flags = flags(&values["flags"]);
    let raw = raw(pattern, &flags);
    let label = |title: &str, text: &str| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
    let tags = FLAGS.iter().filter(|(flag, _)| flags.contains(flag));
    let tags = tags.map(|(_, name)| ui::node("Detail.Metadata.TagList.Item", json!({"text": name}), vec![])).collect();
    let metadata = vec![
        label("Pattern", pattern),
        ui::node("Detail.Metadata.TagList", json!({"title": "Flags"}), tags),
        label("Raw", &raw),
        label("No. of matches", &ranges.len().to_string()),
    ];
    let mut view = View::default();
    let back = view.action("Go Back", "back", Value::Null);
    let actions = vec![back.clone(), view.action("Copy Expression", "copy", raw)];
    let props = json!({"markdown": markdown, "navigationTitle": "Result Details", "actionIds": actions, "backActionId": back});
    let root = ui::node("Detail", props, vec![ui::node("Detail.Metadata", json!({}), metadata)]);
    state["page"] = json!("details");
    Ok(shared::finish(view, state, "Result Details", root))
}

fn reference(state: &mut Value) -> Value {
    let mut view = View::default();
    let mut sections: Vec<Value> = vec![];
    for group in ["Characters", "Positions", "Groups", "Repeats"] {
        let rows = REFERENCE.iter().filter(|row| row.0 == group).map(|(_, pattern, about)| {
            let actions = vec![view.action("Copy to Clipboard", "copy-part", *pattern)];
            ui::list_item(pattern, pattern, about, None, actions)
        });
        let rows = rows.collect();
        sections.push(ui::section(group, rows));
    }
    let back = view.callback("back", Value::Null);
    let props = json!({"navigationTitle": "Quick Reference", "backActionId": back, "searchBarPlaceholder": "Search by sign or meaning"});
    state["page"] = json!("reference");
    shared::finish(view, state, "Quick Reference", ui::node("List", props, sections))
}

async fn saved(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, "history").await?;
    Ok(store["items"].as_array().cloned().unwrap_or_default())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let write = move |store: &mut Value| {
        let mut items = store["items"].as_array().cloned().unwrap_or_default();
        edit(&mut items);
        *store = json!({"items": items});
        Ok(())
    };
    sdk::update_store(ctx, "history", write).await.map(|_| ())
}

fn same(item: &Value, other: &Value) -> bool {
    item["pattern"] == other["pattern"] && flags(&item["flags"]) == flags(&other["flags"])
}

fn remember(items: &mut Vec<Value>, mut item: Value) {
    if let Some(at) = items.iter().position(|old| same(old, &item)) {
        item["isPinned"] = items.remove(at)["isPinned"].clone();
    }
    items.insert(0, item);
    while items.len() > HISTORY {
        // Pinned expressions go last.
        let oldest = items.iter().rposition(|item| item["isPinned"] != true).unwrap_or(items.len() - 1);
        items.remove(oldest);
    }
}

async fn save(ctx: &ExtensionContext, values: &Value) -> Result<(), String> {
    let time = Local::now().timestamp_millis();
    let item = json!({"pattern": values["pattern"], "flags": values["flags"], "timestamp": time, "isPinned": false});
    change(ctx, move |items| remember(items, item)).await
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let items = saved(ctx).await?;
    let mut view = View::default();
    let mut sections = vec![];
    for (title, pinned) in [("Pinned", true), ("History", false)] {
        let rows: Vec<_> = items.iter().filter(|item| (item["isPinned"] == true) == pinned).map(|item| {
            let raw = raw(ui::text(item, "pattern"), &flags(&item["flags"]));
            let time = item["timestamp"].as_i64().and_then(|time| Local.timestamp_millis_opt(time).single());
            let time = time.map(|time| time.format("%Y-%m-%d %H:%M").to_string());
            let actions = vec![
                view.action("Use This Expression", "use", item.clone()),
                view.action("Copy Expression", "copy", raw.as_str()),
                view.action(if pinned { "Unpin" } else { "Pin" }, "pin", item.clone()),
                view.action("Delete", "delete", item.clone()),
            ];
            ui::list_item(&raw, &shared::short(&raw, 500), "", time.as_deref(), actions)
        }).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let about = "Expressions appear here when you save them or show their details.";
        sections.push(ui::empty("List.EmptyView", "No Expressions Yet", about, &[]));
    }
    let back = view.callback("back", Value::Null);
    let props = json!({"navigationTitle": "History", "backActionId": back, "searchBarPlaceholder": "Search history"});
    state["page"] = json!("history");
    Ok(shared::finish(view, state, "History", ui::node("List", props, sections)))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let sent = &payload["formValues"];
    if state["page"] == "form" && sent["pattern"].is_string() {
        shared::keep_values(state, sent, &FIELDS);
    }
    match verb.as_str() {
        "pattern" | "flags" | "text" => {
            if sent["value"].is_array() == (verb == "flags") && !sent["value"].is_null() {
                state["values"][&verb] = sent["value"].clone();
            }
        }
        "details" => {
            let reply = details(state).await?;
            // The result is useful even when the history cannot be written.
            let _ = save(ctx, &state["values"]).await;
            return Ok(reply);
        }
        "reference" => return Ok(reference(state)),
        "history" => return history(ctx, state).await,
        "save" => {
            if ui::text(&state["values"], "pattern").is_empty() {
                return Err("Enter an expression first".into());
            }
            search(&state["values"]).await?;
            save(ctx, &state["values"]).await?;
            return Ok(ui::toast("Saved to history", "", true));
        }
        "clear" => {
            let number = saved(ctx).await?.len();
            if number == 0 {
                return Ok(ui::toast("The history is already empty", "", true));
            }
            let body = format!("This deletes all saved expressions ({number}), pinned ones too.");
            if !shared::confirm(ctx, "Clear the history?", &body, "Clear").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, Vec::clear).await?;
            return Ok(ui::toast("History cleared", "", true));
        }
        "settings" => return shared::open_settings(ctx).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to the clipboard").await,
        "copy-part" => {
            shared::copy(ctx, data.as_str().unwrap_or_default()).await?;
            return Ok(shared::with_notice(form(state, true).await, "Copied to the clipboard", true));
        }
        "use" => {
            state["values"]["pattern"] = data["pattern"].clone();
            state["values"]["flags"] = data["flags"].clone();
            return Ok(form(state, true).await);
        }
        "pin" => {
            let change_pin = move |items: &mut Vec<Value>| {
                for item in items.iter_mut().filter(|item| same(item, &data)) {
                    item["isPinned"] = json!(data["isPinned"] != true);
                }
            };
            change(ctx, change_pin).await?;
            return history(ctx, state).await;
        }
        "delete" => {
            let raw = raw(ui::text(&data, "pattern"), &flags(&data["flags"]));
            if !shared::confirm(ctx, "Delete this expression?", &shared::short(&raw, 300), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |items| items.retain(|item| !same(item, &data))).await?;
            return history(ctx, state).await;
        }
        "back" => return Ok(form(state, true).await),
        _ => {}
    }
    match ui::text(state, "page") {
        "details" => details(state).await,
        "reference" => Ok(reference(state)),
        "history" => history(ctx, state).await,
        _ => Ok(form(state, false).await),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": {"pattern": FIRST_PATTERN, "flags": ["g"], "text": ""}});
            if payload["preferences"]["use-last-used-pattern"] == true {
                if let Some(last) = saved(ctx).await.unwrap_or_default().iter().max_by_key(|item| item["timestamp"].as_i64()) {
                    state["values"]["pattern"] = json!(ui::text(last, "pattern"));
                    state["values"]["flags"] = last["flags"].clone();
                }
            }
            Ok(form(state, true).await)
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(pattern: &str, flags: &str, text: &str) -> Vec<String> {
        find(pattern, flags, text).unwrap().into_iter().map(|range| text[range].to_owned()).collect()
    }

    #[test]
    fn flags_work_as_in_javascript() {
        let text = "Анна and Bob\nBen 👋 Привет";
        assert_eq!(hits(FIRST_PATTERN, "g", text), ["Bob", "Ben"]);
        assert_eq!(hits(FIRST_PATTERN, "", text), ["Bob"]);
        assert_eq!(hits(r"\p{Lu}\p{L}+", "gu", text), ["Анна", "Bob", "Ben", "Привет"]);
        assert_eq!(hits("^b.*", "gim", text), ["Ben 👋 Привет"]);
        assert_eq!(hits("Bob.Ben", "gs", text), ["Bob\nBen"]);
        assert_eq!(hits("a|b", "gy", "abcab"), ["a", "b"]);
        assert!(hits("b", "y", "ab").is_empty());
        assert_eq!(hits(r"(?<=\$)\d+(?!%)", "g", "$15 $7% 9"), ["15"]);
        assert_eq!(find("x*", "g", "ab").unwrap(), [0..0, 1..1, 2..2]);
        assert!(find("(", "g", "a").is_err() && find("[z-a]", "g", "a").is_err());
    }

    #[test]
    fn matches_are_marked() {
        let show = |text: &str, ranges: &[Range<usize>]| mark(text, ranges, |hit| format!("<{hit}>"), str::to_uppercase);
        assert_eq!(show("one two", &[0..3, 3..3, 4..7]), "<one> <two>");
        assert_eq!(show("éa", std::slice::from_ref(&(2..3))), "É<a>");
        assert_eq!(show("éa", &[1..2, 2..90]), "ÉA");
        assert_eq!(show("", &[]), "");
    }

    #[test]
    fn slashes_are_escaped_once() {
        assert_eq!(raw(r"a/b\/c[/]", "gi"), r"/a\/b\/c[/]/gi");
        assert_eq!(flags(&json!(["y", "g", "x"])), "gy");
    }

    #[test]
    fn the_history_has_no_doubles_and_keeps_pins() {
        let item = |pattern: &str, pinned: bool| json!({"pattern": pattern, "flags": ["g"], "isPinned": pinned});
        let mut items = vec![item("a", false), item("b", true)];
        remember(&mut items, item("b", false));
        assert_eq!(items, [item("b", true), item("a", false)]);
        for number in 0..150 {
            remember(&mut items, item(&number.to_string(), false));
        }
        assert_eq!(items.len(), HISTORY);
        assert!(items.contains(&item("b", true)) && !items.contains(&item("a", false)));
    }
}
