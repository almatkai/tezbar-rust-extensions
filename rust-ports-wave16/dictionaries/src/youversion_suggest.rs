//! YouVersion Suggest: Bible references by name, phrase search and copied verses from bible.com.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const STORE: &str = "youversion-suggest";
/// Names of books and versions, by the author of the original extension. A fixed revision.
const DATA: &str = "https://cdn.jsdelivr.net/gh/caleb531/youversion-suggest-data@9bfb0bcd82c4daf1fd5e119dbe907a91507a5dcd/bible";
const SITE: &str = "https://www.bible.com";
const FORMAT: &str = "{name} ({version})\n\n{content}";
const PLACEHOLDERS: [&str; 3] = ["{name}", "{version}", "{content}"];

/// What was typed, taken apart: "1 jn 3:16-18 niv".
#[derive(Debug, Default, PartialEq)]
struct Typed {
    book: String,
    numbers: Vec<usize>,
    version: String,
}

/// Lower-case words and numbers. "1John3" is three of them.
fn tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut last = None;
    for c in text.to_lowercase().chars() {
        // Marks such as the vowel signs of Hindi are part of a word.
        let kind = if c.is_ascii_digit() { Some(true) } else if c.is_alphanumeric() || (!c.is_ascii() && !c.is_whitespace() && !"–—“”‘’«»".contains(c)) { Some(false) } else { None };
        match out.last_mut().filter(|_| kind.is_some() && kind == last) {
            Some(word) => word.push(c),
            None if kind.is_some() => out.push(c.to_string()),
            None => {}
        }
        last = kind;
    }
    out
}

fn take_apart(text: &str) -> Typed {
    let mut typed = Typed::default();
    let mut book: Vec<String> = vec![];
    for token in tokens(text).into_iter().take(20) {
        let number = token.parse::<usize>().ok().or_else(|| token.bytes().all(|b| b.is_ascii_digit()).then_some(usize::MAX));
        match number {
            // A number before the first word belongs to the book, as in "1 John".
            Some(_) if book.is_empty() => book.push(token),
            Some(number) if typed.version.is_empty() && typed.numbers.len() < 3 => typed.numbers.push(number),
            Some(_) => typed.version.push_str(&token),
            None if typed.numbers.is_empty() => book.push(token),
            None => typed.version.push_str(&token),
        }
    }
    typed.book = book.join(" ");
    typed
}

/// Books whose name, or a later word of it, starts like the text. "jo" finds Joshua before 1 John.
fn books<'a>(bible: &'a Value, text: &str) -> Vec<&'a Value> {
    let mut found = vec![];
    for book in list(&bible["books"]) {
        let words = tokens(ui::text(book, "name"));
        let at = if ui::text(book, "id") == text.replace(' ', "") { Some(0) } else { (0..words.len()).find(|at| words[*at..].join(" ").starts_with(text)) };
        if let Some(at) = at {
            found.push((at, book));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, book)| book).collect()
}

/// The version whose short name shares the longest beginning with the text.
fn version<'a>(bible: &'a Value, text: &str, preferred: u64) -> Option<&'a Value> {
    let versions = list(&bible["versions"]);
    let usual = versions.iter().find(|version| version["id"] == preferred).or(versions.first());
    let text: Vec<char> = text.chars().collect();
    let starts = |version: &Value, start: &str| tokens(ui::text(version, "name")).concat().starts_with(start);
    (1..=text.len().min(12))
        .rev()
        .find_map(|length| {
            let start: String = text[..length].iter().collect();
            usual.filter(|version| starts(version, &start)).or_else(|| versions.iter().find(|version| starts(version, &start)))
        })
        .or(usual)
}

/// Matching references. Chapters and verses that do not exist become the last ones that do.
fn references(bible: &Value, chapters: &Value, preferred: u64, query: &str) -> Vec<Value> {
    let typed = take_apart(query);
    let Some(version) = version(bible, &typed.version, preferred).filter(|_| !typed.book.is_empty()) else { return vec![] };
    let mut found = vec![];
    for book in books(bible, &typed.book).into_iter().take(10) {
        let id = ui::text(book, "id");
        let verses = list(&chapters[id]["verses"]);
        if verses.is_empty() {
            continue;
        }
        let mut numbers = typed.numbers.clone();
        if verses.len() == 1 && numbers.len() == 1 && numbers[0] > 1 {
            // "Jude 5" is verse 5 of the only chapter.
            numbers.insert(0, 1);
        }
        let chapter = numbers.first().copied().unwrap_or(1).clamp(1, verses.len());
        let last = verses[chapter - 1].as_u64().unwrap_or(1).max(1) as usize;
        let verse = numbers.get(1).map(|verse| (*verse).clamp(1, last));
        let end = verse.and_then(|verse| numbers.get(2).map(|end| (*end).min(last)).filter(|end| *end > verse));
        found.push(reference(version, id, ui::text(book, "name"), chapter, verse, end));
    }
    found
}

