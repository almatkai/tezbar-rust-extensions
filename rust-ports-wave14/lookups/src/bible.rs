//! Bible: passages by reference, read from the pages of BibleGateway.
use crate::html::Tree;
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DEFAULT_VERSION: &str = "NLT";
const STORE: &str = "bible";
const VERSIONS_PAGE: &str = "https://www.biblegateway.com/versions/";
const MONTH: i64 = 30 * 24 * 3600 * 1000;
const CHANGED: &str = "BibleGateway answered with a page this extension cannot read";

fn page_url(search: &str, version: &str) -> String {
    let (search, version) = (sdk::encode_form_query(search), sdk::encode_form_query(version));
    format!("https://www.biblegateway.com/passage/?search={search}&version={version}")
}

/// Translations from the menu every BibleGateway page has: `[{id, title, abbreviation}]`.
fn versions(tree: &Tree) -> Vec<Value> {
    let Some(menu) = tree.first(Tree::ROOT, |n| n.is("select", "") && n.attribute("name") == "version") else {
        return vec![];
    };
    // The menu also holds language headings and spacers.
    let options = tree.all(menu, |n| n.is("option", "") && !n.has_class("lang") && !n.has_class("spacer"));
    let entries = options.into_iter().filter_map(|id| {
        let title = ui::clean_line(&tree.line(id), 300);
        let code = ui::clean_line(tree.node(id).attribute("value"), 40);
        let short = title.rsplit_once('(').map_or(code.as_str(), |(_, end)| end.trim_end_matches(')'));
        let entry = json!({"id": code, "title": title, "abbreviation": short.to_uppercase()});
        (!code.is_empty()).then_some(entry)
    });
    entries.take(1000).collect()
}

fn version_id(versions: &[Value], raw: &str) -> Option<String> {
    let wanted = raw.trim().trim_matches(['(', ')', '[', ']']).to_uppercase();
    let found = versions.iter().find(|v| ui::text(v, "abbreviation") == wanted || ui::text(v, "id") == wanted)?;
    Some(ui::text(found, "id").to_owned())
}

/// "John 3:16 (NIV)" holds a reference and a translation.
fn split_reference(versions: &[Value], raw: &str) -> (String, Option<String>) {
    let text = shared::term(raw);
    if let Some((reference, last)) = text.rsplit_once(' ') {
        if let Some(id) = version_id(versions, last) {
            return (reference.to_owned(), Some(id));
        }
    }
    (text, None)
}

/// Selected text goes to a website, so only text that can be a reference is used.
fn looks_like_reference(text: &str) -> bool {
    let text = text.trim();
    text.len() <= 300
        && text.chars().any(char::is_alphabetic)
        && text.chars().all(|c| c.is_alphanumeric() || c.is_whitespace() || ".,:;-–—()[]'’".contains(c))
}

/// Chapter and verse from a class like "Ps-23-6". Some translations join verses: "John-3-16-John-3-18".
fn verse_number(place: &str) -> Option<String> {
    let parts: Vec<&str> = place.split('-').collect();
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match parts[..] {
        [_, chapter, verse] if number(chapter) && number(verse) => Some(verse.to_owned()),
        [_, c1, v1, _, c2, v2] if [c1, v1, c2, v2].iter().all(|n| number(n)) => {
            Some(if v1 == v2 { v1.to_owned() } else { format!("{v1}-{v2}") })
        }
        _ => None,
    }
}

fn passage(tree: &Tree, column: usize) -> Value {
    let reference = tree.first(column, |n| n.is("", "bcv")).map(|id| tree.line(id)).unwrap_or_default();
    // Place, number and text. A verse of a poem is spread over several elements.
    let mut verses: Vec<(String, String, String)> = vec![];
    for paragraph in tree.all(column, |n| n.is("p", "")) {
        for id in tree.all(paragraph, |n| n.is("", "text")) {
            let place = tree.node(id).attribute("class").split_whitespace().find(|c| verse_number(c).is_some());
            let printed = tree.first(id, |n| n.is("sup", "versenum")).map(|n| tree.line(n));
            let last = verses.last().map(|(place, number, _)| (place.clone(), number.clone()));
            let (place, number) = match (place, printed, last) {
                (Some(place), _, _) => (place.to_owned(), verse_number(place).unwrap_or_default()),
                (None, Some(printed), _) => (printed.clone(), printed),
                // A line without a number continues the verse before it.
                (None, None, Some(last)) => last,
                (None, None, None) => ("1".into(), "1".into()),
            };
            let text = tree.text(id, |n| n.is("sup", "") || n.has_class("chapternum")).replace('\n', " ");
            match verses.last_mut().filter(|(known, _, _)| *known == place) {
                Some((_, _, whole)) => {
                    whole.push(' ');
                    whole.push_str(&text);
                }
                None => verses.push((place, number, text)),
            }
        }
    }
    let verses: Vec<Value> =
        verses.into_iter().map(|(_, number, text)| json!({"number": number, "text": text.trim()})).collect();
    json!({"reference": ui::clean_line(&reference, 300), "verses": verses})
}

