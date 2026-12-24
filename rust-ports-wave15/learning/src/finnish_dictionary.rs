//! Finnish Dictionary: the RedFox dictionary for Finnish, English and forty other languages.
use crate::shared::{self, array, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const STORE: &str = "finnish-dictionary";
const API: &str = "https://api.redfoxsanakirja.fi/redfox-api/api/basic";
const REMEMBERED: usize = 10;
const LANGUAGES: [(&str, &str); 42] = [
    ("afr", "Afrikaans"), ("ara", "Arabic"), ("bul", "Bulgarian"), ("cmn", "Chinese"), ("hrv", "Croatian"),
    ("ces", "Czech"), ("dan", "Danish"), ("nld", "Dutch"), ("eng", "English"), ("est", "Estonian"),
    ("fin", "Finnish"), ("fra", "French"), ("deu", "German"), ("ell", "Greek"), ("heb", "Hebrew"),
    ("hin", "Hindi"), ("hun", "Hungarian"), ("isl", "Icelandic"), ("ind", "Indonesian"), ("ita", "Italian"),
    ("jpn", "Japanese"), ("kor", "Korean"), ("lav", "Latvian"), ("lit", "Lithuanian"), ("zlm", "Malay"),
    ("nan", "Min Nan"), ("nor", "Norwegian"), ("fas", "Persian"), ("pol", "Polish"), ("por", "Portuguese"),
    ("ron", "Romanian"), ("rus", "Russian"), ("srp", "Serbian"), ("slk", "Slovak"), ("slv", "Slovene"),
    ("spa", "Spanish"), ("swe", "Swedish"), ("tha", "Thai"), ("tur", "Turkish"), ("ukr", "Ukrainian"),
    ("urd", "Urdu"), ("vie", "Vietnamese"),
];

fn language(code: &str) -> &str {
    LANGUAGES.iter().find(|(known, _)| *known == code).map_or(code, |(_, name)| name)
}

/// Wiki text as plain text: links become their label, and links to categories disappear.
fn plain(raw: &str) -> String {
    const HIDDEN: [&str; 6] = ["category", "luokka", "kategoria", "file", "image", "tiedosto"];
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find("[[") {
        let Some(length) = rest[start..].find("]]") else { break };
        out.push_str(&rest[..start]);
        let link = &rest[start + 2..start + length];
        let (target, label) = link.split_once('|').unwrap_or((link, link));
        let hidden = target.split_once(':').is_some_and(|(space, _)| HIDDEN.contains(&space.trim().to_lowercase().as_str()));
        if !hidden {
            out.push_str(label.trim_start_matches(':'));
        }
        rest = &rest[start + length + 2..];
    }
    out.push_str(rest);
    // Tags such as <strike> or <i>. A lone "<" is text.
    let mut text = String::new();
    let mut rest = out.as_str();
    while let Some(start) = rest.find('<') {
        let tag = rest[start + 1..].find('>').filter(|end| {
            let name = rest[start + 1..start + 1 + end].trim_start_matches('/');
            *end <= 60 && name.starts_with(|c: char| c.is_ascii_alphabetic())
        });
        text.push_str(&rest[..start]);
        match tag {
            Some(end) => rest = &rest[start + end + 2..],
            None => {
                text.push('<');
                rest = &rest[start + 1..];
            }
        }
    }
    text.push_str(rest);
    ui::clean_line(&text.replace("'''", "").replace("''", ""), 2000)
}

fn groups(out: &mut String, title: &str, part: &Value) {
    let mut found = String::new();
    for group in list(&part["entryGroups"]).iter().take(20) {
        let entries = list(&group["entries"]).iter().take(40).filter_map(|entry| {
            let text = plain(ui::text(entry, "text"));
            let context = plain(ui::text(entry, "context"));
            let context = if context.is_empty() || context == "null" { String::new() } else { format!(" ({context})") };
            (!text.is_empty()).then(|| format!("- {}\n", ui::escape_markdown(&format!("{text}{context}"))))
        });
        let entries: String = entries.collect();
        if entries.is_empty() {
            continue;
        }
        // The service spells this key wrong and may send the word "null".
        let kind = plain(ui::text(group, "gategory"));
        if !kind.is_empty() && kind != "null" {
            found.push_str(&format!("\n### {}\n", ui::escape_markdown(&kind)));
        }
        found.push_str(&format!("\n{entries}"));
    }
    if !found.is_empty() {
        out.push_str(&format!("\n## {title}\n{found}"));
    }
}

/// The page of a word, or nothing when the dictionary knows nothing about it.
fn definition(word: &str, reply: &Value) -> Option<String> {
    let mut out = String::new();
    groups(&mut out, "Translations", &reply["translations"]);
    groups(&mut out, "Definitions", &reply["definitions"]);
    groups(&mut out, "Definitions in the other language", &reply["definitionsInDestLanguage"]);
    let examples: String = list(&reply["subtitleResult"]["resultList"])
        .iter()
        .map(|line| (plain(ui::text(line, "subtitle1")), plain(ui::text(line, "subtitle2"))))
        .filter(|(first, second)| !first.is_empty() && !second.is_empty())
        .take(10)
        .map(|(first, second)| format!("\n- {}\n\n  *{}*\n", ui::escape_markdown(&first), ui::escape_markdown(&second)))
        .collect();
    if !examples.is_empty() {
        out.push_str(&format!("\n## Examples from subtitles\n{examples}"));
    }
    (!out.is_empty()).then(|| ui::bounded(&format!("# {}\n{out}", ui::escape_markdown(word)), 30_000))
}

async fn fetch(from: &str, to: &str, word: &str) -> Result<Value, String> {
    web::Request::get(format!("{API}/query/{from}/{to}/{}", sdk::encode_component(word))).json().await
}

/// Words that start like the typed text. Words the service completes nothing for are looked up directly.
async fn search(from: &str, to: &str, query: &str) -> Result<Vec<String>, String> {
    let reply = web::Request::get(format!("{API}/autocomplete/{from}/{}", sdk::encode_component(query))).json().await?;
    let mut words: Vec<String> = vec![];
    for word in list(&reply).iter().filter_map(Value::as_str).map(|word| ui::clean_line(word, 300)) {
        if !word.is_empty() && !words.contains(&word) && words.len() < 30 {
            words.push(word);
        }
    }
    if words.is_empty() && definition(query, &fetch(from, to, query).await?).is_some() {
        words.push(query.to_owned());
    }
    Ok(words)
}

fn pair(state: &Value) -> (String, String) {
    (ui::text(state, "from").to_owned(), ui::text(state, "to").to_owned())
}

async fn load(state: &mut Value, word: &str) -> Result<(), String> {
    if state["pages"][word].is_string() {
        return Ok(());
    }
    let (from, to) = pair(state);
    let page = definition(word, &fetch(&from, &to, word).await?);
    let missing = || format!("# {}\n\nThe dictionary has no entry for this word in {}.", ui::escape_markdown(word), language(&to));
    if !state["pages"].is_object() {
        state["pages"] = json!({});
    }
    state["pages"][word] = json!(page.unwrap_or_else(missing));
    Ok(())
}

async fn remember(ctx: &ExtensionContext, state: &Value, word: &str, keep: bool) -> Result<(), String> {
    let ((from, to), word) = (pair(state), word.to_owned());
    shared::change(ctx, STORE, move |data| {
        if !data["recent"].is_object() {
            data["recent"] = json!({});
        }
        let recent = array(&mut data["recent"], &format!("{from}-{to}"));
        recent.retain(|old| *old != word);
        if keep {
            recent.insert(0, json!(word));
            recent.truncate(REMEMBERED);
        }
        Ok(())
    })
    .await
}

fn languages_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let from = ui::text(state, "from").to_owned();
    let rows = LANGUAGES.iter().filter(|(code, name)| *code != from && shared::contains(name, &query)).map(|(code, name)| {
        let choose = view.action(if from.is_empty() { "Translate from This Language" } else { "Translate to This Language" }, "language", *code);
        ui::list_item(code, name, "", None, vec![choose])
    });
    let rows: Vec<_> = rows.collect();
    let title = if from.is_empty() { "Translate from".to_owned() } else { format!("Translate from {} to", language(&from)) };
    let rows = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No such language", "Type its English name.", &[])]
    } else {
        vec![ui::section(&title, rows)]
    };
    let mut root = shared::search_list(&query, "Search languages", rows);
    if !from.is_empty() {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    shared::finish(view, state, &title, root)
}