fn reference(version: &Value, book: &str, name: &str, chapter: usize, verse: Option<usize>, end: Option<usize>) -> Value {
    let (mut path, mut name) = (format!("{}.{chapter}", book.to_uppercase()), format!("{name} {chapter}"));
    if let Some(verse) = verse {
        let range = end.map_or(verse.to_string(), |end| format!("{verse}-{end}"));
        path.push_str(&format!(".{range}"));
        name.push_str(&format!(":{range}"));
    }
    json!({
        "name": name,
        "version": version["name"],
        "url": format!("{SITE}/bible/{}/{path}", version["id"]),
        "chapter": format!("{SITE}/bible/{}/{}.{chapter}", version["id"], book.to_uppercase()),
        "verses": [verse, end.or(verse)],
    })
}

/// Search results: a heading with a link to the verse, then its text.
fn results(html: &str, version: &Value) -> Result<Vec<Value>, String> {
    let select = |css: &str| Selector::parse(css).map_err(|_| "The page could not be read".to_owned());
    let (item, link, text) = (select("li")?, select("h2 a[href], h3 a[href]")?, select("p")?);
    let page = Html::parse_document(html);
    let line = |element: ElementRef, limit: usize| ui::clean_line(&element.text().collect::<String>(), limit);
    let mut found: Vec<Value> = vec![];
    for item in page.select(&item) {
        let Some(link) = item.select(&link).next() else { continue };
        let href = link.value().attr("href").unwrap_or_default();
        // "/bible/111/JHN.3.16.NIV"; the website may put a language in front.
        let Some((_, path)) = href.split_once("/bible/") else { continue };
        let mut parts = path.split(['/', '?', '#']);
        let (id, place) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        let place: Vec<_> = place.split('.').collect();
        let [book, chapter, verse, ..] = place.as_slice() else { continue };
        let (first, last) = verse.split_once('-').unwrap_or((verse, verse));
        let (Ok(chapter), Ok(first), Ok(last)) = (chapter.parse(), first.parse(), last.parse()) else { continue };
        if !id.bytes().all(|b| b.is_ascii_digit()) || !book.bytes().all(|b| b.is_ascii_alphanumeric()) || book.is_empty() {
            continue;
        }
        let mut entry = reference(version, book, "", chapter, Some(first), Some(last).filter(|last| *last > first));
        let name = line(link, 200);
        if name.is_empty() || found.iter().any(|old| old["url"] == entry["url"]) {
            continue;
        }
        entry["name"] = json!(name);
        entry["text"] = json!(item.select(&text).next().map(|text| line(text, 2000)).unwrap_or_default());
        found.push(entry);
    }
    Ok(found)
}

/// Collects the wanted verses of a chapter page.
struct Reader {
    /// First and last verse, or the whole chapter.
    wanted: Option<(usize, usize)>,
    numbers: bool,
    out: String,
    /// The break to write before the next words.
    pause: &'static str,
}

impl Reader {
    fn wants(&self, usfm: &str) -> bool {
        let Some((first, last)) = self.wanted else { return true };
        // Some versions join verses: "JHN.11.3+JHN.11.4".
        usfm.split('+').filter_map(|verse| verse.rsplit('.').next()?.parse::<usize>().ok()).any(|verse| (first..=last).contains(&verse))
    }

    fn write(&mut self, text: &str) {
        if text.trim().is_empty() && self.out.is_empty() {
            return;
        }
        if !text.trim().is_empty() {
            let pause = std::mem::take(&mut self.pause);
            if !self.out.is_empty() {
                self.out.push_str(pause);
            }
        }
        self.out.push_str(text);
    }

    fn rest(&mut self, pause: &'static str) {
        if pause.len() > self.pause.len() {
            self.pause = pause;
        }
    }