fn parse(tree: &Tree) -> Result<Value, String> {
    let mut passages: Vec<Value> = vec![];
    for column in tree.all(Tree::ROOT, |n| n.is("", "passage-col")) {
        let found = passage(tree, column);
        if !list(&found["verses"]).is_empty() && !passages.iter().any(|p| p["reference"] == found["reference"]) {
            passages.push(found);
        }
    }
    if passages.is_empty() {
        let body = tree.text(Tree::ROOT, |_| false);
        if !body.contains("No results found") && !body.contains("No valid results") {
            return Err(CHANGED.into());
        }
    }
    passages.truncate(shared::PAGE);
    let owner = tree.first(Tree::ROOT, |n| n.is("", "publisher-info-bottom"));
    let copyright =
        owner.and_then(|id| tree.first(id, |n| n.is("p", ""))).map(|id| tree.line(id)).unwrap_or_default();
    Ok(json!({"passages": passages, "copyright": copyright}))
}

/// The passages as text. Copied text and shown text differ only in the line break and escaping.
fn format_passages(passages: &[Value], version: &str, preferences: &Value, markdown: bool) -> String {
    let line = if markdown { "  \n" } else { "\n" };
    let safe = |text: &str| if markdown { ui::escape_markdown(text) } else { text.to_owned() };
    let on = |key: &str| preferences[key] == true;
    let blocks = passages.iter().map(|passage| {
        let verses = list(&passage["verses"]).iter().map(|verse| match on("includeVerseNumbers") {
            true => safe(&format!("[{}] {}", ui::text(verse, "number"), ui::text(verse, "text"))),
            false => safe(ui::text(verse, "text")),
        });
        let mut text = verses.collect::<Vec<_>>().join(if on("oneVersePerLine") { line } else { " " });
        if on("includeReferences") {
            text.push_str(line);
            text.push_str(&safe(&format!("{} ({version})", ui::text(passage, "reference"))));
        }
        text
    });
    blocks.collect::<Vec<_>>().join("\n\n").trim().to_owned()
}

/// The list of translations, asked for once a month. An old list is better than none.
async fn known_versions(ctx: &ExtensionContext) -> Vec<Value> {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let known = list(&store["versions"]).to_vec();
    let age = shared::now() - store["versionsAt"].as_i64().unwrap_or(0);
    if !known.is_empty() && (0..MONTH).contains(&age) {
        return known;
    }
    let fresh = match shared::page(VERSIONS_PAGE).await.and_then(web::Reply::success) {
        Ok(reply) => versions(&Tree::parse(&reply.text())),
        Err(_) => vec![],
    };
    if fresh.is_empty() {
        return known;
    }
    let saved = json!(fresh);
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store["versions"] = saved;
        store["versionsAt"] = json!(shared::now());
        Ok(())
    })
    .await;
    fresh
}

async fn remember(ctx: &ExtensionContext, version: &str) {
    let version = json!(version);
    // The choice still works in this session when it cannot be saved.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store["version"] = version;
        Ok(())
    })
    .await;
}

async fn load(state: &mut Value) {
    let (query, version) = (ui::text(state, "query"), ui::text(state, "version"));
    let result = if query.is_empty() {
        Value::Null
    } else {
        let url = page_url(query, version) + "&interface=print";
        let reply = shared::page(&url).await.and_then(web::Reply::success);
        match reply.and_then(|reply| parse(&Tree::parse(&reply.text()))) {
            Ok(found) => found,
            Err(error) => json!({"error": error}),
        }
    };
    state["result"] = result;
}

fn row(view: &mut ui::View, state: &Value, passages: &[Value], search: &str, preferences: &Value) -> Value {
    let version = ui::text(state, "version");
    let title = passages.iter().map(|p| ui::text(p, "reference")).collect::<Vec<_>>().join("; ");
    let shown = format_passages(passages, version, preferences, true);
    let plain = format_passages(passages, version, preferences, false);
    // Rows share the space a view has.
    let rows = if preferences["separatePassages"] == true { list(&state["result"]["passages"]).len() } else { 1 };
    let mut markdown = ui::bounded(&shown, 1_200_000 / rows.max(1));
    let copyright = ui::text(&state["result"], "copyright");
    if preferences["includeCopyright"] == true && !copyright.is_empty() {
        markdown.push_str(&format!("\n\n---\n\n*{}*", ui::escape_markdown(copyright)));
    }
    let actions = vec![
        view.action("Copy to Clipboard", "copy", plain.as_str()),
        view.action("Paste", "paste", plain),
        view.action("Open in BibleGateway", "open", page_url(search, version)),
        view.action("Show in Large Type", "large", shown),
    ];
    let mut item = ui::list_item(&title, &title, "", None, actions);
    item["children"] = json!([shared::side_panel(&markdown, &[])]);
    item
}

