//! Oxford Collocation Dictionary: which words go together, from freecollocation.com.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use scraper::{ElementRef, Html, Selector};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const SITE: &str = "https://m.freecollocation.com/browse";
/// Pages kept while the command is open, so that going back to a word is instant.
const KEPT: usize = 20;

fn page_url(word: &str) -> String {
    format!("{SITE}/{}", sdk::encode_component(word))
}

fn text(element: ElementRef) -> String {
    ui::clean_line(&element.text().collect::<String>(), 1000)
}

fn kind(raw: &str) -> &str {
    match raw {
        "ADJ." => "Adjective",
        "PREP." => "Preposition",
        "ADV." => "Adverb",
        "PHRASES" => "Phrases",
        "QUANT." => "Quantity",
        other => other,
    }
}

/// One group per kind of collocation: word class, definition and the words themselves.
fn groups(html: &str) -> Result<Vec<Value>, String> {
    let select = |css: &str| Selector::parse(css).map_err(|_| "The page could not be read".to_owned());
    let (item, line, class) = (select(".item")?, select("p")?, select("i")?);
    let (definition, heading, bold) = (select("tt")?, select("u")?, select("b")?);
    let page = Html::parse_document(html);
    let mut found = vec![];
    for item in page.select(&item).take(20) {
        let mut lines = item.select(&line).peekable();
        let class = lines.peek().and_then(|first| first.select(&class).next()).map(text).unwrap_or_default();
        let mut meaning = String::new();
        for line in lines {
            if let Some(found) = line.select(&definition).next() {
                meaning = text(found);
            }
            let first = line.children().find_map(ElementRef::wrap);
            let Some(heading) = first.filter(|element| heading.matches(element)) else { continue };
            let words: Vec<_> = line
                .select(&bold)
                .flat_map(|part| text(part).split([',', '|']).map(|word| word.trim().to_owned()).collect::<Vec<_>>())
                .filter(|word| !word.is_empty())
                .take(400)
                .collect();
            if !words.is_empty() {
                found.push(json!({"class": class, "kind": kind(&text(heading)), "definition": meaning, "words": words}));
            }
        }
    }
    Ok(found)
}

async fn find(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["error"] = Value::Null;
    if query.is_empty() || state["pages"][&query].is_array() {
        return;
    }
    let reply = match web::Request::get(page_url(&query)).follow().send().await {
        // A word the dictionary does not have is an answer, not a failure.
        Ok(reply) if reply.status == 404 => Ok(vec![]),
        Ok(reply) => reply.success().and_then(|reply| groups(&reply.text())),
        Err(error) => Err(error),
    };
    match reply {
        Ok(found) => {
            if state["pages"].as_object().is_none_or(|pages| pages.len() >= KEPT) {
                state["pages"] = json!({});
            }
            state["pages"][&query] = json!(found);
        }
        Err(error) => state["error"] = json!(error),
    }
}

fn words_view(state: &mut Value, group: &Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let words = list(&group["words"]).iter().filter_map(Value::as_str).filter(|word| shared::contains(word, &query));
    let rows: Vec<_> = words
        .enumerate()
        .map(|(index, word)| {
            let actions = vec![view.action("Copy to Clipboard", "copy", word), view.action("Paste", "paste", word)];
            ui::list_item(&format!("c-{index}"), &shared::capitalize(word), "", None, actions)
        })
        .collect();
    let body = if rows.is_empty() { shared::empty("No collocation matches", "Try another word.", &[]) } else { ui::section(ui::text(group, "kind"), rows) };
    let mut root = shared::search_list(&query, "Filter collocations", vec![body]);
    shared::back(&mut view, &mut root);
    shared::finish(view, state, &format!("{}: {}", ui::text(state, "word").to_owned(), ui::text(group, "kind")), root)
}