    fn read(&mut self, element: ElementRef, inside: bool) {
        // The names carry a prefix or suffix that changes with every release of the website.
        let names: Vec<&str> = element.value().classes().flat_map(|class| class.split('_')).collect();
        let is = |name: &str| names.contains(&name);
        if is("note") || (is("heading") && !inside) {
            return;
        }
        if is("label") {
            if inside && self.numbers {
                self.write(" ");
                self.write(&element.text().collect::<String>());
                self.write(" ");
            }
            return;
        }
        let line = names.iter().any(|name| {
            let level = name.trim_end_matches(|c: char| c.is_ascii_digit());
            matches!(level, "q" | "qc" | "qr" | "qm" | "li")
        });
        let block = !line && element.value().name() == "div" && !is("verse");
        self.rest(if line { "\n" } else if block { "\n\n" } else { "" });
        let inside = if is("verse") { self.wants(element.value().attr("data-usfm").unwrap_or_default()) } else { inside };
        for child in element.children() {
            match child.value() {
                Node::Text(text) if inside => self.write(text),
                Node::Element(_) => {
                    if let Some(child) = ElementRef::wrap(child) {
                        self.read(child, inside);
                    }
                }
                _ => {}
            }
        }
        self.rest(if line { "\n" } else if block { "\n\n" } else { "" });
    }
}

fn verses(html: &str, wanted: Option<(usize, usize)>, numbers: bool, breaks: bool) -> Result<String, String> {
    let chapter = Selector::parse("[class*=chapter][data-usfm]").map_err(|_| "The page could not be read")?;
    let page = Html::parse_document(html);
    let mut reader = Reader { wanted, numbers, out: String::new(), pause: "" };
    for chapter in page.select(&chapter).take(1) {
        reader.read(chapter, false);
    }
    let lines: Vec<_> = reader.out.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let text = lines.join("\n");
    let text = if breaks { text.trim().to_owned() } else { text.split_whitespace().collect::<Vec<_>>().join(" ") };
    if text.is_empty() { Err("bible.com shows no text for this reference in this version".into()) } else { Ok(ui::bounded(&text, 200_000)) }
}