fn show(state: &mut Value, preferences: &Value) -> Value {
    let mut view = ui::View::default();
    let (query, version) = (ui::text(state, "query").to_owned(), ui::text(state, "version").to_owned());
    let result = state["result"].clone();
    let passages = list(&result["passages"]);
    let rows = if query.is_empty() {
        let hint = "For example \"John 3:16\" or \"Psalm 23; Romans 8:28-30\".";
        vec![ui::empty("List.EmptyView", "Type a Bible reference", hint, &[])]
    } else if let Some(error) = result["error"].as_str() {
        vec![shared::failure(&mut view, "Could not load the passage", error, &page_url(&query, &version), false)]
    } else if passages.is_empty() {
        let actions = [
            view.action("Open in BibleGateway", "open", page_url(&query, &version)),
            view.action("Refresh", "refresh", Value::Null),
        ];
        vec![ui::empty("List.EmptyView", "No passage found", "Check the reference, for example \"John 3:16\".", &actions)]
    } else if preferences["separatePassages"] == true {
        let single = passages.iter();
        single.map(|p| row(&mut view, state, std::slice::from_ref(p), ui::text(p, "reference"), preferences)).collect()
    } else {
        vec![row(&mut view, state, passages, &query, preferences)]
    };
    let mut root = shared::search_list(&query, "Search for a passage, for example \"John 3:16\"", rows);
    root["props"]["isShowingDetail"] = json!(!passages.is_empty());
    let known = list(&state["versions"]);
    let mut options: Vec<(&str, &str)> = known.iter().map(|v| (ui::text(v, "id"), ui::text(v, "title"))).collect();
    if !options.iter().any(|(id, _)| *id == version) {
        options.insert(0, (&version, &version));
    }
    root["props"]["searchBarAccessory"] = view.dropdown("Bible translation", &version, "version", options.into_iter());
    shared::finish(view, state, "Bible Search", root)
}

/// The passage alone, in headings, which is the largest text a view has.
fn large(state: &mut Value, markdown: &str) -> Value {
    let mut view = ui::View::default();
    let lines = markdown.lines().map(str::trim).filter(|line| !line.is_empty());
    let text = lines.map(|line| format!("# {line}")).collect::<Vec<_>>().join("\n\n");
    let back = view.action("Back", "back", Value::Null);
    let props = json!({"markdown": ui::bounded(&text, 1_500_000), "actionIds": [&back], "backActionId": back});
    shared::finish(view, state, "Bible Search", ui::node("Detail", props, vec![]))
}

