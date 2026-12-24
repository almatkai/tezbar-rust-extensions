//! Flashcards: cards written in Markdown, with tags, a quiz, and import and export.
use crate::shared::{self, array, list, ACT, MORE, RUN, SEARCH};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "flashcards";
const CARD_LIMIT: usize = 50_000;
/// Marks the row of cards that have no tag. A real tag cannot contain a space.
const UNTAGGED: &str = "no tag";
/// Words for "correct" that may stand before the number of the right option.
const CORRECT: [&str; 10] =
    ["correct", "true", "richtig", "correcto", "正确", "सही", "правильно", "صحيح", "correto", "corretto"];

const STANDARD: &str = "Which planet is the largest?\n==\nJupiter\n#astronomy #planets";
const CHOICE: &str = "How many legs does a spider have?\n==<\n1: Six\n2: Eight\n3: Ten\n--\ncorrect: 2\n#biology";

fn is_word(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_' || is_mark(c))
}

/// Vowel signs of Indic scripts and combining accents, which belong to the letter before them.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{900}'..='\u{903}' | '\u{93a}'..='\u{94f}' | '\u{d00}'..='\u{d03}' | '\u{d3e}'..='\u{d4d}')
}

/// Tags of a line that holds nothing else.
fn tag_line(line: &str) -> Option<Vec<String>> {
    let tags: Option<Vec<_>> =
        line.split_whitespace().map(|part| part.strip_prefix('#').filter(|t| is_word(t)).map(str::to_lowercase)).collect();
    tags.filter(|tags| !tags.is_empty()).map(unique)
}

fn unique(tags: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = vec![];
    for tag in tags {
        if !kept.contains(&tag) {
            kept.push(tag);
        }
    }
    kept
}

/// Takes the last line away when it holds tags, or "-" for a card without tags.
fn split_tags(text: &str) -> (String, Vec<String>) {
    let text = text.trim();
    let (body, last) = text.rsplit_once('\n').unwrap_or(("", text));
    if last.trim() == "-" {
        return (body.trim().into(), vec![]);
    }
    match tag_line(last) {
        Some(tags) => (body.trim().into(), tags),
        None => (text.into(), vec![]),
    }
}

/// "2: Eight" as (2, "Eight").
fn numbered(line: &str) -> Option<(u64, &str)> {
    let (number, text) = line.trim().split_once(':')?;
    Some((number.trim().parse().ok()?, text.trim())).filter(|(_, text)| !text.is_empty())
}

fn correct_option(line: &str) -> Option<u64> {
    let (word, number) = line.trim().split_once([':', '：'])?;
    let word = word.trim().to_lowercase();
    // "doğru" is compared separately: its capital form may use a dotted I.
    (CORRECT.contains(&word.as_str()) || word == "doğru").then(|| number.trim().parse().ok())?
}

/// Reads one card. The result has no id, progress or date yet.
fn parse_card(text: &str) -> Result<Value, String> {
    if text.len() > CARD_LIMIT {
        return Err("A card can hold at most 50,000 bytes".into());
    }
    let (body, tags) = split_tags(&text.replace("\r\n", "\n"));
    let lines: Vec<&str> = body.lines().collect();
    let separator = lines.iter().position(|line| matches!(line.trim(), "==" | "==<"));
    let at = separator.ok_or("Put a line with == between the question and the answer, or ==< before options")?;
    // A line of three hyphens separates cards in an export. Three stars draw the same line.
    let join = |lines: &[&str]| {
        let lines: Vec<_> = lines.iter().map(|line| if line.trim() == "---" { "***" } else { line }).collect();
        lines.join("\n").trim().to_owned()
    };
    let front = join(&lines[..at]);
    let rest = &lines[at + 1..];
    if front.is_empty() {
        return Err("The question is missing. Write it above the == line.".into());
    }
    if lines[at].trim() == "==" {
        let back = join(rest);
        if back.is_empty() {
            return Err("The answer is missing. Write it below the == line.".into());
        }
        return Ok(json!({"type": "standard", "front": front, "back": back, "tags": tags}));
    }
    let end = rest.iter().position(|line| line.trim() == "--").ok_or("Put a line with -- after the options")?;
    let options: Vec<_> = rest[..end].iter().filter_map(|line| numbered(line)).collect();
    let mut numbers: Vec<_> = options.iter().map(|o| o.0).collect();
    numbers.sort_unstable();
    numbers.dedup();
    if options.len() < 2 || numbers.len() != options.len() {
        return Err("Write at least two options with different numbers, such as 1: Six".into());
    }
    let correct = rest[end + 1..].iter().find_map(|line| correct_option(line)).ok_or("Name the right option, such as correct: 2")?;
    if !numbers.contains(&correct) {
        return Err(format!("There is no option {correct}"));
    }
    let options: Vec<_> = options.iter().map(|(id, text)| json!({"id": id, "text": text})).collect();
    Ok(json!({"type": "multiple-choice", "front": front, "options": options, "correctOption": correct, "tags": tags}))
}

