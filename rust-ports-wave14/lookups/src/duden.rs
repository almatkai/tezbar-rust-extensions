//! Duden: German words, read from the search and word pages of duden.de. Labels inside a word are
//! German, like the dictionary.
use crate::html::{Node, Tree};
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const WORDS: &str = "https://www.duden.de/rechtschreibung/";
const SHORTEST: usize = 3;
const RESULTS: usize = 12;
const CHANGED: &str = "Duden answered with a page this extension cannot read";

/// The name of a word page, from a link to it. Links to articles are not words.
fn page_name(href: &str) -> Option<&str> {
    let path = href.strip_prefix("https://www.duden.de").unwrap_or(href);
    let name = path.strip_prefix("/rechtschreibung/")?.split(['?', '#']).next().unwrap_or_default();
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'%' | b'.' | b'~');
    (!name.is_empty() && name.len() <= 300 && !name.contains("..") && name.bytes().all(safe)).then_some(name)
}

/// `[{name, page, kind}]`, for example "Löffel", "Loeffel", "Substantiv, maskulin".
fn results(html: &str) -> Result<Vec<Value>, String> {
    let tree = Tree::parse(html);
    let mut found = vec![];
    for card in tree.all(Tree::ROOT, |n| n.is("section", "vignette")) {
        let Some(title) = tree.first(card, |n| n.is("h2", "vignette__title")) else { continue };
        let Some(link) = tree.first(title, |n| n.is("a", "")) else { continue };
        let Some(page) = page_name(tree.node(link).attribute("href")) else { continue };
        let kind = tree.first(card, |n| n.is("p", "vignette__snippet")).map(|id| tree.line(id)).unwrap_or_default();
        let name = ui::clean_line(&tree.line(title), 200);
        if !name.is_empty() {
            found.push(json!({"name": name, "page": page, "kind": ui::clean_line(&kind, 200)}));
        }
    }
    found.truncate(RESULTS);
    // Without results the page still has its headline.
    if found.is_empty() && tree.first(Tree::ROOT, |n| n.is("h1", "")).is_none() {
        return Err(CHANGED.into());
    }
    Ok(found)
}

/// The value of a "Wortart: Substantiv" pair. Pairs of a chapter inside `from` belong to that chapter.
fn fact(tree: &Tree, from: usize, label: &str) -> String {
    let pairs = tree.all(from, |n| n.is("dl", "tuple") || n.is("div", "division"));
    let wanted = pairs.into_iter().filter(|id| tree.node(*id).tag == "dl").find(|pair| {
        tree.first(*pair, |n| n.is("dt", "")).is_some_and(|key| tree.line(key).starts_with(label))
    });
    let value = wanted.and_then(|pair| tree.first(pair, |n| n.is("dd", "")));
    value.map(|id| ui::clean_line(&tree.line(id), 500)).unwrap_or_default()
}

fn heading_or_menu(node: &Node) -> bool {
    node.is("header", "") || node.is("nav", "") || node.is("figure", "") || node.is("dl", "note")
}

/// One line per meaning. Nested meanings are numbered as on the page: "1a".
fn meanings(tree: &Tree, part: usize) -> Vec<String> {
    let mut found = vec![];
    for item in tree.all(part, |n| n.is("", "enumeration__text")) {
        found.push(tree.line(item));
    }
    if found.is_empty() {
        let text = tree.text(part, |n| heading_or_menu(n) || n.is("dl", ""));
        found.extend(text.lines().map(str::to_owned));
    }
    let lines = found.into_iter().map(|line| ui::clean_line(&line, 2000)).filter(|line| !line.is_empty());
    lines.take(60).collect()
}

/// Examples and idioms: `[title, line, line, ...]` for each group.
fn examples(tree: &Tree, part: usize) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<String>> = vec![];
    for note in tree.all(part, |n| n.is("dl", "note")) {
        let title = tree.first(note, |n| n.is("dt", "")).map(|id| tree.line(id)).unwrap_or_default();
        let title = if title.starts_with("Beispiel") { "Beispiele".to_owned() } else { ui::clean_line(&title, 200) };
        let mut lines: Vec<String> = tree.all(note, |n| n.is("li", "")).into_iter().map(|id| tree.line(id)).collect();
        if lines.is_empty() {
            lines.extend(tree.first(note, |n| n.is("dd", "")).map(|id| tree.line(id)));
        }
        let lines = lines.iter().map(|line| ui::clean_line(line, 1000)).take(40);
        match groups.iter_mut().find(|group| group[0] == title) {
            Some(group) => group.extend(lines),
            None => groups.push(std::iter::once(title).chain(lines).collect()),
        }
    }
    groups
}

