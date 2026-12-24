//! Simple Dictionary: definitions from the Free Dictionary API, with history and favorites.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://freedictionaryapi.com/api/v1/entries";
const STORE: &str = "library";
const HISTORY_LIMIT: usize = 50;
const ROWS: usize = 250;

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

fn words(value: &Value) -> Vec<&str> {
    list(value).iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).collect()
}

/// The definition with everything that belongs to it, nested senses indented below it.
fn sense_markdown(sense: &Value, depth: usize) -> String {
    let pad = "  ".repeat(depth);
    let line = |label: &str, text: &str| {
        format!("{pad}- **{label}:** {}\n", ui::escape_markdown(&ui::clean_line(text, 2000)))
    };
    let mut out = String::new();
    for example in words(&sense["examples"]) {
        out.push_str(&line("Example", example));
    }
    for quote in list(&sense["quotes"]) {
        let (text, source) = (ui::text(quote, "text"), ui::text(quote, "reference"));
        out.push_str(&line("Quote", &if source.is_empty() { text.to_owned() } else { format!("{text} ({source})") }));
    }
    for (label, key) in [("Synonyms", "synonyms"), ("Antonyms", "antonyms")] {
        let found = words(&sense[key]);
        if !found.is_empty() {
            out.push_str(&line(label, &found.join(", ")));
        }
    }
    if depth < 6 {
        for inner in list(&sense["subsenses"]) {
            let text = ui::escape_markdown(&ui::clean_line(ui::text(inner, "definition"), 2000));
            out.push_str(&format!("{pad}- {text}\n{}", sense_markdown(inner, depth + 1)));
        }
    }
    out
}

fn pronunciations(entry: &Value) -> String {
    let mut out = String::new();
    for item in list(&entry["pronunciations"]).iter().take(40) {
        let place = words(&item["tags"]).join(", ");
        out.push_str(&format!(
            "- {} {}{}\n",
            ui::escape_markdown(ui::text(item, "text")),
            ui::escape_markdown(ui::text(item, "type")).to_uppercase(),
            if place.is_empty() { String::new() } else { format!(": {}", ui::escape_markdown(&place)) },
        ));
    }
    if out.is_empty() { out } else { format!("\n### Pronunciation\n\n{out}") }
}

/// Word forms. A conjugated form carries mood and tense tags; those become a heading and the
/// rest (person, number) stays with the form, which turns a long table into short groups.
fn forms(entry: &Value) -> String {
    const NOT_FORMS: [&str; 3] = ["inflection-template", "table-tags", "class"];
    const MOODS: [&str; 5] = ["indicative", "subjunctive-i", "subjunctive-ii", "subjunctive", "imperative"];
    const TENSES: [&str; 12] = [
        "present", "imperfect", "preterite", "past", "future", "future-i", "future-ii", "conditional", "perfect",
        "pluperfect", "future-perfect", "conditional-perfect",
    ];
    let mut groups: Vec<(String, Vec<String>)> = vec![];
    for form in list(&entry["forms"]).iter().take(2000) {
        let tags = words(&form["tags"]);
        let word = ui::clean_line(ui::text(form, "word"), 200);
        if word.is_empty() || tags.iter().any(|t| NOT_FORMS.contains(t)) {
            continue;
        }
        let (mut heading, rest): (Vec<&str>, Vec<&str>) =
            tags.iter().partition(|t| MOODS.contains(t) || TENSES.contains(t));
        // The order of the tags must not split one tense into two groups.
        heading.sort_by_key(|t| (!MOODS.contains(t), *t));
        let heading = capitalized(&heading.join(", "));
        let line = match rest.is_empty() {
            true => format!("- {}\n", ui::escape_markdown(&word)),
            false => format!("- {} ({})\n", ui::escape_markdown(&word), ui::escape_markdown(&rest.join(", "))),
        };
        let at = groups.iter().position(|(name, _)| *name == heading).unwrap_or_else(|| {
            groups.push((heading, vec![]));
            groups.len() - 1
        });
        if !groups[at].1.contains(&line) {
            groups[at].1.push(line);
        }
    }
    if groups.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n### Forms\n");
    for (name, lines) in groups {
        if !name.is_empty() {
            out.push_str(&format!("\n#### {}\n", ui::escape_markdown(&name)));
        }
        out.push('\n');
        out.push_str(&lines.concat());
    }
    out
}