/// "- **front** — back"
fn bullet(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix(['-', '*'])?.trim_start().strip_prefix("**")?;
    let (front, back) = rest.split_once("**")?;
    let back = back.trim_start().strip_prefix(['—', '–', '-', ':'])?.trim();
    let front = front.trim();
    (!front.is_empty() && !back.is_empty()).then_some((front, back))
}

/// Reads many cards. Also says how many blocks looked like cards but were wrong.
fn parse_many(text: &str) -> (Vec<Value>, usize) {
    let (mut cards, mut wrong) = (vec![], 0);
    let text = text.replace("\r\n", "\n");
    let mut block = String::new();
    for line in text.lines().chain(["---"]) {
        if line.trim() != "---" {
            block.push_str(line);
            block.push('\n');
            continue;
        }
        if block.lines().any(|line| matches!(line.trim(), "==" | "==<")) {
            match parse_card(&block) {
                Ok(card) => cards.push(card),
                Err(_) => wrong += 1,
            }
        } else {
            let (body, tags) = split_tags(&block);
            cards.extend(body.lines().filter_map(bullet).map(|(front, back)| {
                json!({"type": "standard", "front": front, "back": back, "tags": tags.clone()})
            }));
        }
        block.clear();
    }
    (cards, wrong)
}

fn is_choice(card: &Value) -> bool {
    card["type"] == "multiple-choice"
}

fn tags_of(card: &Value) -> Vec<&str> {
    list(&card["tags"]).iter().filter_map(Value::as_str).collect()
}

fn hashed(card: &Value) -> String {
    tags_of(card).iter().map(|tag| format!("#{tag}")).collect::<Vec<_>>().join(" ")
}

fn serialize(card: &Value) -> String {
    let front = ui::text(card, "front");
    let body = if is_choice(card) {
        let options: String =
            list(&card["options"]).iter().map(|o| format!("{}: {}\n", o["id"], ui::text(o, "text"))).collect();
        format!("{front}\n==<\n{options}--\ncorrect: {}", card["correctOption"])
    } else {
        format!("{front}\n==\n{}", ui::text(card, "back"))
    };
    let tags = hashed(card);
    format!("{body}\n{}", if tags.is_empty() { "-" } else { &tags })
}

fn serialize_all(cards: &[Value]) -> String {
    cards.iter().map(serialize).collect::<Vec<_>>().join("\n---\n") + "\n"
}

/// The first line of a question without Markdown signs, for a row title.
fn plain_title(markdown: &str) -> String {
    let line = markdown.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let line = line.trim().trim_start_matches(['#', '>']).trim_start();
    let mut out = String::new();
    let mut rest = line;
    // [text](address) and ![text](address) become "text".
    while let Some(start) = rest.find('[') {
        let link = rest[start..].find("](").and_then(|middle| {
            let after = start + middle + 2;
            rest[after..].find(')').map(|end| (start + middle, after + end + 1))
        });
        let Some((text_end, end)) = link else { break };
        out.push_str(rest[..start].trim_end_matches('!'));
        out.push_str(&rest[start + 1..text_end]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    ui::clean_line(&out.replace("**", "").replace("__", "").replace("~~", "").replace(['`', '*'], ""), 300)
}

fn status(card: &Value) -> &'static str {
    match ui::text(card, "progress") {
        "correct" => "Correct",
        "wrong" => "Wrong",
        _ => "New",
    }
}

fn options_markdown(card: &Value, reveal: bool) -> String {
    let lines = list(&card["options"]).iter().map(|option| {
        let right = reveal && option["id"] == card["correctOption"];
        let line = format!("**{}.** {}", option["id"], ui::text(option, "text"));
        if right { format!("{line} ✓") } else { line }
    });
    lines.collect::<Vec<_>>().join("\n\n")
}

fn answer_markdown(card: &Value) -> String {
    if is_choice(card) {
        format!("## Options\n\n{}", options_markdown(card, true))
    } else {
        format!("## Answer\n\n{}", ui::text(card, "back"))
    }
}

fn find<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    list(&data["cards"]).iter().find(|card| ui::text(card, "id") == id)
}

