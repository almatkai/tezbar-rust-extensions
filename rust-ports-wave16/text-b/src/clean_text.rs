//! Clean Text: seven ways to tidy up text, one at a time or two saved combinations.
mod rules;

use crate::shared::{self, plural, setting, shortcut, strings, switched_on};
use rules::Options;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "clean-text";
const RECENT: usize = 4;
/// Previews are made from the start of the text, because all seven are drawn at once.
const SAMPLE: usize = 3000;
const NOTHING: &str = "There is no text to clean. Select or copy some text and try again.";
const ABBREVIATIONS: &str = "etc., p. ej., vs., e.g., i.e., cf., op. cit., et al., Ph.D., M.D., Dr., Mr., Mrs., Ms., Prof., Sr., Jr.";

/// Name, setting of the combinations and search words.
const MODIFICATIONS: [(&str, &str, &[&str]); 7] = [
    ("Normalize Whitespace", "normalizeWhitespace", &["double spaces", "extra spaces", "unify whitespace"]),
    ("Unify Quotes", "unifyQuotes", &["quotation marks", "smart quotes", "apostrophes"]),
    ("Remove Invisible Characters", "removeInvisibleCharacters", &["zero width", "non-printable", "hidden"]),
    ("Maintain Line Breaks", "maintainLineBreaks", &["LF", "CRLF", "newlines"]),
    ("Single Paragraph Mode", "singleParagraph", &["remove line breaks", "remove newlines", "join lines"]),
    ("Remove Numbering", "removeNumbering", &["bullets", "lists"]),
    ("Capitalize Sentences", "capitalizeSentences", &["upper case", "capital letters"]),
];

fn options(payload: &Value) -> Options {
    let space = match setting(payload, "defaultWhitespaceType") {
        "no-break-space" => "\u{a0}",
        "thin-space" => "\u{2009}",
        "custom" => Some(setting(payload, "customWhitespaceChar")).filter(|space| !space.is_empty()).unwrap_or(" "),
        _ => " ",
    };
    let abbreviations = Some(setting(payload, "abbreviationExceptions")).filter(|list| !list.trim().is_empty()).unwrap_or(ABBREVIATIONS);
    Options {
        quotes: setting(payload, "defaultQuoteType").to_owned(),
        space: ui::bounded(space, 64),
        crlf: match setting(payload, "defaultLineBreakFormat") {
            "CRLF" => true,
            "LF" => false,
            _ => cfg!(windows),
        },
        abbreviations: abbreviations.split(',').map(|short| short.trim().to_lowercase()).filter(|short| !short.is_empty()).take(200).collect(),
    }
}

fn modify(text: &str, name: &str, options: &Options) -> String {
    match name {
        "Normalize Whitespace" => rules::normalize_whitespace(text, options),
        "Unify Quotes" => rules::unify_quotes(text, options),
        "Remove Invisible Characters" => rules::remove_invisible(text, options),
        "Maintain Line Breaks" => rules::line_breaks(text, options),
        "Single Paragraph Mode" => rules::single_paragraph(text, options),
        "Remove Numbering" => rules::remove_numbering(text),
        "Capitalize Sentences" => rules::capitalize_sentences(text, options),
        _ => text.to_owned(),
    }
}

async fn read(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let text = shared::selection_or_clipboard(ctx, setting(payload, "source") != "clipboard").await?;
    if text.trim().is_empty() {
        return Err(NOTHING.into());
    }
    Ok(text)
}

// ---------------------------------------------------------------- Combinations

/// The modifications a combination does, in the order in which none undoes another.
fn steps(payload: &Value) -> Vec<&'static str> {
    let on = |name: &str| MODIFICATIONS.iter().any(|(title, key, _)| *title == name && switched_on(payload, key, false));
    let paragraph = on("Single Paragraph Mode");
    [
        "Remove Invisible Characters",
        // Joined lines are no longer a list, so its marks go first.
        "Remove Numbering",
        "Single Paragraph Mode",
        "Normalize Whitespace",
        "Maintain Line Breaks",
        "Unify Quotes",
        "Capitalize Sentences",
    ]
    .into_iter()
    .filter(|name| on(name) && !(paragraph && matches!(*name, "Normalize Whitespace" | "Maintain Line Breaks")))
    .collect()
}