struct Sense {
    part: String,
    /// Position inside its part of speech. Favorites refer to it.
    index: usize,
    definition: String,
    markdown: String,
}

fn senses(data: &Value) -> Vec<Sense> {
    let mut out: Vec<Sense> = vec![];
    let mut counts: Vec<(String, usize)> = vec![];
    let total: usize = list(&data["entries"]).iter().map(|e| list(&e["senses"]).len()).sum();
    // Every row carries its own details and the app refuses views over 2 MB.
    let budget = 1_000_000 / total.clamp(60, ROWS);
    for entry in list(&data["entries"]) {
        let part = ui::clean_line(ui::text(entry, "partOfSpeech"), 100);
        let extra = pronunciations(entry) + &forms(entry);
        let at = counts.iter().position(|(name, _)| *name == part).unwrap_or_else(|| {
            counts.push((part.clone(), 0));
            counts.len() - 1
        });
        for sense in list(&entry["senses"]) {
            let definition = ui::clean_line(ui::text(sense, "definition"), 2000);
            let markdown = format!(
                "# {}\n\n*{}*\n\n{}\n\n{}{extra}",
                ui::escape_markdown(&ui::clean_line(ui::text(data, "word"), 400)),
                ui::escape_markdown(&part),
                ui::escape_markdown(&definition),
                sense_markdown(sense, 0),
            );
            out.push(Sense { part: part.clone(), index: counts[at].1, definition, markdown: ui::bounded(&markdown, budget) });
            counts[at].1 += 1;
        }
    }
    // Keeps the first appearance order of the parts of speech, but puts equal parts together.
    out.sort_by_key(|s| (counts.iter().position(|(name, _)| *name == s.part), s.index));
    out.truncate(ROWS);
    out
}

fn language_name(entry: &Value) -> String {
    let name = ui::text(&list(&entry["data"]["entries"]).first().unwrap_or(&Value::Null)["language"], "name");
    if name.is_empty() { ui::text(entry, "code").to_owned() } else { name.to_lowercase() }
}

fn same_favorite(a: &Value, b: &Value) -> bool {
    ["language", "word", "entry", "partOfSpeech"].iter().all(|key| a[key] == b[key])
}

async fn load(ctx: &ExtensionContext, state: &mut Value, word: &str, code: &str) {
    let url = format!("{API}/{}/{}", sdk::encode_component(code), sdk::encode_component(word));
    let result = async {
        let reply = web::Request::get(url).send().await?;
        if reply.status == 404 {
            return Ok(json!({"word": word, "entries": []}));
        }
        let data = reply.success()?.json()?;
        if data["entries"].is_array() { Ok(data) } else { Err("The dictionary answered in an unknown format".to_owned()) }
    }
    .await;
    state["screen"] = json!("entry");
    state["filter"] = json!("");
    state["entry"] = match result {
        Ok(data) => json!({"word": word, "code": code, "data": data}),
        Err(error) => json!({"word": word, "code": code, "error": error}),
    };
    if list(&state["entry"]["data"]["entries"]).is_empty() {
        return;
    }
    let item = json!({
        "language": language_name(&state["entry"]),
        "languageCode": code,
        "word": word,
        "epoch": Utc::now().timestamp_millis(),
    });
    let saved = sdk::update_store(ctx, STORE, move |store| {
        let mut history = list(&store["history"]).to_vec();
        history.retain(|h| h["language"] != item["language"] || h["word"] != item["word"]);
        history.insert(0, item);
        history.truncate(HISTORY_LIMIT);
        store["history"] = json!(history);
        Ok(())
    })
    .await;
    if saved.is_err() {
        state["entry"]["notice"] = json!("The word could not be saved to your history");
    }
}