async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Option<String> {
    let known = known_versions(ctx).await;
    let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let arguments = &payload["argumentValues"];
    let mut query = shared::term(ui::text(arguments, "ref"));
    let asked = shared::term(ui::text(arguments, "version"));
    let mut chosen = version_id(&known, &asked);
    let mut notice = None;
    if !asked.is_empty() && chosen.is_none() {
        notice = Some(match known.is_empty() {
            true => "The list of translations could not be loaded, so your last one is used".to_owned(),
            false => format!("There is no translation \"{asked}\", so your last one is used"),
        });
    }
    if query.is_empty() && asked.is_empty() {
        let selected = ctx.host("host.selection.read", json!({"kind": "text"})).await;
        if let Some(text) = selected.ok().as_ref().and_then(Value::as_str).filter(|t| looks_like_reference(t)) {
            (query, chosen) = split_reference(&known, text);
        }
    }
    if let Some(id) = &chosen {
        remember(ctx, id).await;
    }
    let last = Some(ui::text(&stored, "version")).filter(|v| !v.is_empty()).unwrap_or(DEFAULT_VERSION);
    *state = json!({"query": query, "version": chosen.as_deref().unwrap_or(last), "versions": known});
    notice
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        RUN => {
            let notice = start(ctx, payload, state).await;
            load(state).await;
            let reply = show(state, preferences);
            Ok(match notice {
                Some(text) => shared::notify(reply, &text, false),
                None => reply,
            })
        }
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            shared::pause().await;
            load(state).await;
            Ok(show(state, preferences))
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "paste" => {
                    let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
                    ui::checked(reply, "Tezbar could not paste the passage")?;
                    return Ok(sdk::unchanged());
                }
                "large" => return Ok(large(state, data.as_str().unwrap_or_default())),
                "version" => {
                    let id = shared::term(ui::text(&payload["formValues"], "value"));
                    if !id.is_empty() && id != ui::text(state, "version") {
                        remember(ctx, &id).await;
                        state["version"] = json!(id);
                        load(state).await;
                    }
                }
                "refresh" => {
                    if list(&state["versions"]).is_empty() {
                        state["versions"] = json!(known_versions(ctx).await);
                    }
                    load(state).await;
                }
                _ => {}
            }
            Ok(show(state, preferences))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Vec<Value> {
        versions(&Tree::parse(
            "<select name='version'><option class='lang' value='NIV'>---English (EN)---</option>\
             <option value='NIV'>New International Version (NIV)</option><option value='NTLH'>Nova (Tradução) (ntlh)</option>\
             <option class='spacer' value='NIV'>&nbsp;</option></select>",
        ))
    }

    const PAGE: &str = "<div class='passage-col version-NIV'><h1><span class='bcv'><span>Psalm 23:1-2</span><span>&nbsp;</span></span></h1>\
        <h3><span class='text Ps-23-1'>Heading</span></h3>\
        <p><span class='text Ps-23-1'><span class='chapternum'>23 </span>One<sup class='crossreference'>(<a>A</a>)</sup> *line*</span><br>\
        <span class='indent'><span class='text Ps-23-1'>goes on</span></span></p>\
        <p><span class='text Ps-23-2-Ps-23-3'><sup class='versenum'>2-3 </sup>Two</span><span class='text'>and more</span></p></div>\
        <div class='passage-col'><span class='bcv'>Psalm 23:1-2</span><p><span class='text Ps-23-1'>again</span></p></div>\
        <div class='publisher-info-bottom'><strong>x</strong><p>Copyright <a>A</a></p><p>other</p></div>";

    #[test]
    fn the_menu_gives_translations_without_headings() {
        let known = known();
        assert_eq!(known.iter().map(|v| ui::text(v, "id")).collect::<Vec<_>>(), ["NIV", "NTLH"]);
        assert_eq!(version_id(&known, "(niv)").as_deref(), Some("NIV"));
        assert_eq!(version_id(&known, "ZZZZ"), None);
        assert_eq!(version_id(&known, ""), None);
    }

    #[test]
    fn a_translation_is_split_from_a_reference() {
        let known = known();
        let split = |text: &str| split_reference(&known, text);
        assert_eq!(split(" John  3:16\n(NIV)"), ("John 3:16".into(), Some("NIV".into())));
        assert_eq!(split("John 3:16 (ZZZZ)"), ("John 3:16 (ZZZZ)".into(), None));
        assert_eq!(split("NIV"), ("NIV".into(), None));
        assert_eq!(split(""), (String::new(), None));
    }

    #[test]
    fn only_reference_like_selections_are_used() {
        for good in ["John 3:16", "Rom 8.28–30 ESV", "Matt 5:3-12; Luke 6:20", "Иоанна 3:16"] {
            assert!(looks_like_reference(good), "{good}");
        }
        for bad in ["", "123", "p@ss word 1", "https://a.b/c", "a = b", "😀 John"] {
            assert!(!looks_like_reference(bad), "{bad}");
        }
        assert!(!looks_like_reference(&"слово ".repeat(100)));
    }

    #[test]
    fn verses_are_joined_and_notes_removed() {
        let found = parse(&Tree::parse(PAGE)).unwrap();
        let passages = list(&found["passages"]);
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0]["reference"], "Psalm 23:1-2");
        let verses = json!([{"number": "1", "text": "One *line* goes on"}, {"number": "2-3", "text": "Two and more"}]);
        assert_eq!(passages[0]["verses"], verses);
        assert_eq!(found["copyright"], "Copyright A");
        let settings = json!({"includeVerseNumbers": true, "includeReferences": true, "oneVersePerLine": true});
        let expected = "[1] One *line* goes on\n[2-3] Two and more\nPsalm 23:1-2 (NIV)";
        assert_eq!(format_passages(passages, "NIV", &settings, false), expected);
        assert_eq!(format_passages(passages, "NIV", &json!({}), true), "One \\*line\\* goes on Two and more");
    }

    #[test]
    fn unknown_pages_are_errors_and_empty_ones_are_not() {
        assert_eq!(parse(&Tree::parse("<h3>No results found.</h3>")).unwrap()["passages"], json!([]));
        assert!(parse(&Tree::parse("<p>Checking your browser</p>")).is_err());
        assert!(parse(&Tree::parse("")).is_err());
    }
}
