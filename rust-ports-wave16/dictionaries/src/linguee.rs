//! Linguee: dictionary suggestions between English and five other languages.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use scraper::{ElementRef, Html, Selector};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const SITE: &str = "https://www.linguee.com";

/// The page is ISO-8859-15 for most pairs, UTF-8 for Chinese.
fn decode(bytes: &[u8], content_type: &str) -> String {
    if !content_type.to_ascii_lowercase().contains("iso-8859-15") {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let letter = |byte: &u8| match byte {
        0xa4 => '€',
        0xa6 => 'Š',
        0xa8 => 'š',
        0xb4 => 'Ž',
        0xb8 => 'ž',
        0xbc => 'Œ',
        0xbd => 'œ',
        0xbe => 'Ÿ',
        other => char::from(*other),
    };
    bytes.iter().map(letter).collect()
}

/// The text of an element without the parts that carry one of the classes.
fn text_without(element: ElementRef, skip: &[&str]) -> String {
    let mut out = String::new();
    let hidden = |node: scraper::ElementRef| skip.iter().any(|class| node.value().classes().any(|own| own == *class));
    for node in element.descendants() {
        let Some(text) = node.value().as_text() else { continue };
        let inside = node.ancestors().filter_map(ElementRef::wrap).take_while(|parent| *parent != element).any(hidden);
        if !inside {
            out.push_str(text);
        }
    }
    ui::clean_line(&out, 300)
}

fn words(html: &str) -> Result<Vec<Value>, String> {
    let select = |css: &str| Selector::parse(css).map_err(|_| "The page could not be read".to_owned());
    let (entry, main, kind) = (select(".autocompletion_item")?, select(".main_row .main_item")?, select(".main_row .main_wordtype")?);
    let (translation, translation_kind) = (select(".translation_item")?, select(".wordtype")?);
    let page = Html::parse_document(html);
    let mut found = vec![];
    for entry in page.select(&entry).take(40) {
        let Some(main) = entry.select(&main).next() else { continue };
        let word = text_without(main, &[]);
        let path = main.value().attr("href").unwrap_or_default();
        if word.is_empty() || !path.starts_with('/') || path.starts_with("//") {
            continue;
        }
        let kinds: Vec<_> = entry.select(&kind).map(|kind| text_without(kind, &[])).filter(|kind| !kind.is_empty()).collect();
        let translations = entry.select(&translation).filter_map(|item| {
            let text = text_without(item, &["sep", "wordtype"]);
            let kind = item.select(&translation_kind).next().map(|kind| text_without(kind, &[])).unwrap_or_default();
            (!text.is_empty()).then(|| json!({"word": text, "kind": kind}))
        });
        found.push(json!({
            "word": word,
            "kind": kinds.join(", "),
            "url": format!("{SITE}{path}"),
            "translations": translations.take(30).collect::<Vec<_>>(),
        }));
    }
    Ok(found)
}

fn with_kind(word: &str, kind: &str) -> String {
    if kind.is_empty() { word.to_owned() } else { format!("{word} ({kind})") }
}

fn other(command: &str) -> String {
    shared::capitalize(command.strip_prefix("english-").unwrap_or(command))
}

async fn find(command: &str, state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["rows"] = json!([]);
    state["error"] = Value::Null;
    if query.is_empty() {
        return;
    }
    let url = format!("{SITE}/{command}/search?qe={}&source=auto", sdk::encode_component(&query));
    let reply = match web::Request::get(url).send().await {
        // Linguee answers people who search a lot with 429 or a page that asks them to wait.
        Ok(reply) => reply.success(),
        Err(error) => Err(error),
    };
    let found = reply.and_then(|reply| words(&decode(&reply.body, reply.header("content-type").unwrap_or_default())));
    match found {
        Ok(rows) => state["rows"] = json!(rows),
        Err(error) => state["error"] = json!(error),
    }
}

fn show(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let language = other(command);
    let mut rows = vec![];
    for (index, item) in list(&state["rows"]).iter().enumerate() {
        let word = ui::text(item, "word");
        let translations = list(&item["translations"]);
        let subtitle: Vec<_> = translations.iter().map(|t| with_kind(ui::text(t, "word"), ui::text(t, "kind"))).collect();
        let plain: Vec<_> = translations.iter().map(|t| ui::text(t, "word")).collect();
        let open = view.action("Open in Browser", "open", ui::text(item, "url"));
        let mut actions = vec![open];
        if !plain.is_empty() {
            let copy = view.action("Copy Translations", "copy", plain.join(", "));
            shared::shortcut(&mut view, &copy, false, ".");
            actions.push(copy);
        }
        let copy = view.action("Copy Word", "copy", word);
        shared::shortcut(&mut view, &copy, true, ".");
        actions.push(copy);
        let title = with_kind(word, ui::text(item, "kind"));
        rows.push(ui::list_item(&format!("w-{index}"), &title, &subtitle.join(", "), None, actions));
    }
    let body = if let Some(error) = state["error"].as_str() {
        vec![shared::trouble(&mut view, "Linguee could not be searched", error)]
    } else if !rows.is_empty() {
        rows
    } else if query.is_empty() {
        vec![shared::empty("Search Linguee", &format!("Type a word in English or {language}."), &[])]
    } else {
        let url = format!("{SITE}/{command}/search?source=auto&query={}", sdk::encode_component(&query));
        let open = view.action("Search on linguee.com", "open", url);
        vec![shared::empty("No words found", "The website may still have example sentences.", &[open])]
    };
    let root = shared::search_list(&query, &format!("Type a word in English or {language}"), body);
    shared::finish(view, state, &format!("English ↔ {language}"), root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({});
            shared::typed(payload, state, 300);
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            shared::typed(payload, state, 300);
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::basic(ctx, &verb, &data).await {
                return done;
            }
            if verb != "retry" {
                return Ok(show(command, state));
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    find(command, state).await;
    Ok(show(command, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<div class='autocompletion'><div class='autocompletion_item'><div class='main_row'>\
        <div class='main_item' href='/english-german/translation/tree.html'>tree</div><div class='main_wordtype'>n</div><div class='main_wordtype'>v</div></div>\
        <div class='translation_item'>\nBaum\n <div class='wordtype'>m</div></div>\
        <div class='translation_item'><span class='sep'>&middot;</span>B\u{e4}umchen &amp; <b>Co</b></div>\
        <div class='translation_item'><span class='sep'>&middot;</span></div></div>\
        <div class='autocompletion_item'><div class='main_row'><div class='main_item' href='//evil.example'>x</div></div></div>\
        <div class='autocompletion_item'></div></div>";

    #[test]
    fn words_and_translations_are_read() {
        let found = words(PAGE).unwrap();
        assert_eq!(found, [json!({
            "word": "tree", "kind": "n, v", "url": "https://www.linguee.com/english-german/translation/tree.html",
            "translations": [{"word": "Baum", "kind": "m"}, {"word": "Bäumchen & Co", "kind": ""}],
        })]);
        for broken in ["", "<div class='autocompletion_item'>", "дом 😀 <"] {
            assert!(words(broken).unwrap().is_empty());
        }
    }

    #[test]
    fn both_encodings_are_decoded() {
        assert_eq!(decode(b"Geb\xe4ude \xa4 \xbduf", "text/html; charset=ISO-8859-15"), "Gebäude € œuf");
        assert_eq!(decode("房子".as_bytes(), "text/html; charset=utf-8"), "房子");
        assert_eq!(decode(b"\xff", ""), "\u{fffd}");
    }
}
