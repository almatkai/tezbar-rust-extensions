//! ESV Bible: passages and phrase search through the ESV API with the user's own token.
use crate::shared::{self, array, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const STORE: &str = "esv-bible";
const API: &str = "https://api.esv.org/v3/passage";
const REMEMBERED: usize = 30;
const STYLES: [(&str, &str); 4] = [("default", "My Preferences"), ("all", "ESV Default"), ("some", "Some styling"), ("none", "No styling")];
const PLAIN: &str = "&include-passage-references=false&include-verse-numbers=false&include-first-verse-numbers=false\
&include-footnotes=false&include-footnote-body=false&include-headings=false&include-short-copyright=false\
&include-copyright=false&include-selahs=false&include-passage-horizontal-lines=false&include-heading-horizontal-lines=false\
&indent-poetry=false&indent-poetry-lines=0&indent-psalm-doxology=0&indent-declares=0&indent-paragraphs=0";

/// The request parameters of a style. "My Preferences" reads the extension settings.
fn style(state: &Value, name: &str) -> String {
    match name {
        "all" => String::new(),
        "some" => "&include-footnotes=false&include-footnote-body=false&include-headings=false&indent-poetry=false".into(),
        "none" => PLAIN.into(),
        _ => {
            let on = |key: &str| shared::on(state, key);
            let copyright = shared::pref(state, "includeCopyright");
            let indent = if shared::pref(state, "indentUsing") == "tabs" { "tab" } else { "space" };
            format!(
                "&include-passage-references={}&include-verse-numbers={}&include-first-verse-numbers={}&include-footnotes={}\
                 &include-headings={}&include-selahs={}&indent-poetry={}&indent-paragraphs={}&indent-using={indent}\
                 &include-short-copyright={}&include-copyright={}",
                on("includePassageReferences"),
                on("includeVerseNumbers"),
                on("includeFirstVerseNumbers"),
                on("includeFootnotes"),
                on("includeHeadings"),
                on("includeSelahs"),
                on("indentPoetry"),
                if on("indentParagraphs") { 2 } else { 0 },
                copyright == "short",
                copyright == "full",
            )
        }
    }
}

async fn call(state: &Value, path: &str) -> Result<Value, String> {
    // The ESV API documents "Token <key>". Tokens that were saved with the word keep it.
    let token = shared::pref(state, "ESVApiToken");
    let token = if token.contains(' ') { token.to_owned() } else { format!("Token {token}") };
    let reply = Request::get(format!("{API}/{path}")).header("Authorization", token).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("ESV does not accept the API token. Check it in the extension settings.".into());
    }
    reply.success()?.json()
}

fn joined(reply: &Value) -> String {
    let text: String = list(&reply["passages"]).iter().filter_map(Value::as_str).collect();
    ui::bounded(text.trim(), 60_000)
}

async fn lookup(state: &Value, query: &str) -> Result<Option<Value>, String> {
    let request = |style: String| format!("text/?q={}{style}", sdk::encode_component(query));
    let (styled, plain) = (request(style(state, ui::text(state, "style"))), request(PLAIN.into()));
    let (styled, plain) = tokio::join!(call(state, &styled), call(state, &plain));
    let (styled, plain) = (styled?, plain?);
    let (reference, text) = (ui::clean_line(ui::text(&styled, "canonical"), 300), joined(&styled));
    Ok((!reference.is_empty() && !text.is_empty()).then(|| json!({"key": reference, "text": text, "plain": joined(&plain)})))
}

async fn search(state: &Value, query: &str) -> Result<Option<Value>, String> {
    let reply = call(state, &format!("search/?q={}", sdk::encode_component(query))).await?;
    let results = list(&reply["results"]);
    let refs: Vec<_> = results.iter().map(|result| ui::clean_line(ui::text(result, "reference"), 100)).collect();
    let text: String = results
        .iter()
        .zip(&refs)
        .map(|(result, reference)| format!("## {reference}\n{}\n\n", ui::text(result, "content").trim()))
        .collect();
    let text = ui::bounded(text.trim(), 60_000);
    Ok((!results.is_empty()).then(|| json!({"key": query, "text": text, "refs": refs.join(",")})))
}

fn shelf(command: &str) -> &'static str {
    if command == "passage-search" { "searches" } else { "passages" }
}