async fn combination(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let steps = steps(payload);
    if steps.is_empty() {
        return Err("This combination does nothing yet. Switch on some modifications in the settings of this command.".into());
    }
    shared::step_aside(ctx).await?;
    let work = async {
        let (text, options, count) = (read(ctx, payload).await?, options(payload), steps.len());
        let clean = shared::compute(move || steps.iter().fold(text, |text, name| modify(&text, name, &options))).await?;
        let done = plural(count, "modification");
        if setting(payload, "action") == "copy" {
            shared::copy(ctx, &clean).await?;
            return Ok(sdk::no_view(&format!("Copied with {done}")));
        }
        shared::paste(ctx, &clean).await?;
        Ok(sdk::no_view(&format!("Pasted with {done}")))
    };
    let result = work.await;
    shared::back_on_error(ctx, result).await
}

// ---------------------------------------------------------------- List

fn preview(sample: &str, cut: bool) -> String {
    let mut text = shared::markdown_lines(&shared::shorten(sample, SAMPLE));
    if sample.trim().is_empty() {
        text = "*Nothing is left of the text.*".into();
    }
    if cut {
        text.push_str("\n\n---\n\n*Only the beginning is shown. The whole text is changed.*");
    }
    text
}

fn actions(view: &mut ui::View, name: &str, group: &str, paste_first: bool) -> Vec<String> {
    let mut ids = vec![view.action("Paste to Active App", "paste", name), view.action("Copy to Clipboard", "copy", name)];
    if !paste_first {
        ids.reverse();
    }
    let mut add = |title: &str, verb: &str, modifiers: &[&str], key: &str| {
        ids.push(view.action(title, verb, name));
        shortcut(view, modifiers, key);
    };
    if group == "Pinned" {
        add("Unpin", "unpin", &["cmd", "shift"], "p");
        add("Unpin All", "unpin-all", &["ctrl", "shift"], "x");
    } else {
        add("Pin", "pin", &["cmd", "shift"], "p");
    }
    if group == "Recent" {
        add("Remove from Recent", "forget", &["ctrl"], "x");
        add("Clear Recent", "forget-all", &["ctrl", "shift"], "x");
    }
    add("Refresh Text", "refresh", &["cmd"], "r");
    ids
}

fn list(state: &mut Value, payload: &Value) -> Value {
    let mut view = ui::View::default();
    let text = ui::text(state, "text");
    if text.is_empty() {
        let ids = [view.action("Refresh Text", "refresh", Value::Null)];
        let empty = ui::empty("List.EmptyView", "Nothing to clean", NOTHING, &ids);
        return view.finish(state, "Clean Text", ui::node("List", json!({}), vec![empty]));
    }
    let end = text.char_indices().nth(SAMPLE).map_or(text.len(), |(at, _)| at);
    let (options, sample, paste_first) = (options(payload), &text[..end], setting(payload, "action") != "copy");
    let (pinned, recent) = (strings(&state["saved"]["pinned"]), strings(&state["saved"]["recent"]));
    let find = |names: &[String]| names.iter().filter_map(|name| MODIFICATIONS.iter().find(|entry| entry.0 == name)).collect::<Vec<_>>();
    let known = |names: &[String], name: &str| names.iter().any(|other| other == name);
    let mut groups = [("Pinned", find(&pinned)), ("Recent", find(&recent)), ("All Modifications", MODIFICATIONS.iter().collect())];
    groups[1].1.retain(|entry| !known(&pinned, entry.0));
    groups[2].1.retain(|entry| !known(&pinned, entry.0) && !known(&recent, entry.0));
    let sections = groups.into_iter().filter(|(_, entries)| !entries.is_empty()).map(|(group, entries)| {
        let rows = entries.into_iter().map(|(name, _, words)| {
            let changed = modify(sample, name, &options);
            let ids = actions(&mut view, name, group, paste_first);
            let same = if changed == sample && end == text.len() { Some("no change") } else { None };
            let mut row = ui::list_item(name, name, "", same, ids);
            row["props"]["keywords"] = json!(words);
            row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": preview(&changed, end < text.len())}), vec![])]);
            row
        });
        ui::section(group, rows.collect())
    });
    let sections = sections.collect();
    let root = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search modifications"});
    view.finish(state, "Clean Text", ui::node("List", root, sections))
}