async fn words_view(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let (from, to) = pair(state);
    let query = ui::text(state, "query").to_owned();
    let recent = query.is_empty();
    let words = if recent {
        sdk::read_store(ctx, STORE).await?["recent"][format!("{from}-{to}")].clone()
    } else {
        state["words"].clone()
    };
    let mut rows = vec![];
    for (index, word) in list(&words).iter().filter_map(Value::as_str).enumerate() {
        let page = state["pages"][word].as_str();
        let show = view.action("Show Definition", "show", word);
        let copy = view.action("Copy Word", "copy", word);
        let open = view.action("Open in RedFox", "open", word);
        shared::shortcut(&mut view, &open, false, "o");
        let mut actions = if page.is_some() { vec![copy, open] } else { vec![show, copy, open] };
        if recent {
            let forget = view.action("Remove from Recent", "forget", word);
            shared::shortcut(&mut view, &forget, false, "d");
            actions.push(forget);
        }
        let hint = "Press Enter to load the definition.";
        let mut row = ui::list_item(&format!("word-{index}"), word, "", None, actions);
        row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": page.unwrap_or(hint)}), vec![])]);
        rows.push(row);
    }
    let title = format!("{} to {}", language(&from), language(&to));
    let found = !rows.is_empty();
    let body = if found {
        ui::section(if recent { "Recent" } else { "Words" }, rows)
    } else if let Some(error) = state["error"].as_str() {
        let retry = view.action("Try Again", "retry", Value::Null);
        ui::empty("List.EmptyView", "The dictionary could not be searched", error, &[retry])
    } else if recent {
        ui::empty("List.EmptyView", &title, &format!("Type a word in {}.", language(&from)), &[])
    } else {
        ui::empty("List.EmptyView", "No words found", "Check the spelling.", &[])
    };
    let mut root = shared::search_list(&query, &format!("Type a word in {}", language(&from)), vec![body]);
    root["props"]["isShowingDetail"] = json!(found);
    if command == "general-lookup" {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    Ok(shared::finish(view, state, &title, root))
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    if ui::text(state, "to").is_empty() {
        return Ok(languages_view(state));
    }
    words_view(ctx, command, state).await
}

/// Searches for the typed word and loads the first result.
async fn find(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let (from, to) = pair(state);
    let query = ui::text(state, "query").to_owned();
    state["words"] = json!([]);
    state["pages"] = json!({});
    state["error"] = Value::Null;
    if query.is_empty() || to.is_empty() {
        return Ok(());
    }
    let words = match search(&from, &to, &query).await {
        Ok(words) => words,
        Err(error) => {
            state["error"] = json!(error);
            return Ok(());
        }
    };
    if let Some(first) = words.first() {
        // Without the first page the list still works; Show Definition reports the problem.
        let loaded = load(state, first).await.is_ok();
        if loaded && first.to_lowercase() == query.to_lowercase() {
            remember(ctx, state, first, true).await?;
        }
    }
    state["words"] = json!(words);
    Ok(())
}

/// Starts the next screen. An extension cannot clear the search field, so text that was typed
/// on the last screen is kept aside and ignored.
fn turn(state: &mut Value) {
    state["stale"] = state["typed"].clone();
    state["query"] = json!("");
    state["words"] = json!([]);
    state["pages"] = json!({});
    state["error"] = Value::Null;
}

/// What was typed on this screen when the field still starts with text of the last one.
fn fresh<'a>(typed: &'a str, stale: &str) -> Option<&'a str> {
    if stale.is_empty() { None } else { typed.strip_prefix(stale) }
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let word = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "show" => {
            load(state, &word).await?;
            remember(ctx, state, &word, true).await?;
        }
        "copy" => {
            remember(ctx, state, &word, true).await?;
            return ui::copy_text(ctx, &word, "Word copied").await;
        }
        "open" => {
            remember(ctx, state, &word, true).await?;
            let (from, to) = pair(state);
            let url = format!("https://redfoxsanakirja.fi/fi/sanakirja/-/s/{from}/{to}/{}", sdk::encode_component(&word));
            return ui::open_url(ctx, &url).await;
        }
        "forget" => remember(ctx, state, &word, false).await?,
        "retry" => find(ctx, state).await?,
        "language" => {
            let key = if ui::text(state, "from").is_empty() { "from" } else { "to" };
            state[key] = data;
            turn(state);
        }
        "back" => {
            let key = if ui::text(state, "to").is_empty() { "from" } else { "to" };
            state[key] = json!("");
            turn(state);
        }
        _ => {}
    }
    show(ctx, command, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let (from, to) = match command {
                "fe" => ("fin", "eng"),
                "ef" => ("eng", "fin"),
                _ => ("", ""),
            };
            let typed = ui::clean_line(ui::text(payload, "searchText"), 300);
            *state = json!({"from": from, "to": to, "query": typed, "typed": typed});
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            let typed = ui::clean_line(ui::text(payload, "searchText"), 300);
            let query = fresh(&typed, ui::text(state, "stale")).map(|text| text.trim().to_owned());
            if query.is_none() {
                state["stale"] = json!("");
            }
            state["query"] = json!(query.unwrap_or_else(|| typed.clone()));
            state["typed"] = json!(typed);
        }
        ACT => return act(ctx, command, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    find(ctx, state).await?;
    show(ctx, command, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_text_becomes_plain_text() {
        for (raw, text) in [
            ("[[talo|taloa]] tai [[koti]]", "taloa tai koti"),
            ("asunto [[Luokka:Suomen kielen substantiivit]][[category:x|y]]", "asunto"),
            ("''vanha'' '''rakennus''' <strike>x</strike> 3 < 4 > 2", "vanha rakennus x 3 < 4 > 2"),
            ("[[broken", "[[broken"),
            ("дом 😀", "дом 😀"),
            ("", ""),
        ] {
            assert_eq!(plain(raw), text, "{raw}");
        }
        assert!(plain(&"[[a|b]]<i>".repeat(20_000)).len() <= 2000);
    }

    #[test]
    fn a_page_has_every_part_and_no_live_markdown() {
        let part = |text: &str, kind: &str| json!({"entryGroups": [{"gategory": kind, "entries": [{"text": text, "context": "law"}, {"text": ""}]}]});
        let reply = json!({
            "translations": part("house", "noun"),
            "definitions": part("[x](https://evil.example)", "null"),
            "subtitleResult": {"resultList": [{"subtitle1": "Talo palaa.", "subtitle2": "The house is on fire."}, {"subtitle1": "x"}]},
        });
        let page = definition("talo", &reply).unwrap();
        for line in ["# talo", "## Translations", "### noun", "- house \\(law\\)", "- Talo palaa\\."] {
            assert!(page.contains(line), "{line}: {page}");
        }
        assert!(!page.contains("null") && !page.contains("[x](") && !page.contains("other language"), "{page}");
        assert_eq!(definition("x", &json!({"translations": {"empty": true, "entryGroups": []}})), None);
    }

    #[test]
    fn text_of_the_last_screen_is_ignored() {
        assert_eq!(fresh("finswe", "fin"), Some("swe"));
        assert_eq!(fresh("fin", "fin"), Some(""));
        assert_eq!(fresh("fi", "fin"), None);
        assert_eq!(fresh("talo", ""), None);
    }

    #[test]
    fn languages_are_unique() {
        let mut codes: Vec<_> = LANGUAGES.iter().map(|(code, _)| code).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), 42);
        assert_eq!((language("ell"), language("xyz")), ("Greek", "xyz"));
    }
}