/// Looks up what is typed and remembers it.
async fn find(ctx: &ExtensionContext, command: &str, state: &mut Value) -> Result<(), String> {
    let query = ui::text(state, "query").to_owned();
    state["asked"] = json!(query);
    state["error"] = Value::Null;
    state["current"] = Value::Null;
    if query.is_empty() {
        return Ok(());
    }
    let found = if command == "passage-search" { search(state, &query).await } else { lookup(state, &query).await };
    match found {
        Ok(Some(item)) => {
            state["current"] = item.clone();
            let shelf = shelf(command);
            shared::change(ctx, STORE, move |data| {
                let items = array(data, shelf);
                items.retain(|old| old["key"] != item["key"]);
                items.insert(0, item);
                items.truncate(REMEMBERED);
                Ok(())
            })
            .await?;
        }
        Ok(None) => state["current"] = json!(false),
        Err(error) => state["error"] = json!(error),
    }
    Ok(())
}

/// ESV text with its line breaks and indents. Headings are only read in search results.
fn markdown(text: &str, headings: bool) -> String {
    let mut out = String::new();
    for line in ui::bounded(text, 20_000).lines() {
        match line.strip_prefix("## ").filter(|_| headings) {
            Some(heading) => out.push_str(&format!("\n### {}\n\n", ui::escape_markdown(heading))),
            None => {
                let rest = line.trim_start();
                let indent = line[..line.len() - rest.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>();
                out.push_str(&"\u{a0}".repeat(if rest.is_empty() { 0 } else { indent.min(40) }));
                out.push_str(&ui::escape_markdown(rest));
                out.push_str("  \n");
            }
        }
    }
    out
}

fn row(view: &mut View, command: &str, state: &Value, id: String, item: &Value) -> Value {
    let (key, text) = (ui::text(item, "key"), ui::text(item, "text"));
    let searching = command == "passage-search";
    let link = format!("https://www.esv.org/{}", sdk::encode_component(if searching { ui::text(item, "refs") } else { key }));
    let choices = if searching {
        vec![("openEsv", "Open at ESV.org", "open", link.as_str()), ("copyResults", "Copy Search Results", "copy", text), ("pasteResults", "Paste Search Results", "paste", text)]
    } else {
        let plain = ui::text(item, "plain");
        vec![
            ("copyStyled", "Copy Styled Text", "copy", text),
            ("pasteStyled", "Paste Styled Text", "paste", text),
            ("copyPlain", "Copy Plain Text", "copy", plain),
            ("pastePlain", "Paste Plain Text", "paste", plain),
            ("copyRef", "Copy Reference", "copy", key),
            ("openEsv", "Open at ESV.org", "open", link.as_str()),
        ]
    };
    let first = shared::pref(state, "defaultAction");
    let (preferred, others): (Vec<_>, Vec<_>) = choices.into_iter().partition(|(name, ..)| *name == first);
    let mut actions = vec![];
    for (name, title, verb, data) in preferred.into_iter().chain(others) {
        let id = view.action(title, verb, data);
        match name {
            "openEsv" => shared::shortcut(view, &id, false, "o"),
            "copyRef" => shared::shortcut(view, &id, false, "r"),
            "copyPlain" => shared::shortcut(view, &id, true, "c"),
            _ => {}
        }
        actions.push(id);
    }
    actions.push(view.action(if searching { "Clear Previous Searches" } else { "Clear Previous Passages" }, "clear", Value::Null));
    let mut row = ui::list_item(&id, key, "", None, actions);
    shared::with_detail(&mut row, &markdown(text, searching));
    row
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let searching = command == "passage-search";
    let title = if searching { "Search Bible" } else { "Lookup Passage" };
    if shared::pref(state, "ESVApiToken").is_empty() {
        let settings = view.action("Open Extension Settings", "settings", Value::Null);
        let site = view.action("Get a Token", "open", "https://api.esv.org/");
        let root = shared::page("An ESV API token is needed", "Create a free token on api.esv.org and enter it in the extension settings.", &[settings, site]);
        return Ok(shared::finish(view, state, title, root));
    }
    let data = sdk::read_store(ctx, STORE).await?;
    let mut body = vec![];
    if query != ui::text(state, "asked") && !query.is_empty() {
        let look = view.action(if searching { "Search Bible" } else { "Look Up Passage" }, "find", Value::Null);
        let mut row = ui::list_item("ask", &format!("{}: {query}", if searching { "Search" } else { "Look up" }), "", None, vec![look]);
        shared::with_detail(&mut row, &format!("Press Enter to look for **{}**.", ui::escape_markdown(&query)));
        body.push(row);
    }
    if state["current"].is_object() {
        let row = row(&mut view, command, state, "current".into(), &state["current"]);
        body.push(ui::section(if searching { "Current Search" } else { "Current Passage" }, vec![row]));
    }
    let previous: Vec<_> = list(&data[shelf(command)])
        .iter()
        .filter(|item| item["key"] != state["current"]["key"])
        .enumerate()
        .map(|(index, item)| row(&mut view, command, state, format!("previous-{index}"), item))
        .collect();
    let rows = !body.is_empty() || !previous.is_empty();
    let missing = state["current"] == false;
    let hint = if searching { "Try other words." } else { "Try another reference, such as Genesis 1:1." };
    if let Some(error) = state["error"].as_str() {
        let notice = if rows { shared::trouble_row(&mut view, "The ESV API did not answer", error) } else { shared::trouble(&mut view, "The ESV API did not answer", error) };
        body.insert(0, notice);
    } else if missing && rows {
        let mut row = ui::list_item("missing", "No result found", "", None, vec![]);
        shared::with_detail(&mut row, hint);
        body.insert(0, row);
    } else if missing {
        body.push(shared::empty("No result found", hint, &[]));
    } else if !rows {
        let (title, hint) = if searching {
            ("Type to search", "Enter a word or phrase, such as \"sea of Galilee\".")
        } else {
            ("Type a Bible reference", "For example John 3:16 or 1 John 1:1.")
        };
        body.push(shared::empty(title, hint, &[]));
    }
    if !previous.is_empty() {
        body.push(ui::section(if searching { "Previous Searches" } else { "Previous Passages" }, previous));
    }
    let placeholder = if searching { "Search for a word or phrase" } else { "Type one or more Bible references" };
    let mut root = shared::search_list(&query, placeholder, body);
    root["props"]["isShowingDetail"] = json!(rows);
    if !searching {
        root["props"]["searchBarAccessory"] = view.dropdown("Styling", ui::text(state, "style"), "style", STYLES.into_iter());
    }
    Ok(shared::finish(view, state, title, root))
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "find" | "retry" => find(ctx, command, state).await?,
        "style" => {
            let chosen = ui::text(&payload["formValues"], "value");
            let chosen = STYLES.iter().map(|(name, _)| *name).find(|name| *name == chosen).unwrap_or("default");
            state["style"] = json!(chosen);
            shared::change(ctx, STORE, move |data| {
                data["style"] = json!(chosen);
                Ok(())
            })
            .await?;
            if state["current"].is_object() {
                find(ctx, command, state).await?;
            }
        }
        "clear" => {
            let title = if command == "passage-search" { "Clear Previous Searches" } else { "Clear Previous Passages" };
            if !shared::confirm(ctx, title, "They are removed from this computer.", "Clear").await? {
                return Ok(sdk::unchanged());
            }
            let shelf = shelf(command);
            shared::change(ctx, STORE, move |data| {
                data[shelf] = json!([]);
                Ok(())
            })
            .await?;
            state["current"] = Value::Null;
            return Ok(shared::with_toast(show(ctx, command, state).await?, "Cleared", true));
        }
        _ => {}
    }
    show(ctx, command, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let saved = sdk::read_store(ctx, STORE).await?;
            let style = saved["style"].as_str().unwrap_or("default");
            *state = json!({"prefs": payload["preferences"], "style": style});
            shared::typed(payload, state, 300);
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            shared::typed(payload, state, 300);
        }
        ACT => return act(ctx, command, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    let typed = ui::text(state, "query") != ui::text(state, "asked");
    if typed && shared::pref(state, "searchMode") != "manual" && !shared::pref(state, "ESVApiToken").is_empty() {
        find(ctx, command, state).await?;
    }
    show(ctx, command, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_become_parameters() {
        let state = json!({"prefs": {"includeVerseNumbers": true, "indentParagraphs": true, "includeCopyright": "short", "indentUsing": "tabs"}});
        let mine = style(&state, "default");
        for part in ["include-verse-numbers=true", "include-headings=false", "indent-paragraphs=2", "indent-using=tab", "include-short-copyright=true", "include-copyright=false"] {
            assert!(mine.split('&').any(|own| own == part), "{part} in {mine}");
        }
        assert_eq!(style(&state, "all"), "");
        assert!(tezbar_port_kit::web::safe_link(&format!("{API}/text/?q=x{}", style(&state, "none"))).is_some());
    }

    #[test]
    fn verses_keep_their_lines_and_stay_text() {
        assert_eq!(markdown("Psalm 1\n\n    [1] Blessed\n\tis", false), "Psalm 1  \n  \n\u{a0}\u{a0}\u{a0}\u{a0}\\[1\\] Blessed  \n\u{a0}\u{a0}\u{a0}\u{a0}is  \n");
        assert_eq!(markdown("## John 1:1\nword", true), "\n### John 1:1\n\nword  \n");
        assert!(markdown("## x", false).starts_with("\\#\\#"));
        assert_eq!(markdown("", true), "");
        assert!(markdown(&"ж\n".repeat(90_000), false).len() < 60_000);
    }

    #[test]
    fn passages_are_joined() {
        assert_eq!(joined(&json!({"passages": [" a 😀\n", "b", 3]})), "a 😀\nb");
        assert_eq!(joined(&Value::Null), "");
    }
}