/// Pins, unpins or forgets a modification, or notes that it was `used`. Changes the saved lists
/// and what this session knows of them.
async fn save(ctx: &ExtensionContext, state: &mut Value, verb: &str, name: &str) -> Result<(), String> {
    let (verb, name) = (verb.to_owned(), name.to_owned());
    sdk::update_store(ctx, STORE, move |store| {
        let (mut pinned, mut recent) = (strings(&store["pinned"]), strings(&store["recent"]));
        let list = if verb.contains("pin") { &mut pinned } else { &mut recent };
        list.retain(|other| *other != name && !verb.ends_with("-all"));
        if matches!(verb.as_str(), "pin" | "used") {
            list.insert(0, name);
        }
        recent.truncate(RECENT + pinned.len());
        *store = json!({"pinned": pinned, "recent": recent});
        Ok(())
    })
    .await?;
    state["saved"] = sdk::read_store(ctx, STORE).await?;
    Ok(())
}

/// Reads the text again. Tezbar steps aside for a moment if the selection is wanted.
async fn reload(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), String> {
    shared::step_aside(ctx).await?;
    let text = read(ctx, payload).await;
    shared::come_back(ctx).await;
    state["text"] = json!(text?);
    Ok(())
}

async fn apply(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, name: &str) -> CoreResult {
    let (text, options, title) = (ui::text(state, "text").to_owned(), options(payload), name.to_owned());
    let clean = shared::compute(move || modify(&text, &title, &options)).await?;
    // Hidden before the paste, so that the text reaches the app behind.
    shared::step_aside(ctx).await?;
    let sent = if verb == "paste" { shared::paste(ctx, &clean).await } else { shared::copy(ctx, &clean).await };
    shared::back_on_error(ctx, sent).await?;
    let _ = save(ctx, state, "used", name).await;
    if switched_on(payload, "popToRoot", false) {
        ctx.pop_to_root(true).await?;
    }
    let done = if verb == "paste" { "Pasted" } else { "Copied" };
    Ok(shared::with_notice(list(state, payload), &format!("{done}: {name}"), true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "clean-text" {
        return if op == shared::RUN { combination(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    if op == shared::RUN {
        state["saved"] = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        // Without text the list explains what to do, and Refresh tries again.
        let problem = reload(ctx, payload, state).await.err().filter(|reason| reason != NOTHING);
        let view = list(state, payload);
        return Ok(match problem {
            Some(reason) => shared::with_notice(view, &reason, false),
            None => view,
        });
    }
    if op != shared::ACTION {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(list(state, payload)) };
    let name = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "paste" | "copy" => return apply(ctx, payload, state, &verb, name).await,
        "refresh" => reload(ctx, payload, state).await?,
        "pin" | "unpin" | "unpin-all" | "forget" | "forget-all" => save(ctx, state, &verb, name).await?,
        _ => {}
    }
    Ok(list(state, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations_keep_a_safe_order() {
        let all: Value = MODIFICATIONS.iter().map(|(_, key, _)| ((*key).to_owned(), json!(true))).collect::<serde_json::Map<_, _>>().into();
        let steps = steps(&json!({"preferences": all}));
        assert_eq!(steps, ["Remove Invisible Characters", "Remove Numbering", "Single Paragraph Mode", "Unify Quotes", "Capitalize Sentences"]);
        assert!(super::steps(&json!({"preferences": {}})).is_empty());
        let options = options(&json!({"preferences": {"defaultLineBreakFormat": "LF"}}));
        let clean = steps.iter().fold("1. «раз»\u{200b}\n2. два".to_owned(), |text, name| modify(&text, name, &options));
        assert_eq!(clean, "\"Раз\" два\n");
    }

    #[test]
    fn settings_choose_the_characters() {
        let set = |preferences: Value| options(&json!({"preferences": preferences}));
        assert_eq!(set(json!({"defaultWhitespaceType": "custom", "customWhitespaceChar": "_"})).space, "_");
        assert_eq!(set(json!({"defaultWhitespaceType": "custom", "customWhitespaceChar": ""})).space, " ");
        assert_eq!(set(json!({"abbreviationExceptions": " Т.е. ,, Mr."})).abbreviations, ["т.е.", "mr."]);
        assert!(set(json!({"abbreviationExceptions": " "})).abbreviations.len() > 10);
        assert!(set(json!({"defaultLineBreakFormat": "CRLF"})).crlf);
    }
}