async fn add_cards(ctx: &ExtensionContext, cards: Vec<Value>) -> Result<(), String> {
    shared::change(ctx, STORE, move |data| {
        let now = shared::now();
        let stored = array(data, "cards");
        for mut card in cards {
            card["id"] = json!(shared::new_id());
            card["progress"] = json!("unanswered");
            card["createdAt"] = json!(now);
            stored.push(card);
        }
        Ok(())
    })
    .await
}

fn syntax_help(fields: &mut Vec<Value>) {
    fields.push(shared::description("Question and answer", STANDARD));
    fields.push(shared::description("Multiple choice", CHOICE));
}

fn create_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Create Flashcard", "create", Value::Null);
    let props = json!({"required": true, "placeholder": "Question\n==\nAnswer\n#tag"});
    let mut fields = vec![shared::field("TextArea", "markdown", "Card", props)];
    syntax_help(&mut fields);
    fields.push(shared::description("Tags", "Tags are optional. They go on the last line, each with a # in front."));
    shared::finish(view, state, "Create Flashcard", shared::form(None, &[submit], fields))
}

fn import_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Import Flashcards", "import", Value::Null);
    let from_file = state["mode"] == "file";
    let change = view.callback("mode", Value::Null);
    let mode = if from_file { "file" } else { "paste" };
    let mut menu = shared::field("Dropdown", "mode", "Source", json!({"value": mode, "actionId": change}));
    menu["children"] = json!([("paste", "Pasted Text"), ("file", "Markdown File")]
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])));
    let source = if from_file {
        let props = json!({"required": true, "allowMultipleSelection": false, "canChooseDirectories": false});
        shared::field("FilePicker", "filePath", "File", props)
    } else {
        shared::field("TextArea", "markdown", "Cards", json!({"required": true, "placeholder": "Paste cards here"}))
    };
    let mut fields = vec![menu, source];
    syntax_help(&mut fields);
    fields.push(shared::description("Several cards", "Put a line with --- between two cards."));
    shared::finish(view, state, "Import Flashcards", shared::form(None, &[submit], fields))
}

fn saved_view(state: &mut Value, title: &str, body: &str, button: &str) -> Value {
    let mut view = View::default();
    let again = view.action(button, "start", Value::Null);
    shared::finish(view, state, title, shared::page(title, body, &[again]))
}

fn export_view(data: &Value, state: &mut Value) -> Value {
    const PREVIEW: usize = 200_000;
    let mut view = View::default();
    let cards = list(&data["cards"]);
    if cards.is_empty() {
        let page = shared::page("Nothing to export", "Create a flashcard first.", &[]);
        return shared::finish(view, state, "Export Flashcards", page);
    }
    let copy = view.action("Copy to Clipboard", "copy-all", Value::Null);
    let save = view.action("Save to Downloads", "save-file", Value::Null);
    shared::shortcut(&mut view, &save, false, "s");
    let text = serialize_all(cards);
    let preview = ui::bounded(&text, PREVIEW);
    let more = if preview.len() < text.len() { "\n\nThe preview is cut. The export is complete." } else { "" };
    // An indented block cannot be closed by anything a card contains.
    let block: String = preview.lines().map(|line| format!("    {line}\n")).collect();
    let markdown = format!("# {} to export\n\n{block}{more}", shared::count(cards.len(), "card"));
    shared::finish(view, state, "Export Flashcards", shared::detail(&markdown, &[copy, save]))
}

fn card_row(view: &mut View, card: &Value) -> Value {
    let id = ui::text(card, "id");
    let actions = vec![
        view.action("Edit Flashcard", "edit-form", id),
        view.action("Edit Tags", "tags-form", id),
        view.action("Delete", "delete", id),
        view.action("Delete All", "delete-all", Value::Null),
        view.action("Refresh List", "refresh", Value::Null),
    ];
    for (action, key) in actions.iter().zip(["e", "t", "d", "", "r"]) {
        if !key.is_empty() {
            shared::shortcut(view, action, false, key);
        }
    }
    let kind = if is_choice(card) { "Multiple choice" } else { "Question and answer" };
    let label = |title: &str, text: &str| shared::label("List.Item.Detail", title, text);
    let created = shared::local_time(card["createdAt"].as_i64().unwrap_or(0), "%Y-%m-%d");
    let mut facts = vec![label("Type", kind), label("Status", status(card))];
    if !tags_of(card).is_empty() {
        facts.push(label("Tags", &hashed(card)));
    }
    facts.push(label("Created", &created));
    let markdown = format!("{}\n\n{}", ui::text(card, "front"), answer_markdown(card));
    let detail = json!({
        "markdown": ui::bounded(&markdown, 8000),
        "metadata": ui::node("List.Item.Detail.Metadata", json!({}), facts),
    });
    let mut row = ui::list_item(id, &plain_title(ui::text(card, "front")), "", Some(status(card)), actions);
    row["children"] = json!([ui::node("List.Item.Detail", detail, vec![])]);
    row
}