fn formatted(format: &str, name: &str, version: &str, content: &str) -> String {
    let format = if format.trim().is_empty() { FORMAT } else { format };
    let mut out = String::new();
    let mut rest = format;
    // In one pass, so that braces in the text of a verse are left alone.
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = PLACEHOLDERS.iter().position(|known| rest.get(..known.len()).is_some_and(|start| start.eq_ignore_ascii_case(known)));
        match known {
            Some(index) => {
                out.push_str([name, version, content][index]);
                rest = &rest[PLACEHOLDERS[index].len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn valid_format(format: &str) -> bool {
    !formatted(format, "", "", "").contains(['{', '}'])
}

/// The saved choices, or the usual ones of the original.
fn choices(saved: &Value) -> Value {
    json!({
        "language": saved["language"].as_str().unwrap_or("eng"),
        "version": saved["version"],
        "refformat": saved["refformat"].as_str().unwrap_or(FORMAT),
        "versenumbers": saved["versenumbers"] == true,
        "linebreaks": saved["linebreaks"] != false,
    })
}

async fn data(ctx: &ExtensionContext, name: &str) -> Result<Arc<Value>, String> {
    shared::cached(ctx, &format!("{name}-9bfb0bcd.json"), &format!("{DATA}/{name}.json")).await
}

async fn bible(ctx: &ExtensionContext, language: &str) -> Result<Arc<Value>, String> {
    if language.is_empty() || !language.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
        return Err("Unknown language".into());
    }
    data(ctx, &format!("bible-{language}")).await
}

/// The chosen version, or the default of the language when it has no such version.
fn chosen_version(bible: &Value, choices: &Value) -> u64 {
    let known = list(&bible["versions"]).iter().find(|version| version["id"] == choices["version"]);
    known.map_or(&bible["default_version"], |version| &version["id"]).as_u64().unwrap_or(1)
}

async fn find(ctx: &ExtensionContext, command: &str, query: &str) -> Result<Vec<Value>, String> {
    if query.is_empty() {
        return Ok(vec![]);
    }
    let choices = choices(&sdk::read_store(ctx, STORE).await?);
    let bible = bible(ctx, ui::text(&choices, "language")).await?;
    let preferred = chosen_version(&bible, &choices);
    if command == "lookup-reference" {
        return Ok(references(&bible, &*data(ctx, "book-metadata").await?, preferred, query));
    }
    let version = version(&bible, "", preferred).ok_or("This language has no Bible version")?;
    let url = format!("{SITE}/search/bible?query={}&version_id={preferred}", sdk::encode_component(query));
    let reply = Request::get(url).header("Cookie", format!("version={preferred}")).follow().timeout(20).send().await?;
    results(&reply.success()?.text(), version)
}

async fn search(ctx: &ExtensionContext, command: &str, state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["rows"] = json!([]);
    state["error"] = Value::Null;
    match find(ctx, command, &query).await {
        Ok(rows) => state["rows"] = json!(rows),
        Err(error) => state["error"] = json!(error),
    }
}

fn list_view(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let mut rows = vec![];
    for (index, item) in list(&state["rows"]).iter().enumerate() {
        let title = format!("{} ({})", ui::text(item, "name"), ui::text(item, "version"));
        let open = view.action("View on YouVersion", "open", ui::text(item, "url"));
        let copy = view.action("Copy Content to Clipboard", "content", item.clone());
        shared::shortcut(&mut view, &copy, false, "enter");
        let name = view.action("Copy Reference", "copy", title.as_str());
        let link = view.action("Copy Link", "copy", ui::text(item, "url"));
        shared::shortcut(&mut view, &link, true, "c");
        rows.push(ui::list_item(&format!("r-{index}"), &title, ui::text(item, "text"), None, vec![open, copy, name, link]));
    }
    let lookup = command == "lookup-reference";
    let body = if let Some(error) = state["error"].as_str() {
        shared::trouble(&mut view, "The search did not work", error)
    } else if !rows.is_empty() {
        ui::section(&format!("Results ({})", rows.len()), rows)
    } else if query.is_empty() && lookup {
        shared::empty("Type a Bible reference", "For example John 3:16, 1 cor 13 or ps 23:1-3 esv.", &[])
    } else if query.is_empty() {
        shared::empty("Search the Bible", "Type a word or phrase.", &[])
    } else {
        shared::empty("Nothing found", if lookup { "Start with the name of a book in your chosen language." } else { "Try other words." }, &[])
    };
    let (title, hint) = if lookup {
        ("Look up Bible Reference", "Type the name of a chapter, verse or range of verses")
    } else {
        ("Search the Bible", "Type a word or phrase to search the Bible for")
    };
    let root = shared::search_list(&query, hint, vec![body]);
    shared::finish(view, state, title, root)
}

async fn copy_content(ctx: &ExtensionContext, item: &Value) -> CoreResult {
    let choices = choices(&sdk::read_store(ctx, STORE).await?);
    let page = Request::get(ui::text(item, "chapter")).follow().timeout(20).send().await?.success()?.text();
    let number = |index: usize| item["verses"][index].as_u64().map(|verse| verse as usize);
    let content = verses(&page, number(0).zip(number(1)), choices["versenumbers"] == true, choices["linebreaks"] == true)?;
    let (name, version) = (ui::text(item, "name"), ui::text(item, "version"));
    let text = formatted(ui::text(&choices, "refformat"), name, version, &content);
    ui::copy_text(ctx, &text, &format!("Copied {name} ({version})")).await
}

/// The settings form. `state["draft"]` holds choices that are not saved yet.
async fn settings_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let draft = state["draft"].clone();
    let loaded = tokio::try_join!(data(ctx, "languages"), bible(ctx, ui::text(&draft, "language")));
    let (languages, bible) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            let retry = view.action("Try Again", "retry", Value::Null);
            let root = shared::page("The list of versions could not be downloaded", &error, &[retry]);
            return Ok(shared::finish(view, state, "Set Bible Preferences", root));
        }
    };
    let languages = list(&languages).iter().map(|language| (ui::text(language, "id"), ui::text(language, "name")));
    let mut language = shared::choice("language", "Language", ui::text(&draft, "language"), languages);
    language["props"]["actionId"] = json!(view.callback("language", Value::Null));
    let versions: Vec<_> = list(&bible["versions"])
        .iter()
        .map(|version| (version["id"].to_string(), format!("{} – {}", ui::text(version, "name"), ui::text(version, "full_name"))))
        .collect();
    let versions = versions.iter().map(|(id, name)| (id.as_str(), name.as_str()));
    let save = view.submit("Save Preferences", "save", Value::Null);
    let fields = vec![
        language,
        shared::choice("version", "Version", &chosen_version(&bible, &draft).to_string(), versions),
        shared::field("TextArea", "refformat", "Reference Format", json!({"value": draft["refformat"], "placeholder": FORMAT})),
        ui::node("Form.Description", json!({"title": "", "text": "Copied verses use this format. {name}, {version} and {content} are filled in."}), vec![]),
        shared::field("Checkbox", "versenumbers", "Verse Numbers", json!({"label": "Include verse numbers in copied text", "value": draft["versenumbers"]})),
        shared::field("Checkbox", "linebreaks", "Line Breaks", json!({"label": "Keep line breaks in copied text", "value": draft["linebreaks"]})),
    ];
    let root = shared::form(&[save], fields);
    Ok(shared::finish(view, state, "Set Bible Preferences", root))
}