fn word(html: &str) -> Result<Value, String> {
    let tree = Tree::parse(html);
    let title = tree.first(Tree::ROOT, |n| n.is("h1", "")).map(|id| ui::clean_line(&tree.line(id), 300));
    let title = title.filter(|t| !t.is_empty()).ok_or(CHANGED)?;
    let article = tree.first(Tree::ROOT, |n| n.is("article", "")).unwrap_or(Tree::ROOT);
    let one = |tag: &str, class: &str| {
        let found = tree.first(article, |n| n.is(tag, class));
        found.map(|id| ui::clean_line(&tree.line(id), 300)).unwrap_or_default()
    };
    let part = |names: [&str; 2]| tree.first(article, |n| n.is("div", "") && names.contains(&n.attribute("id")));
    let paragraph = |name: &str| {
        let text = part([name, name]).map(|id| tree.text(id, heading_or_menu)).unwrap_or_default();
        ui::bounded(&text, 4000)
    };
    // The page shows the frequency as a bar of up to five blocks.
    let frequency = one("span", "shaft__full").chars().count().min(5);
    let meaning = part(["bedeutung", "bedeutungen"]);
    let spelling = part(["rechtschreibung", "rechtschreibung"]);
    let alternatives: Vec<String> =
        tree.all(article, |n| n.is("span", "lemma__alt-spelling")).into_iter().map(|id| tree.line(id)).collect();
    let name = match one("span", "lemma__main") {
        name if name.is_empty() => title.split(", ").next().unwrap_or(&title).to_owned(),
        name => name,
    };
    Ok(json!({
        "title": title,
        "name": name,
        "article": one("span", "lemma__determiner"),
        "kind": fact(&tree, article, "Wortart"),
        "usage": fact(&tree, article, "Gebrauch"),
        "frequency": frequency,
        "syllables": spelling.map(|id| fact(&tree, id, "Worttrennung")).unwrap_or_default(),
        "sound": one("span", "ipa"),
        "alternatives": alternatives.join(", "),
        "meanings": meaning.map(|id| meanings(&tree, id)).unwrap_or_default(),
        "examples": meaning.map(|id| examples(&tree, id)).unwrap_or_default(),
        "synonyms": paragraph("synonyme"),
        "origin": paragraph("herkunft"),
    }))
}

fn stars(word: &Value) -> String {
    match word["frequency"].as_u64().unwrap_or(0).min(5) as usize {
        0 => String::new(),
        n => format!("{}{} ({n}/5)", "★".repeat(n), "☆".repeat(5 - n)),
    }
}

fn joined_meanings(word: &Value) -> String {
    let lines: Vec<&str> = list(&word["meanings"]).iter().filter_map(Value::as_str).collect();
    match lines[..] {
        [only] => only.to_owned(),
        _ => lines.iter().enumerate().map(|(i, line)| format!("{}. {line}", i + 1)).collect::<Vec<_>>().join("\n"),
    }
}

fn markdown(word: &Value) -> String {
    let safe = |text: &str| ui::escape_markdown(text);
    let mut out = format!("# {}\n", safe(ui::text(word, "title")));
    let meanings = list(&word["meanings"]);
    if !meanings.is_empty() {
        out.push_str("\n## Bedeutung\n\n");
        for (index, line) in meanings.iter().filter_map(Value::as_str).enumerate() {
            let number = if meanings.len() > 1 { format!("{}. ", index + 1) } else { String::new() };
            out.push_str(&format!("{number}{}\n", safe(line)));
        }
    }
    for group in list(&word["examples"]) {
        let mut lines = list(group).iter().filter_map(Value::as_str);
        out.push_str(&format!("\n## {}\n\n", safe(lines.next().unwrap_or_default())));
        for line in lines {
            out.push_str(&format!("- {}\n", safe(line)));
        }
    }
    for (title, key) in [("Synonyme", "synonyms"), ("Herkunft", "origin")] {
        if !ui::text(word, key).is_empty() {
            let text = safe(ui::text(word, key)).replace('\n', "\n\n");
            out.push_str(&format!("\n## {title}\n\n{text}\n"));
        }
    }
    out
}