fn show(state: &mut Value) -> Value {
    if state["group"].is_object() {
        let group = state["group"].clone();
        return words_view(state, &group);
    }
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (index, group) in list(&state["pages"][&query]).iter().enumerate() {
        let class = shared::capitalize(ui::text(group, "class"));
        let words = list(&group["words"]);
        let list_all = view.action("View Collocations as List", "list", index);
        let open = view.action("Open in Browser", "open", page_url(&query));
        shared::shortcut(&mut view, &open, false, "o");
        let mut row = ui::list_item(&format!("g-{index}"), ui::text(group, "kind"), "", Some(&words.len().to_string()), vec![list_all, open]);
        let mut facts = vec![shared::label("List.Item.Detail", "Type", &class)];
        let meaning = ui::text(group, "definition");
        if !meaning.is_empty() {
            facts.push(shared::label("List.Item.Detail", "Definition", meaning));
        }
        facts.push(ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]));
        facts.push(shared::tags("List.Item.Detail", "Collocations", words.iter().filter_map(Value::as_str)));
        shared::with_facts(&mut row, facts);
        match sections.last_mut().filter(|(title, _)| *title == class) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((class, vec![row])),
        }
    }
    let found = !sections.is_empty();
    let body = if let Some(error) = state["error"].as_str() {
        vec![shared::trouble(&mut view, "The dictionary could not be opened", error)]
    } else if found {
        sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
    } else if query.is_empty() {
        vec![shared::empty("Type to begin search", "Enter one English word, such as \"house\".", &[])]
    } else {
        vec![shared::empty("No collocations found", "The dictionary lists English nouns, verbs and adjectives in their basic form.", &[])]
    };
    let mut root = shared::search_list(&query, "Search for a word", body);
    root["props"]["isShowingDetail"] = json!(found);
    shared::finish(view, state, "Oxford Collocation Dictionary", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN if command == "search-selected-word" => {
            let selected = ui::clean_line(&shared::selection(ctx).await, 200);
            if selected.is_empty() {
                return Err("No text is selected. Select a word in another app first.".into());
            }
            let word = selected.to_lowercase();
            *state = json!({"query": word, "typed": word});
        }
        RUN => {
            *state = json!({});
            shared::typed(payload, state, 200);
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            shared::typed(payload, state, 200);
            if state["group"].is_object() {
                return Ok(show(state));
            }
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::basic(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "list" => {
                    let word = ui::text(state, "query").to_owned();
                    let index = data.as_u64().unwrap_or(u64::MAX) as usize;
                    state["group"] = state["pages"][&word][index].clone();
                    state["word"] = json!(word);
                    shared::turn(state);
                }
                "back" => {
                    state["group"] = Value::Null;
                    shared::turn(state);
                    state["query"] = state["word"].clone();
                }
                "retry" => find(state).await,
                _ => {}
            }
            return Ok(show(state));
        }
        _ => return Ok(sdk::unchanged()),
    }
    find(state).await;
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<DIV class=\"item\"><P class=\"word\"><B>tree </B><I>noun </I></P>\
        <P><SUP>1</SUP><TT> tall plant </TT></P>\
        <P><U> ADJ. </U><B> big, tall | \u{e9}lanc\u{e9} </B><I>a big tree </I><B>| , </B></P>\
        <P> <U>TREE + NOUN</U><B>trunk</B></P><P><U>PHRASES</U></P><P><I>note</I><U>ADV.</U><B>no</B></P></DIV>";

    #[test]
    fn groups_have_a_class_a_definition_and_words() {
        assert_eq!(groups(PAGE).unwrap(), [
            json!({"class": "noun", "kind": "Adjective", "definition": "tall plant", "words": ["big", "tall", "élancé"]}),
            json!({"class": "noun", "kind": "TREE + NOUN", "definition": "tall plant", "words": ["trunk"]}),
        ]);
        for page in ["", "<div class=item>", "дом 😀", &"<p><u>".repeat(5000)] {
            assert!(groups(page).unwrap().is_empty());
        }
    }

    #[test]
    fn a_word_cannot_change_the_address() {
        assert_eq!(page_url("../x?y#ж"), format!("{SITE}/..%2Fx%3Fy%23%D0%B6"));
    }
}