async fn save(ctx: &ExtensionContext, form: &Value) -> Result<Value, String> {
    let language = ui::text(form, "language").to_owned();
    let known = data(ctx, "languages").await?;
    if !list(&known).iter().any(|own| own["id"] == language) {
        return Err("Choose a language".into());
    }
    let bible = bible(ctx, &language).await?;
    let version = ui::text(form, "version").parse::<u64>().ok();
    let version = version.filter(|id| list(&bible["versions"]).iter().any(|own| own["id"] == *id)).ok_or("Choose a version")?;
    let format = ui::bounded(ui::text(form, "refformat"), 2000).replace("\r\n", "\n");
    if !valid_format(&format) {
        return Err("The format may only contain {name}, {version} and {content} in braces".into());
    }
    let format = if format.trim().is_empty() { FORMAT.to_owned() } else { format };
    let chosen = json!({
        "language": language,
        "version": version,
        "refformat": format,
        "versenumbers": form["versenumbers"] == true,
        "linebreaks": form["linebreaks"] == true,
    });
    let saved = chosen.clone();
    shared::change(ctx, STORE, move |data| {
        *data = saved;
        Ok(())
    })
    .await?;
    Ok(chosen)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN if command == "set-preferences" => {
            *state = json!({"draft": choices(&sdk::read_store(ctx, STORE).await?)});
            return settings_view(ctx, state).await;
        }
        RUN => {
            *state = json!({});
            shared::typed(payload, state, 300);
        }
        SEARCH => {
            if command == "search-bible" {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            shared::typed(payload, state, 300);
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::basic(ctx, &verb, &data).await {
                return done;
            }
            let form = &payload["formValues"];
            match verb.as_str() {
                "content" => return copy_content(ctx, &data).await,
                "language" => {
                    // The versions of the new language, with its usual one chosen.
                    state["draft"]["language"] = form["value"].clone();
                    state["draft"]["version"] = Value::Null;
                    return settings_view(ctx, state).await;
                }
                "save" => {
                    state["draft"] = save(ctx, form).await?;
                    return Ok(shared::with_toast(settings_view(ctx, state).await?, "Preferences saved", true));
                }
                _ if command == "set-preferences" => return settings_view(ctx, state).await,
                "retry" => {}
                _ => return Ok(list_view(command, state)),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    search(ctx, command, state).await;
    Ok(list_view(command, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bible() -> Value {
        json!({
            "books": [{"id": "jos", "name": "Joshua"}, {"id": "sng", "name": "Song of Solomon"}, {"id": "jhn", "name": "John"}, {"id": "1jn", "name": "1 John"}, {"id": "jud", "name": "Jude"}, {"id": "ioa", "name": "От Иоанна"}],
            "default_version": 111,
            "versions": [{"id": 1, "name": "KJV"}, {"id": 59, "name": "ESV"}, {"id": 110, "name": "NIRV"}, {"id": 111, "name": "NIV"}],
        })
    }

    fn found(query: &str) -> Vec<String> {
        let chapters = json!({"jos": {"verses": [18]}, "sng": {"verses": [17, 17]}, "jhn": {"verses": [51, 25, 36]}, "1jn": {"verses": [10, 29]}, "jud": {"verses": [25]}, "ioa": {"verses": [51]}});
        references(&bible(), &chapters, 111, query).iter().map(|r| format!("{} {}", ui::text(r, "name"), ui::text(r, "version"))).collect()
    }

    #[test]
    fn references_are_understood_however_they_are_typed() {
        for (query, first) in [
            ("john 3:16", "John 3:16 NIV"),
            ("JOHN3 16–18 esv", "John 3:16-18 ESV"),
            ("1john2", "1 John 2 NIV"),
            ("1jn 1.9 k", "1 John 1:9 KJV"),
            ("solomon 2", "Song of Solomon 2 NIV"),
            ("song of s", "Song of Solomon 1 NIV"),
            ("john 99:99", "John 3:36 NIV"),
            ("john 3:16-2", "John 3:16 NIV"),
            ("john 0:0", "John 1:1 NIV"),
            ("jude 5", "Jude 1:5 NIV"),
            ("иоан 1:1", "От Иоанна 1:1 NIV"),
            ("john 1 nirv", "John 1 NIRV"),
            ("john 1 nix", "John 1 NIV"),
            ("john 99999999999999999999999", "John 3 NIV"),
        ] {
            assert_eq!(found(query).first().map(String::as_str), Some(first), "{query}");
        }
        assert_eq!(found("jo"), ["Joshua 1 NIV", "John 1 NIV", "1 John 1 NIV"]);
        for nothing in ["", "😀", "xyz 1", ":", &"я".repeat(5000)] {
            assert!(found(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn links_name_version_book_and_verses() {
        let version = json!({"id": 111, "name": "NIV"});
        let place = reference(&version, "jhn", "John", 3, Some(16), Some(18));
        assert_eq!(place["url"], "https://www.bible.com/bible/111/JHN.3.16-18");
        assert_eq!(place["chapter"], "https://www.bible.com/bible/111/JHN.3");
    }

    const CHAPTER: &str = "<div class='x_chapter' data-usfm='JHN.1'><div class='x_label'>1</div><div class='x_s1'><span class='x_heading'>Title</span></div>\
        <div class='x_p'><span class='x_verse' data-usfm='JHN.1.1'><span class='x_label'>1</span><span class='x_content'>One {a} </span><span class='x_note'><span class='x_label'>#</span><span class='x_body'>note</span></span><span class='x_content'>end. </span></span>\
        <span class='x_verse' data-usfm='JHN.1.2'><span class='x_label'>2</span><span class='x_wj'><span class='x_content'>Два 😀</span></span></span></div>\
        <div class='x_p'><span class='x_verse' data-usfm='JHN.1.2'></span></div>\
        <div class='x_q1'><span class='x_verse' data-usfm='JHN.1.3+JHN.1.4'><span class='x_label'>3-4</span><span class='x_content'>Three,</span></span></div>\
        <div class='x_q2'><span class='x_verse' data-usfm='JHN.1.3+JHN.1.4'><span class='x_content'>four.</span></span></div></div>";

    #[test]
    fn only_the_wanted_verses_are_read() {
        assert_eq!(verses(CHAPTER, Some((1, 1)), false, true).unwrap(), "One {a} end.");
        assert_eq!(verses(CHAPTER, Some((2, 4)), false, true).unwrap(), "Два 😀\n\nThree,\nfour.");
        assert_eq!(verses(CHAPTER, None, true, false).unwrap(), "1 One {a} end. 2 Два 😀 3-4 Three, four.");
        assert_eq!(verses(CHAPTER, Some((4, 4)), false, false).unwrap(), "Three, four.");
        assert!(verses(CHAPTER, Some((9, 9)), false, true).is_err() && verses("", None, false, true).is_err());
    }

    #[test]
    fn search_results_skip_other_links() {
        let page = "<ol><li><h2><a href='/bible/111/JHN.3.16.NIV'>John 3:16</a></h2><p>For <b>God</b></p><a href='/bible/compare/JHN.3.16'>Compare</a></li>\
            <li><h2><a href='/de/bible/111/1JN.4.8-9.NIV?x'>1 John 4:8-9</a></h2></li><li><h2><a href='/bible/compare/JHN.3.16'>no</a></h2></li><li><h2><a href='/app'>App</a></h2></li></ol>";
        let rows = results(page, &json!({"id": 111, "name": "NIV"})).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["name"], &rows[0]["text"]), (&json!("John 3:16"), &json!("For God")));
        assert_eq!(rows[1]["url"], "https://www.bible.com/bible/111/1JN.4.8-9");
    }

    #[test]
    fn formats_are_filled_in_once() {
        assert_eq!(formatted("{Name} [{VERSION}] {content}", "John 1:1", "NIV", "a {name} b"), "John 1:1 [NIV] a {name} b");
        assert_eq!(formatted(" ", "n", "v", "c"), "n (v)\n\nc");
        for (format, valid) in [("{name}", true), ("plain ж😀", true), ("{nam}", false), ("{", false), ("}", false), ("{ж😀}", false)] {
            assert_eq!(valid_format(format), valid, "{format}");
        }
    }
}