fn facts(word: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| ui::text(word, key).to_owned();
    vec![
        ("Wort", text("name")),
        ("Artikel", text("article")),
        ("Wortart", text("kind")),
        ("Häufigkeit", stars(word)),
        ("Gebrauch", text("usage")),
        ("Worttrennung", text("syllables")),
        ("Aussprache", text("sound")),
        ("Andere Schreibung", text("alternatives")),
    ]
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let url = format!("https://www.duden.de/suchen/dudenonline/{}", sdk::encode_component(query));
    let reply = shared::page(&url).await?;
    match reply.status {
        // The site answers 404 when it knows no such word.
        404 => Ok(vec![]),
        _ => results(&reply.success()?.text()),
    }
}

async fn details(page: &str) -> Result<Value, String> {
    let reply = shared::page(&format!("{WORDS}{page}")).await?;
    let mut found = word(&reply.success()?.text())?;
    found["page"] = json!(page);
    Ok(found)
}

async fn load(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["results"] = Value::Null;
    state["single"] = Value::Null;
    state["error"] = Value::Null;
    if query.chars().count() < SHORTEST {
        return;
    }
    match search(&query).await {
        Err(error) => state["error"] = json!(error),
        Ok(found) => {
            // One match: show the word next to it at once. Without it the row still opens.
            if let [only] = &found[..] {
                state["single"] = details(ui::text(only, "page")).await.unwrap_or_default();
            }
            state["results"] = json!(found);
        }
    }
}

fn word_actions(view: &mut ui::View, word: &Value) -> Vec<String> {
    let mut actions = vec![view.action("Copy Word", "copy", ui::text(word, "name"))];
    if !list(&word["meanings"]).is_empty() {
        actions.push(view.action("Copy Meaning", "copy", joined_meanings(word)));
    }
    if !ui::text(word, "sound").is_empty() {
        actions.push(view.action("Copy Pronunciation", "copy", ui::text(word, "sound")));
    }
    actions.push(view.action("Open in Duden.de", "open", format!("{WORDS}{}", ui::text(word, "page"))));
    actions
}

fn show_word(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let word = state["word"].clone();
    let back = view.callback("back", Value::Null);
    let root = if let Some(error) = word["error"].as_str() {
        let link = format!("{WORDS}{}", ui::text(&word, "page"));
        let child = shared::failure(&mut view, "Could not load the word", error, &link, false);
        ui::node("List", json!({"backActionId": back}), vec![child])
    } else {
        let props = json!({"markdown": markdown(&word), "actionIds": word_actions(&mut view, &word), "backActionId": back});
        let mut root = ui::node("Detail", props, vec![]);
        root["metadata"] = shared::facts("Detail", &facts(&word));
        root
    };
    shared::finish(view, state, "Duden", root)
}

fn show(state: &mut Value) -> Value {
    if state["word"].is_object() {
        return show_word(state);
    }
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let found = list(&state["results"]);
    let single = &state["single"];
    let rows = if let Some(error) = state["error"].as_str() {
        vec![shared::failure(&mut view, "Could not search", error, "", false)]
    } else if state["results"].is_null() {
        vec![ui::empty("List.EmptyView", "Type a German word", "A search needs at least three letters.", &[])]
    } else if found.is_empty() {
        vec![ui::empty("List.EmptyView", "No words found", &format!("Duden does not know \"{query}\"."), &[])]
    } else {
        let rows = found.iter().map(|entry| {
            let (name, page) = (ui::text(entry, "name"), ui::text(entry, "page"));
            let mut actions = vec![view.action("View Details", "view", page)];
            if single.is_object() {
                actions.extend(word_actions(&mut view, single));
            } else {
                actions.push(view.action("Copy Word", "copy", name));
                actions.push(view.action("Open in Duden.de", "open", format!("{WORDS}{page}")));
            }
            let mut row = ui::list_item(page, name, ui::text(entry, "kind"), None, actions);
            if single.is_object() {
                row["children"] = json!([shared::side_panel(&markdown(single), &facts(single))]);
            }
            row
        });
        rows.collect()
    };
    let mut root = shared::search_list(&query, "Search German words", rows);
    root["props"]["isShowingDetail"] = json!(single.is_object());
    shared::finish(view, state, "Duden", root)
}