fn cards_view(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let tag = state["tag"].as_str().map(str::to_owned);
    let query = ui::text(state, "query").to_owned();
    let matching: Vec<_> = list(&data["cards"])
        .iter()
        .filter(|card| match tag.as_deref() {
            None => true,
            Some(UNTAGGED) => tags_of(card).is_empty(),
            Some(tag) => tags_of(card).contains(&tag),
        })
        .filter(|card| shared::contains(&serialize(card), &query))
        .collect();
    let limit = shared::limit(state);
    let mut rows: Vec<_> = matching.iter().take(limit).map(|card| card_row(&mut view, card)).collect();
    if rows.is_empty() {
        let (title, hint) = if query.trim().is_empty() {
            ("No flashcards", "Write one with Create Flashcard.")
        } else {
            ("No matching flashcards", "Try another word or tag.")
        };
        rows.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let mut root = shared::search_list(&query, "Search flashcards", rows);
    root["props"]["isShowingDetail"] = json!(!matching.is_empty());
    root["props"]["pagination"] = json!({"hasMore": matching.len() > limit, "pageSize": shared::PAGE});
    let title = match tag.as_deref() {
        None => "Flashcards".to_owned(),
        Some(UNTAGGED) => "Cards without tags".to_owned(),
        Some(tag) => format!("#{tag}"),
    };
    if tag.is_some() {
        root["props"]["backActionId"] = json!(view.callback("all-tags", Value::Null));
    }
    shared::finish(view, state, &title, root)
}

fn tag_counts(cards: &[Value]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for tag in cards.iter().flat_map(tags_of) {
        *counts.entry(tag).or_default() += 1;
    }
    counts
}

fn tags_view(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let cards = list(&data["cards"]);
    let query = ui::text(state, "query").to_owned();
    let mut sections = vec![];
    let counts = tag_counts(cards);
    let shown = counts.iter().filter(|(tag, _)| shared::contains(&format!("#{tag}"), &query)).take(1000);
    let rows: Vec<_> = shown
        .map(|(tag, amount)| {
            let show = view.action("Show Cards", "show-tag", *tag);
            ui::list_item(tag, &format!("#{tag}"), "", Some(&shared::count(*amount, "card")), vec![show])
        })
        .collect();
    if !rows.is_empty() {
        sections.push(ui::section("Tags", rows));
    }
    let untagged = cards.iter().filter(|card| tags_of(card).is_empty()).count();
    if untagged > 0 && shared::contains("Cards without tags", &query) {
        let show = view.action("Show Cards", "show-tag", UNTAGGED);
        let row = ui::list_item(UNTAGGED, "Cards without tags", "", Some(&shared::count(untagged, "card")), vec![show]);
        sections.push(ui::section("Untagged", vec![row]));
    }
    if sections.is_empty() {
        let (title, hint) = if query.trim().is_empty() {
            ("No tags yet", "Add tags on the last line of a card, such as #biology.")
        } else {
            ("No matching tags", "Try another word.")
        };
        sections.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    shared::finish(view, state, "Tags", shared::search_list(&query, "Search tags", sections))
}

fn form_view(data: &Value, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let back = Some(view.callback("close-form", Value::Null));
    let id = ui::text(&state["form"], "id").to_owned();
    let card = find(data, &id).ok_or("That flashcard no longer exists")?;
    if state["form"]["kind"] == "edit" {
        let submit = view.submit("Save Flashcard", "save-card", id);
        let field = shared::field("TextArea", "markdown", "Card", json!({"required": true, "defaultValue": serialize(card)}));
        return Ok(shared::finish(view, state, "Edit Flashcard", shared::form(back, &[submit], vec![field])));
    }
    let submit = view.submit("Save Tags", "save-tags", id);
    let known: Vec<_> = tag_counts(list(&data["cards"])).keys().take(200).map(|tag| format!("#{tag}")).collect();
    let known = if known.is_empty() { "No tags yet".into() } else { known.join("  ") };
    let fields = vec![
        shared::description("Card", &plain_title(ui::text(card, "front"))),
        shared::field("TextField", "tags", "Tags", json!({"defaultValue": hashed(card), "placeholder": "#biology #school"})),
        shared::description("Used so far", &known),
        shared::description("", "Separate tags with spaces or commas. Leave the field empty to remove all tags."),
    ];
    Ok(shared::finish(view, state, "Edit Tags", shared::form(back, &[submit], fields)))
}

/// Tags typed with or without "#", separated by spaces or commas.
fn typed_tags(raw: &str) -> Result<Vec<String>, String> {
    let parts = raw.split(|c: char| c.is_whitespace() || c == ',').map(|t| t.trim_start_matches('#').to_lowercase());
    let tags: Vec<_> = parts.filter(|tag| !tag.is_empty()).collect();
    if let Some(bad) = tags.iter().find(|tag| !is_word(tag)) {
        return Err(format!("\"{}\" is not a tag. Use letters, digits and _.", ui::clean_line(bad, 100)));
    }
    Ok(unique(tags))
}

fn quiz_menu(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let cards = list(&data["cards"]);
    let amount = |name: &str| cards.iter().filter(|card| status(card) == name).count();
    if cards.is_empty() {
        let empty = ui::empty("List.EmptyView", "No flashcards", "Write one with Create Flashcard.", &[]);
        return shared::finish(view, state, "Quiz", ui::node("List", json!({}), vec![empty]));
    }
    let modes = [
        ("wrong", "Wrong cards", "Cards you did not know last time", amount("Wrong")),
        ("new", "New cards", "Cards you have not been asked yet", amount("New")),
        ("all", "All cards", "Everything in random order", cards.len()),
    ];
    let mut rows = vec![];
    for (id, title, subtitle, total) in modes {
        let actions = if total > 0 { vec![view.action("Start Quiz", "quiz", id)] } else { vec![] };
        rows.push(ui::list_item(id, title, subtitle, Some(&shared::count(total, "card")), actions));
    }
    let tags = tag_counts(cards).len();
    if tags > 0 {
        let choose = view.action("Choose Tags", "quiz-tags", Value::Null);
        rows.push(ui::list_item("tags", "By tag", "Cards with the tags you choose", Some(&shared::count(tags, "tag")), vec![choose]));
    }
    let title = format!("{} correct, {} wrong, {} new", amount("Correct"), amount("Wrong"), amount("New"));
    shared::finish(view, state, "Quiz", ui::node("List", json!({}), vec![ui::section(&title, rows)]))
}

fn quiz_tags(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let back = Some(view.callback("start", Value::Null));
    let submit = view.submit("Start Quiz", "quiz", "tags");
    let counts = tag_counts(list(&data["cards"]));
    let mut picker = shared::field("TagPicker", "tags", "Tags", json!({"required": true}));
    let options = counts.iter().take(1000).map(|(tag, amount)| {
        ui::node("Form.TagPicker.Item", json!({"value": tag, "title": format!("#{tag} ({amount})")}), vec![])
    });
    picker["children"] = options.collect();
    let hint = shared::description("", "Cards with at least one of these tags are asked.");
    shared::finish(view, state, "Choose Tags", shared::form(back, &[submit], vec![picker, hint]))
}

fn start_quiz(data: &Value, state: &mut Value, mode: &str, values: &Value) -> CoreResult {
    let wanted: Vec<_> = list(&values["tags"]).iter().filter_map(Value::as_str).collect();
    let chosen = |card: &&Value| match mode {
        "wrong" => status(card) == "Wrong",
        "new" => status(card) == "New",
        "tags" => tags_of(card).iter().any(|tag| wanted.contains(tag)),
        _ => true,
    };
    let mut queue: Vec<_> = list(&data["cards"]).iter().filter(chosen).map(|card| card["id"].clone()).collect();
    if queue.is_empty() {
        return Err(if mode == "tags" { "Choose at least one tag" } else { "There are no such cards now" }.into());
    }
    shared::shuffle(&mut queue);
    state["quiz"] = json!({"queue": queue, "position": 0, "right": 0, "wrong": 0});
    Ok(quiz_view(data, state))
}

fn quiz_view(data: &Value, state: &mut Value) -> Value {
    let quiz = state["quiz"].clone();
    let mut view = View::default();
    let position = quiz["position"].as_u64().unwrap_or(0) as usize;
    let total = list(&quiz["queue"]).len();
    let Some(id) = quiz["queue"][position].as_str() else {
        let (right, wrong) = (quiz["right"].as_u64().unwrap_or(0), quiz["wrong"].as_u64().unwrap_or(0));
        let percent = (right * 100).checked_div(right + wrong).unwrap_or(0);
        let mut actions = vec![];
        if list(&data["cards"]).iter().any(|card| status(card) == "Wrong") {
            actions.push(view.action("Quiz Wrong Cards", "quiz", "wrong"));
        }
        actions.push(view.action("Choose Another Quiz", "start", Value::Null));
        let markdown = format!("# Quiz finished\n\n**{right} of {} correct ({percent}%)**", right + wrong);
        return shared::finish(view, state, "Quiz", shared::detail(&markdown, &actions));
    };
    let mut actions = vec![];
    let heading = format!("**Card {} of {total}**\n\n", position + 1);
    let mut markdown;
    match find(data, id) {
        None => {
            markdown = format!("{heading}This card was deleted.");
            actions.push(view.action("Next Card", "next", Value::Null));
        }
        Some(card) => {
            markdown = format!("{heading}{}\n\n---\n\n", ui::text(card, "front"));
            if let Some(picked) = quiz["picked"].as_u64() {
                let right = card["correctOption"] == picked;
                let verdict = if right { "Correct".into() } else { format!("Wrong. You chose {picked}.") };
                markdown.push_str(&format!("{}\n\n**{verdict}**", options_markdown(card, true)));
                actions.push(view.action("Next Card", "next", Value::Null));
            } else if is_choice(card) {
                markdown.push_str(&options_markdown(card, false));
                for (index, option) in list(&card["options"]).iter().enumerate().take(50) {
                    let title = format!("{}: {}", option["id"], plain_title(ui::text(option, "text")));
                    let id = view.action(&ui::bounded(&title, 200), "pick", option["id"].clone());
                    if index < 9 {
                        shared::shortcut(&mut view, &id, false, &(index + 1).to_string());
                    }
                    actions.push(id);
                }
            } else if quiz["revealed"] == true {
                markdown.push_str(ui::text(card, "back"));
                actions.push(view.action("I Knew It", "judge", true));
                actions.push(view.action("I Did Not Know It", "judge", false));
                shared::shortcut(&mut view, &actions[0], false, "right");
                shared::shortcut(&mut view, &actions[1], false, "left");
            } else {
                markdown.push_str("*Think of the answer, then show it.*");
                actions.push(view.action("Show Answer", "reveal", Value::Null));
            }
        }
    }
    actions.push(view.action("End Quiz", "start", Value::Null));
    shared::finish(view, state, "Quiz", shared::detail(&markdown, &actions))
}

/// Stores whether the current card was known and counts it.
async fn judge(ctx: &ExtensionContext, state: &mut Value, right: bool) -> Result<(), String> {
    let position = state["quiz"]["position"].as_u64().unwrap_or(0) as usize;
    let id = state["quiz"]["queue"][position].clone();
    shared::change(ctx, STORE, move |data| {
        if let Some(card) = array(data, "cards").iter_mut().find(|card| card["id"] == id) {
            card["progress"] = json!(if right { "correct" } else { "wrong" });
        }
        Ok(())
    })
    .await?;
    let score = &mut state["quiz"][if right { "right" } else { "wrong" }];
    *score = json!(score.as_u64().unwrap_or(0) + 1);
    Ok(())
}

fn next(state: &mut Value) {
    let quiz = &mut state["quiz"];
    quiz["position"] = json!(quiz["position"].as_u64().unwrap_or(0) + 1);
    quiz["picked"] = Value::Null;
    quiz["revealed"] = json!(false);
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    if state["form"].is_object() {
        return form_view(&data, state);
    }
    Ok(match command {
        "create-card" => create_view(state),
        "import-cards" => import_view(state),
        "export-cards" => export_view(&data, state),
        "quiz" if state["quiz"].is_object() => quiz_view(&data, state),
        "quiz" => quiz_menu(&data, state),
        "tags" if state["tag"].is_null() => tags_view(&data, state),
        _ => cards_view(&data, state),
    })
}

async fn done(ctx: &ExtensionContext, command: &str, state: &mut Value, message: &str) -> CoreResult {
    state["form"] = Value::Null;
    Ok(shared::with_toast(show(ctx, command, state).await?, message, true))
}

async fn import(ctx: &ExtensionContext, state: &mut Value, values: &Value) -> CoreResult {
    let text = if state["mode"] == "file" {
        shared::read_text(shared::picked(&values["filePath"]).ok_or("Choose a Markdown file")?).await?
    } else {
        ui::text(values, "markdown").to_owned()
    };
    let (cards, wrong) = parse_many(&text);
    let skipped = match wrong {
        0 => String::new(),
        n => format!(" {} could not be read and {} left out.", shared::count(n, "card"), if n == 1 { "was" } else { "were" }),
    };
    if cards.is_empty() {
        return Err(format!("No flashcards were found.{skipped}"));
    }
    let message = format!("{} imported.{skipped}", shared::count(cards.len(), "card"));
    add_cards(ctx, cards).await?;
    Ok(saved_view(state, "Import finished", &message, "Import More"))
}

async fn save_file(ctx: &ExtensionContext) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let stem = format!("flashcards-{}", chrono::Local::now().format("%Y-%m-%d"));
    let path = shared::write_new(shared::downloads()?, &stem, "md", serialize_all(list(&data["cards"]))).await?;
    Ok(ui::toast("Flashcards saved", &path.to_string_lossy(), true))
}

async fn edit(ctx: &ExtensionContext, id: &str, change: Value) -> Result<(), String> {
    let id = id.to_owned();
    shared::change(ctx, STORE, move |data| {
        let card = array(data, "cards").iter_mut().find(|card| ui::text(card, "id") == id);
        let card = card.ok_or("That flashcard no longer exists")?;
        // A new text may turn options into an answer or the other way round.
        let mut updated = if change["type"].is_null() { card.clone() } else { json!({}) };
        for key in ["id", "progress", "createdAt"] {
            updated[key] = card[key].clone();
        }
        for (key, value) in change.as_object().into_iter().flatten() {
            updated[key] = value.clone();
        }
        *card = updated;
        Ok(())
    })
    .await
}

async fn delete(ctx: &ExtensionContext, command: &str, state: &mut Value, id: Option<&str>) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let sure = match id {
        Some(id) => {
            let Some(card) = find(&data, id) else { return show(ctx, command, state).await };
            let title = plain_title(ui::text(card, "front"));
            shared::confirm(ctx, "Delete this flashcard?", &title, "Delete").await?
        }
        None => {
            let amount = shared::count(list(&data["cards"]).len(), "card");
            let message = format!("{amount} will be deleted for good. Export them first to keep a copy.");
            shared::confirm(ctx, "Delete all flashcards?", &message, "Delete All").await?
        }
    };
    if !sure {
        return Ok(sdk::unchanged());
    }
    let id = id.map(str::to_owned);
    shared::change(ctx, STORE, move |data| {
        array(data, "cards").retain(|card| id.as_deref().is_some_and(|id| ui::text(card, "id") != id));
        Ok(())
    })
    .await?;
    done(ctx, command, state, "Deleted").await
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, command, state).await };
    let id = data.as_str().unwrap_or_default().to_owned();
    let form = &payload["formValues"];
    match verb.as_str() {
        "create" => {
            let card = parse_card(ui::text(form, "markdown"))?;
            let title = plain_title(ui::text(&card, "front"));
            add_cards(ctx, vec![card]).await?;
            return Ok(saved_view(state, "Flashcard saved", &title, "Create Another Flashcard"));
        }
        "import" => return import(ctx, state, form).await,
        "copy-all" => {
            let data = sdk::read_store(ctx, STORE).await?;
            return ui::copy_text(ctx, &serialize_all(list(&data["cards"])), "Flashcards copied").await;
        }
        "save-file" => return save_file(ctx).await,
        "delete" => return delete(ctx, command, state, Some(&id)).await,
        "delete-all" => return delete(ctx, command, state, None).await,
        "save-card" => {
            edit(ctx, &id, parse_card(ui::text(form, "markdown"))?).await?;
            return done(ctx, command, state, "Flashcard updated").await;
        }
        "save-tags" => {
            edit(ctx, &id, json!({"tags": typed_tags(ui::text(form, "tags"))?})).await?;
            return done(ctx, command, state, "Tags saved").await;
        }
        "quiz-tags" => return Ok(quiz_tags(&sdk::read_store(ctx, STORE).await?, state)),
        "quiz" => return start_quiz(&sdk::read_store(ctx, STORE).await?, state, &id, form),
        "mode" => state["mode"] = form["value"].clone(),
        "edit-form" => state["form"] = json!({"kind": "edit", "id": id}),
        "tags-form" => state["form"] = json!({"kind": "tags", "id": id}),
        "close-form" => state["form"] = Value::Null,
        "show-tag" => {
            // The typed text searched the tags, not the cards behind them.
            state["tag"] = data;
            state["query"] = json!("");
            state["limit"] = Value::Null;
        }
        "all-tags" => {
            state["tag"] = Value::Null;
            state["query"] = json!("");
        }
        "start" => state["quiz"] = Value::Null,
        "reveal" => state["quiz"]["revealed"] = json!(true),
        "pick" => {
            let stored = sdk::read_store(ctx, STORE).await?;
            let position = state["quiz"]["position"].as_u64().unwrap_or(0) as usize;
            let card = state["quiz"]["queue"][position].as_str().and_then(|id| find(&stored, id));
            if let Some(card) = card {
                judge(ctx, state, card["correctOption"] == data).await?;
                state["quiz"]["picked"] = data;
            }
        }
        "judge" => {
            judge(ctx, state, data == true).await?;
            next(state);
        }
        "next" => next(state),
        _ => {}
    }
    show(ctx, command, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN | SEARCH => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 5000));
            state["limit"] = Value::Null;
            show(ctx, command, state).await
        }
        MORE => {
            state["limit"] = json!(shared::limit(state) + shared::PAGE);
            show(ctx, command, state).await
        }
        ACT => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_examples_of_the_forms_are_valid() {
        let card = parse_card(STANDARD).unwrap();
        assert_eq!(card, json!({"type": "standard", "front": "Which planet is the largest?", "back": "Jupiter", "tags": ["astronomy", "planets"]}));
        let card = parse_card(&CHOICE.replace('\n', "\r\n")).unwrap();
        assert_eq!((&card["correctOption"], &card["options"][1]), (&json!(2), &json!({"id": 2, "text": "Eight"})));
        assert_eq!(card["tags"], json!(["biology"]));
    }

    #[test]
    fn tags_and_the_word_correct_work_in_other_languages() {
        for word in ["Richtig", "ПРАВИЛЬНО", "正确", "सही", "doğru", "TRUE"] {
            let card = parse_card(&format!("Вопрос 😀\n==<\n1: да\n2: нет\n--\n{word}: 2\n#Язык #हिंदी #a_1 #язык")).unwrap();
            assert_eq!((&card["correctOption"], &card["tags"]), (&json!(2), &json!(["язык", "हिंदी", "a_1"])), "{word}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (text, reason) in [
            ("", "=="),
            ("only a question", "=="),
            ("==\nanswer", "question is missing"),
            ("question\n==\n#tag", "answer is missing"),
            ("q\n==<\n1: a\n2: b", "--"),
            ("q\n==<\n1: a\n1: b\n--\ncorrect: 1", "two options"),
            ("q\n==<\n1: a\n2: b\n--\ncorrect: 3", "no option 3"),
            ("q\n==<\n1: a\n2: b\n--\n", "correct: 2"),
        ] {
            let error = parse_card(text).unwrap_err();
            assert!(error.contains(reason), "{text:?}: {error}");
        }
        assert!(parse_card(&"x".repeat(CARD_LIMIT + 1)).is_err());
    }

    #[test]
    fn an_export_can_be_imported_again() {
        let texts = [
            STANDARD.to_owned(),
            CHOICE.to_owned(),
            "Two\nlines\n==\n**bold**\n\n---\n\n- item\n\n#hash is the last line\n-".into(),
            "q\n==\nends with\n#nottag\n-".into(),
        ];
        let cards: Vec<_> = texts.iter().map(|text| parse_card(text).unwrap()).collect();
        assert_eq!(cards[3]["back"], "ends with\n#nottag");
        assert_eq!(parse_many(&serialize_all(&cards)), (cards, 0));
    }

    #[test]
    fn word_lists_become_cards_and_prose_is_ignored() {
        let text = "# My notes\n\nSome text - here.\n\n- **дом** — house\n- **cat** - Katze\n* **no answer** —\n#words\n---\nq\n==\n---\nq\n==\na";
        let (cards, wrong) = parse_many(text);
        assert_eq!((cards.len(), wrong), (3, 1));
        assert_eq!(cards[0], json!({"type": "standard", "front": "дом", "back": "house", "tags": ["words"]}));
        assert_eq!(parse_many("just\nprose"), (vec![], 0));
    }

    #[test]
    fn titles_lose_their_markdown() {
        assert_eq!(plain_title("\n## What is **`Rust`**?\nmore"), "What is Rust?");
        assert_eq!(plain_title("![pic](https://a/b) and [link](x) [y"), "pic and link [y");
        assert_eq!(plain_title("snake_case 😀"), "snake_case 😀");
        assert_eq!(plain_title(""), "");
    }

    #[test]
    fn typed_tags_are_cleaned() {
        assert_eq!(typed_tags(" #Bio, school  БИО #bio ").unwrap(), ["bio", "school", "био"]);
        assert!(typed_tags("").unwrap().is_empty());
        assert!(typed_tags("c++").is_err());
    }
}