async fn entry_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let entry = state["entry"].clone();
    let (word, language) = (ui::text(&entry, "word"), language_name(&entry));
    let mut view = ui::View::default();
    let back = (state["origin"] == "history").then(|| view.callback("back", Value::Null));
    let mut rows = vec![];
    if let Some(error) = entry["error"].as_str() {
        let actions = [view.action("Refresh", "reload", Value::Null)];
        rows.push(ui::empty("List.EmptyView", "Could not look up the word", error, &actions));
    }
    let favorites = sdk::read_store(ctx, STORE).await?["favorites"].take();
    let filter = ui::text(state, "filter").trim().to_lowercase();
    let url = ui::text(&entry["data"]["source"], "url").replace(' ', "%20");
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for sense in senses(&entry["data"]) {
        if !sense.definition.to_lowercase().contains(&filter) {
            continue;
        }
        let favorite = json!({
            "language": language, "word": word, "entry": sense.index, "partOfSpeech": sense.part,
            "url": url, "markdown": sense.markdown,
        });
        let known = list(&favorites).iter().any(|f| same_favorite(f, &favorite));
        let mut key = favorite;
        if known {
            key["markdown"] = Value::Null;
        } else {
            // The details are already in the row; the store takes them from there.
            key["markdown"] = json!(format!("{}-{}", sense.part, sense.index));
        }
        let mut actions = vec![];
        if web::safe_link(&url).is_some() {
            actions.push(view.action("Open in Browser", "open", url.as_str()));
        }
        actions.push(match known {
            true => view.action("Remove from Favorites", "unstar", key),
            false => view.action("Add to Favorites", "star", key),
        });
        actions.push(view.action("Copy to Clipboard", "copy", sense.definition.as_str()));
        let mut row = ui::list_item(
            &format!("{}-{}", sense.part, sense.index),
            &ui::clean_line(&sense.definition, 300),
            "",
            known.then_some("Favorite"),
            actions,
        );
        row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": sense.markdown}), vec![])]);
        match sections.last_mut().filter(|(part, _)| *part == sense.part) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((sense.part, vec![row])),
        }
    }
    if sections.is_empty() && rows.is_empty() {
        let hint = match filter.is_empty() {
            true => format!("The dictionary has no {} entry for \"{word}\".", capitalized(&language)),
            false => "No definition contains that text.".to_owned(),
        };
        rows.push(ui::empty("List.EmptyView", "No definitions found", &hint, &[]));
    }
    rows.extend(sections.into_iter().map(|(part, rows)| {
        ui::section(&format!("{} ({})", capitalized(&part), rows.len()), rows)
    }));
    let mut root = shared::search_list(&filter, "Filter by definition", rows);
    root["props"]["isShowingDetail"] = json!(true);
    if let Some(back) = back {
        root["props"]["backActionId"] = json!(back);
    }
    let reply = shared::finish(view, state, &format!("{word} ({})", capitalized(&language)), root);
    Ok(match entry["notice"].as_str() {
        Some(notice) => shared::with_toast(reply, notice, false),
        None => reply,
    })
}

/// The Favorites and History screens: rows of the store grouped by language.
async fn library_view(ctx: &ExtensionContext, state: &mut Value, favorites: bool) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let all = list(&store[if favorites { "favorites" } else { "history" }]);
    let mut languages: Vec<&str> = all.iter().map(|i| ui::text(i, "language")).collect();
    languages.sort_unstable();
    languages.dedup();
    let chosen = ui::text(&store, if favorites { "favoritesLanguage" } else { "historyLanguage" });
    let chosen = if languages.contains(&chosen) { chosen } else { "All" };
    let mut view = ui::View::default();
    let names: Vec<String> = languages.iter().map(|l| capitalized(l)).collect();
    let options = std::iter::once(("All", "All")).chain(languages.iter().copied().zip(names.iter().map(String::as_str)));
    let selector = view.dropdown("Filter by language", chosen, "language", options);
    let clear = view.action(if favorites { "Remove All Favorites" } else { "Clear History" }, "clear", Value::Null);
    let mut sections = vec![];
    // Details share the 2 MB limit of one view.
    let budget = 1_000_000 / all.len().clamp(60, 1000);
    for (language, name) in languages.iter().zip(&names) {
        if chosen != "All" && chosen != *language {
            continue;
        }
        let mut rows = vec![];
        for item in all.iter().filter(|i| ui::text(i, "language") == *language).take(1000) {
            let word = ui::text(item, "word");
            let mut key = item.clone();
            key["markdown"] = Value::Null;
            let mut actions = vec![];
            if favorites {
                if web::safe_link(ui::text(item, "url")).is_some() {
                    actions.push(view.action("Open in Browser", "open", ui::text(item, "url")));
                }
                actions.push(view.action("Remove from Favorites", "unstar", key));
            } else {
                actions.push(view.action("Search Word", "lookup", key.clone()));
                actions.push(view.action("Remove from History", "forget", key));
            }
            actions.push(clear.clone());
            let id = format!("{language}-{word}-{}-{}", ui::text(item, "partOfSpeech"), item["entry"]);
            let mut row = ui::list_item(&id, word, ui::text(item, "partOfSpeech"), None, actions);
            if favorites {
                let markdown = ui::bounded(ui::text(item, "markdown"), budget);
                row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
            } else if let Some(when) = item["epoch"].as_i64().and_then(DateTime::from_timestamp_millis) {
                row["props"]["accessories"] = json!([{"date": when.to_rfc3339()}]);
            }
            rows.push(row);
        }
        sections.push(ui::section(&format!("{name} ({})", rows.len()), rows));
    }
    if all.is_empty() {
        view.actions.clear();
        let (title, hint) = match favorites {
            true => ("No favorites yet", "Add a definition from Search Word."),
            false => ("No history yet", "Words you look up with Search Word appear here."),
        };
        sections.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Filter by word",
            "searchBarAccessory": selector,
            "isShowingDetail": favorites,
        }),
        sections,
    );
    state["screen"] = json!("library");
    Ok(shared::finish(view, state, if favorites { "Favorites" } else { "History" }, root))
}