async fn open_word(state: &mut Value, page: &str) {
    state["word"] = match details(page).await {
        Ok(word) => word,
        Err(error) => json!({"error": error, "page": page}),
    };
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => *state = json!({"query": ""}),
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            state["word"] = Value::Null;
            shared::pause().await;
            load(state).await;
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "view" => open_word(state, data.as_str().unwrap_or_default()).await,
                "back" => state["word"] = Value::Null,
                "refresh" if state["word"].is_object() => {
                    let page = ui::text(&state["word"], "page").to_owned();
                    open_word(state, &page).await;
                }
                "refresh" => load(state).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_word_pages_count_as_results() {
        assert_eq!(page_name("/rechtschreibung/Loeffel?x=1"), Some("Loeffel"));
        assert_eq!(page_name("https://www.duden.de/rechtschreibung/Bank_Sitz"), Some("Bank_Sitz"));
        for bad in ["", "/sprachwissen/x", "/rechtschreibung/", "/rechtschreibung/../a", "https://a.b/rechtschreibung/x"] {
            assert_eq!(page_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_word_page_is_taken_apart() {
        let html = "<article><h1><span class='lemma__main'>Pro\u{ad}be</span>, <span class='lemma__determiner'>die</span></h1>\
            <dl class='tuple'><dt>Wortart: <a>i</a></dt><dd>Substantiv, feminin</dd></dl><dl class='tuple'><dt>Häufigkeit:</dt>\
            <dd><span class='shaft__full'>▒▒▒</span><span>░░</span></dd></dl><span class='ipa'>[ˈproːbə]</span>\
            <div id='rechtschreibung'><dl class='tuple'><dt>Worttrennung</dt><dd>Pro|be</dd></dl></div>\
            <div class='division' id='bedeutungen'><header>Bedeutungen (2)</header><ol><li><div class='enumeration__text'>Prüfung *</div>\
            <dl class='note'><dt>Beispiel</dt><dd><ul><li>eine Probe</li></ul></dd></dl></li><li><div class='enumeration__text'>Muster</div>\
            <dl class='tuple'><dt>Gebrauch</dt><dd>Medizin</dd></dl><dl class='note'><dt>Beispiele</dt><dd><ul><li>zwei</li></ul></dd></dl></li></ol></div>\
            <div id='synonyme'><header>x</header><ul><li>Test</li></ul><nav>mehr</nav></div></article>";
        let word = word(html).unwrap();
        assert_eq!((ui::text(&word, "title"), ui::text(&word, "name")), ("Probe, die", "Probe"));
        assert_eq!(word["meanings"], json!(["Prüfung *", "Muster"]));
        assert_eq!(word["examples"], json!([["Beispiele", "eine Probe", "zwei"]]));
        assert_eq!((ui::text(&word, "synonyms"), ui::text(&word, "origin")), ("Test", ""));
        assert_eq!((ui::text(&word, "syllables"), stars(&word).as_str()), ("Pro|be", "★★★☆☆ (3/5)"));
        assert_eq!((ui::text(&word, "kind"), ui::text(&word, "usage")), ("Substantiv, feminin", ""));
        assert_eq!(joined_meanings(&word), "1. Prüfung *\n2. Muster");
        let shown = markdown(&word);
        assert!(shown.contains("1. Prüfung \\*\n2. Muster") && !shown.contains("mehr"), "{shown}");
    }

    #[test]
    fn a_single_meaning_is_a_paragraph() {
        let word = word("<h1>Computer</h1><div id='bedeutung'><header>Bedeutung</header><p>Rechenanlage</p>\
            <dl class='note'><dt>Beispiele</dt><dd>am Computer</dd></dl></div>").unwrap();
        assert_eq!(joined_meanings(&word), "Rechenanlage");
        assert_eq!(word["examples"], json!([["Beispiele", "am Computer"]]));
        assert_eq!(stars(&word), "");
    }

    #[test]
    fn strange_pages_are_errors() {
        assert!(word("<p>nichts</p>").is_err());
        assert!(results("blocked").is_err());
        assert!(results("<h1>Suchtreffer</h1>").is_ok_and(|found| found.is_empty()));
    }
}