fn setup(state: &mut Value, title: &str, message: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null)];
    let root = ui::node("Detail", json!({"markdown": format!("# {title}\n\n{message}"), "actionIds": actions}), vec![]);
    shared::finish(view, state, "Simple Dictionary", root)
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    match command {
        _ if state["screen"] == "entry" => entry_view(ctx, state).await,
        "search" => Ok(setup(state, "Enter a word", "Type the word to look up after the command name.")),
        _ => library_view(ctx, state, command == "list").await,
    }
}

/// Removes matching rows of one store list.
async fn remove(ctx: &ExtensionContext, key: &'static str, item: Value) -> CoreResult {
    sdk::update_store(ctx, STORE, move |store| {
        let mut rows = list(&store[key]).to_vec();
        rows.retain(|r| match key {
            "history" => r["language"] != item["language"] || r["word"] != item["word"],
            _ => !same_favorite(r, &item),
        });
        store[key] = json!(rows);
        Ok(())
    })
    .await
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, mut data)) = ui::route(state, payload) else {
        return show(ctx, command, state).await;
    };
    let word = ui::text(&data, "word").to_owned();
    let done = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Definition copied").await,
        "settings" => return shared::open_settings(ctx).await,
        "back" => {
            state["screen"] = Value::Null;
            ""
        }
        "reload" => {
            let (word, code) = (ui::text(&state["entry"], "word").to_owned(), ui::text(&state["entry"], "code").to_owned());
            load(ctx, state, &word, &code).await;
            ""
        }
        "lookup" => {
            state["origin"] = json!("history");
            let code = ui::text(&data, "languageCode").to_owned();
            load(ctx, state, &word, &code).await;
            ""
        }
        "language" => {
            let value = payload["formValues"]["value"].as_str().unwrap_or("All").to_owned();
            let key = if command == "list" { "favoritesLanguage" } else { "historyLanguage" };
            sdk::update_store(ctx, STORE, move |store| {
                store[key] = json!(value);
                Ok(())
            })
            .await?;
            ""
        }
        "star" => {
            let id = ui::text(&data, "markdown").to_owned();
            let details = senses(&state["entry"]["data"]).into_iter().find(|s| format!("{}-{}", s.part, s.index) == id);
            data["markdown"] = json!(details.map(|s| s.markdown).unwrap_or_default());
            sdk::update_store(ctx, STORE, move |store| {
                let mut rows = list(&store["favorites"]).to_vec();
                if !rows.iter().any(|r| same_favorite(r, &data)) {
                    rows.push(data);
                    rows.sort_by_key(|r| ui::text(r, "word").to_lowercase());
                }
                store["favorites"] = json!(rows);
                Ok(())
            })
            .await?;
            "Added to favorites"
        }
        "unstar" => {
            if !shared::confirm(ctx, &format!("Remove \"{word}\" from your favorites?"), "Remove").await? {
                return Ok(sdk::unchanged());
            }
            remove(ctx, "favorites", data).await?;
            "Removed from favorites"
        }
        "forget" => {
            if !shared::confirm(ctx, &format!("Remove \"{word}\" from your history?"), "Remove").await? {
                return Ok(sdk::unchanged());
            }
            remove(ctx, "history", data).await?;
            "Removed from history"
        }
        "clear" => {
            let (key, question) = match command {
                "list" => ("favorites", "Remove every favorite?"),
                _ => ("history", "Remove every word from your history?"),
            };
            if !shared::confirm(ctx, question, "Remove All").await? {
                return Ok(sdk::unchanged());
            }
            sdk::update_store(ctx, STORE, move |store| {
                store[key] = json!([]);
                Ok(())
            })
            .await?;
            "Everything was removed"
        }
        _ => "",
    };
    let reply = show(ctx, command, state).await?;
    Ok(if done.is_empty() { reply } else { shared::with_toast(reply, done, true) })
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN if command == "search" => {
            let arguments = &payload["argumentValues"];
            let word = shared::term(match ui::text(arguments, "word") {
                "" => ui::text(payload, "searchText"),
                word => word,
            });
            let code = match ui::text(arguments, "language") {
                "" => ui::text(&payload["preferences"], "default_language"),
                code => code,
            };
            if code.is_empty() {
                let help = "Pick a language next to the word, or set a default language for this command in the settings.";
                return Ok(setup(state, "Choose a language", help));
            }
            if !word.is_empty() {
                load(ctx, state, &word, code).await;
            }
            show(ctx, command, state).await
        }
        RUN => show(ctx, command, state).await,
        ACT => act(ctx, command, payload, state).await,
        SEARCH if state["screen"] == "entry" => {
            state["filter"] = json!(ui::text(payload, "searchText"));
            show(ctx, command, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senses_are_grouped_and_numbered_per_part_of_speech() {
        let data = json!({"word": "glim", "entries": [
            {"partOfSpeech": "noun", "senses": [{"definition": "A small lamp."}, {"definition": "A spark."}]},
            {"partOfSpeech": "verb", "senses": [{"definition": "To shine."}]},
            {"partOfSpeech": "noun", "senses": [{"definition": "A hint."}]},
        ]});
        let found: Vec<_> = senses(&data).into_iter().map(|s| (s.part, s.index, s.definition)).collect();
        assert_eq!(
            found.iter().map(|(p, i, d)| (p.as_str(), *i, d.as_str())).collect::<Vec<_>>(),
            [("noun", 0, "A small lamp."), ("noun", 1, "A spark."), ("noun", 2, "A hint."), ("verb", 0, "To shine.")]
        );
    }

    #[test]
    fn conjugated_forms_are_grouped_by_mood_and_tense() {
        let text = forms(&json!({"forms": [
            {"word": "glimo", "tags": ["first-person", "present", "indicative", "singular"]},
            {"word": "glimas", "tags": ["indicative", "present", "second-person", "singular"]},
            {"word": "es-conj", "tags": ["inflection-template"]},
            {"word": "glims", "tags": ["plural"]},
        ]}));
        assert_eq!(text.matches("#### Indicative, present").count(), 1, "{text}");
        assert!(text.contains("- glimas (second\\-person, singular)") && text.contains("- glims (plural)"), "{text}");
        assert!(!text.contains("conj"), "{text}");
    }

    #[test]
    fn nested_senses_are_indented_and_outside_text_is_escaped() {
        let text = sense_markdown(
            &json!({"examples": ["*bold* [x](y)"], "subsenses": [{"definition": "Inner", "synonyms": ["ember"]}]}),
            0,
        );
        assert!(text.contains("\\*bold\\*") && text.contains("- Inner\n  - **Synonyms:** ember"), "{text}");
    }

    #[test]
    fn a_huge_entry_stays_within_the_view_limit() {
        let sense = json!({"definition": "д😀".repeat(3000), "examples": ["é".repeat(4000)]});
        let forms: Vec<_> = (0..3000).map(|i| json!({"word": format!("w{i}"), "tags": ["plural"]})).collect();
        let data = json!({"word": "x", "entries": [{"partOfSpeech": "noun", "forms": forms, "senses": vec![sense; 400]}]});
        let found = senses(&data);
        assert_eq!(found.len(), ROWS);
        assert!(found.iter().map(|s| s.markdown.len() + s.definition.len()).sum::<usize>() < 1_600_000);
        assert!(senses(&Value::Null).is_empty());
    }
}
