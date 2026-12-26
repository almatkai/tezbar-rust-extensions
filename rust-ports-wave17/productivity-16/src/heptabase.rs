//! Cards, journals, PDFs and whiteboards of Heptabase, through the service it offers for AI apps.
//!
//! `signin` holds the tokens, `mcp` asks the service and `markup` reads its answers. A screen has a
//! `kind`; while the browser is open for the sign-in it also has `waiting`, the name of the attempt.
mod markup;
mod mcp;
mod signin;

use crate::{dates, kit::{self, array, text, After, App, Choice, Fault, Page, Row, View}, net::part};
use chrono::{Days, NaiveDate};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TYPES: [(&str, &str); 6] = [("all", "All Types"), ("card", "Cards"), ("pdfCard", "PDFs"), ("mediaCard", "Media"), ("journal", "Journals"), ("highlightElement", "Highlights")];
/// Under this name the chosen type is kept.
const TYPE: &str = "type";
const FOUND: [&str; 8] = ["card", "journal", "pdfCard", "videoCard", "audioCard", "imageCard", "highlightElement", "mediaCard"];
/// The kinds of a whiteboard, and the section in which they are listed.
const PARTS: [(&str, &str); 10] = [
    ("section", "Sections"),
    ("card", "Cards"),
    ("textElement", "Text Elements"),
    ("mindmap", "Mindmaps"),
    ("imageCard", "Media"),
    ("videoCard", "Media"),
    ("audioCard", "Media"),
    ("pdfCard", "Media"),
    ("mediaCard", "Media"),
    ("highlightElement", "Highlights"),
];
const PDF_PAGES: u64 = 10;
const LONGEST: i64 = 92;
const MOST_TEXT: usize = 300_000;

struct Heptabase;

/// The first characters of a text as one line.
fn start(raw: &str, most: usize) -> String {
    kit::line(raw).chars().take(most).collect()
}

fn icon(kind: &str) -> Value {
    kit::glyph(match kind {
        "card" => "📄",
        "pdfCard" => "📕",
        "mediaCard" | "videoCard" => "🎬",
        "audioCard" => "🎧",
        "imageCard" => "🖼",
        "journal" => "📅",
        "highlightElement" => "🖍",
        "whiteboard" => "🧩",
        "section" => "📁",
        "textElement" => "🔤",
        "mindmap" => "🌳",
        _ => "⚪",
    })
}

/// The page of an object in the web app. It needs the space from the settings.
fn page_of(screen: &Value, kind: &str, id: &str) -> Option<String> {
    let space = text(screen, "space");
    let kind = if kind == "whiteboard" { kind } else { "card" };
    (!space.is_empty() && !id.is_empty()).then(|| format!("https://app.heptabase.com/{}/{kind}/{}", part(space), part(id)))
}

fn open(view: &mut View, screen: &Value, kind: &str, id: &str) -> Option<String> {
    let action = view.action("Open in Heptabase", "open", page_of(screen, kind, id)?);
    kit::key(view, "o");
    Some(action)
}

fn titled<'a>(title: &'a str, fallback: &'a str) -> &'a str {
    if title.trim().is_empty() { fallback } else { title }
}

/// Up to `most` words or phrases that commas separate.
fn phrases(query: &str, most: usize) -> Vec<&str> {
    query.split(',').map(str::trim).filter(|part| !part.is_empty()).take(most).collect()
}

async fn journals(ctx: &ExtensionContext, screen: &Value) -> Result<Vec<Value>, Fault> {
    let answer = mcp::call(ctx, "get_journal_range", json!({"startDate": screen["from"], "endDate": screen["to"]}), None).await?;
    let entries: Vec<Value> = markup::list(&answer, &["journal"]).into_iter().map(|entry| json!({"id": entry.id, "date": kit::line(titled(&entry.title, &entry.id)), "content": kit::plain(&entry.content, MOST_TEXT)})).collect();
    if entries.is_empty() && !answer.trim().is_empty() {
        let period = format!("{} – {}", text(screen, "from"), text(screen, "to"));
        return Ok(vec![json!({"id": "", "date": period, "content": kit::plain(&answer, MOST_TEXT)})]);
    }
    Ok(entries)
}

/// The whiteboards of a search. The service answers in JSON or in tags.
fn boards(answer: &str) -> Vec<Value> {
    let board = |id: String, name: &str, about: &str| json!({"id": id, "name": kit::line(name), "about": kit::line(about)});
    let boards: Vec<Value> = match serde_json::from_str::<Value>(answer) {
        Ok(found) => {
            let all = if found.is_array() { array(&found) } else { array(&found["whiteboards"]) };
            all.iter().map(|one| board(kit::id(&one["id"]), titled(text(one, "name"), text(one, "title")), text(one, "description"))).collect()
        }
        Err(_) => markup::whiteboards(answer).into_iter().map(|(id, name, about)| board(id, &name, &about)).collect(),
    };
    boards.into_iter().filter(|board| !text(board, "id").is_empty()).take(kit::MOST).collect()
}

/// The objects of a whiteboard in the order of their sections.
fn pieces(answer: &str) -> Vec<Value> {
    let kinds = PARTS.map(|(kind, _)| kind);
    let place = |kind: &str| PARTS.iter().position(|(name, _)| *name == kind).unwrap_or(PARTS.len());
    let mut all = markup::list(answer, &kinds);
    // Media stay together in the order of the whiteboard.
    let section = |kind: &str| PARTS.get(place(kind)).map_or("", |(_, section)| section);
    let first = |kind: &str| PARTS.iter().position(|(_, name)| *name == section(kind));
    all.sort_by_key(|one| first(&one.kind));
    all.into_iter().map(|one| json!({"id": one.id, "kind": one.kind, "section": section(&one.kind), "title": kit::line(&one.title), "content": kit::plain(&one.content, 20_000)})).collect()
}

/// The first line of a card is its title and needs the sign of a heading.
fn with_title(content: &str) -> String {
    let content = content.trim();
    if content.starts_with("# ") { content.to_owned() } else { format!("# {content}") }
}

/// Two typed days as a period that Heptabase accepts.
fn period(screen: &mut Value, payload: &Value) -> Result<(NaiveDate, NaiveDate), Fault> {
    kit::typed(screen, payload);
    let mut errors = vec![];
    let mut day = |name: &str| {
        let day = dates::day(kit::entry(payload, name), dates::now());
        if day.is_none() {
            errors.push((name.to_owned(), "Write the day as 2027-01-31, or as yesterday or last monday".to_owned()));
        }
        day
    };
    let (from, to) = (day("startDate"), day("endDate"));
    if let (Some(from), Some(to)) = (from, to) {
        let days = to.signed_duration_since(from).num_days();
        if days < 0 {
            errors.push(("endDate".into(), "The end has to be after the start".into()));
        } else if days > LONGEST {
            errors.push(("endDate".into(), format!("Heptabase gives at most {LONGEST} days at once")));
        }
    }
    kit::check(screen, errors)?;
    from.zip(to).ok_or_else(Fault::unknown)
}

async fn add(ctx: &ExtensionContext, screen: &Value, content: &str) -> Result<(&'static str, &'static str), Fault> {
    if screen["kind"] == "create" {
        mcp::call(ctx, "save_to_note_card", json!({"content": with_title(content)}), Some("Look for the card in Heptabase before you save it again.")).await?;
        return Ok(("Card created", "The note card is saved in Heptabase."));
    }
    mcp::call(ctx, "append_to_journal", json!({"content": content}), Some("Look at today's journal in Heptabase before you add the text again.")).await?;
    Ok(("Added to the journal", "The text is in today's journal of Heptabase."))
}

fn writing(screen: &Value, view: &mut View) -> Page {
    let card = screen["kind"] == "create";
    let (title, button, name, about) = if card {
        ("Save to Note Card", "Save Card", "Card Content", "The first line becomes the title of the card. Empty lines separate blocks.")
    } else {
        ("Append to Journal", "Add to Journal", "Journal Content", "The text is added to today's journal, which is created if it does not exist yet. Empty lines separate blocks.")
    };
    let hint = if card { "# Title of the card\n\nIts text in Markdown" } else { "Text in Markdown" };
    let fields = vec![kit::field("TextArea", "content", name, screen, json!(""), json!({"placeholder": hint, "enableMarkdown": true})), kit::describe("", about)];
    // Also a submit action, because only those know what was typed.
    let actions = vec![view.submit(button, "write", Value::Null), view.submit("Add Text from Clipboard", "paste-in", Value::Null), sign_out(view)];
    Page::new(title, kit::form(fields, actions))
}

fn period_form(title: &str, button: &str, screen: &Value, view: &mut View) -> Page {
    let day = |id: &str, title: &str, key: &str| kit::field("DatePicker", id, title, screen, screen[key].clone(), json!({"type": "date", "placeholder": "2027-01-31, yesterday or last monday"}));
    let about = format!("Heptabase gives at most {LONGEST} days at once.");
    let fields = vec![day("startDate", "Start Date", "from"), day("endDate", "End Date", "to"), kit::describe("", &about)];
    Page::new(title, kit::form(fields, vec![view.submit(button, "period", Value::Null), sign_out(view)]))
}

fn sign_out(view: &mut View) -> String {
    view.action("Sign Out of Heptabase", "sign-out", Value::Null)
}

fn draw_search(screen: &Value, view: &mut View) -> Page {
    let (again, out) = (kit::refresh(view), sign_out(view));
    let rows = array(&screen["rows"]).iter().enumerate().map(|(index, row)| {
        let (id, kind, title, content) = (text(row, "id"), text(row, "kind"), text(row, "title"), text(row, "content"));
        let title = if title.is_empty() { start(content, 50) } else { title.to_owned() };
        let mut actions = vec![];
        let link = open(view, screen, kind, id);
        let media = matches!(kind, "pdfCard" | "mediaCard");
        if media {
            actions.extend(link.clone());
        }
        if id.is_empty() {
            actions.push(view.action("View Full Content", "push", json!({"kind": "text", "title": title, "content": content})));
        } else if kind == "pdfCard" {
            actions.push(view.action("View PDF Text", "push", json!({"kind": "pdf", "id": id, "title": title, "from": 1})));
        } else if link.is_none() || !media {
            actions.push(view.action("View Full Content", "push", json!({"kind": "object", "id": id, "type": kind, "title": title})));
        }
        if !media {
            actions.extend(link);
        }
        actions.push(kit::copy(view, "Copy Title", &title, "Title copied"));
        kit::key(view, "c");
        if !id.is_empty() {
            actions.push(kit::copy(view, "Copy ID", id, "ID copied"));
        }
        actions.extend([again.clone(), out.clone()]);
        Row { id: &format!("{index}-{id}"), title: &title, subtitle: &start(content, 200), icon: icon(kind), accessories: vec![kit::note(kind)], actions }.build()
    });
    let query = text(screen, "query").trim();
    let (title, message) = if query.is_empty() { ("Search Your Knowledge Base", "Heptabase searches by meaning. Up to three questions can be separated with commas.") } else { ("No Results Found", "Try other words or another type.") };
    let rows = kit::rows_or(rows.collect(), title, message, &[again.clone(), out.clone()]);
    Page::new("Search Heptabase", kit::list(rows, kit::searched("Search Heptabase, separate questions with commas", screen, false)))
}

fn draw_boards(screen: &Value, view: &mut View) -> Page {
    let (again, out) = (kit::refresh(view), sign_out(view));
    let rows = array(&screen["rows"]).iter().map(|row| {
        let (id, name) = (text(row, "id"), titled(text(row, "name"), "Untitled Whiteboard"));
        let mut actions: Vec<String> = open(view, screen, "whiteboard", id).into_iter().collect();
        actions.push(view.action("View Whiteboard Objects", "push", json!({"kind": "whiteboard", "local": true, "id": id, "title": name})));
        actions.push(kit::copy(view, "Copy Name", name, "Name copied"));
        kit::key(view, "c");
        actions.push(kit::copy(view, "Copy ID", id, "ID copied"));
        actions.extend([again.clone(), out.clone()]);
        Row { id, title: name, subtitle: text(row, "about"), icon: icon("whiteboard"), accessories: vec![], actions }.build()
    });
    let (title, message) = if text(screen, "query").trim().is_empty() { ("Search Whiteboards", "Up to five words can be separated with commas.") } else { ("No Whiteboards Found", "Try other words.") };
    let rows = kit::rows_or(rows.collect(), title, message, &[again.clone(), out.clone()]);
    Page::new("Search Whiteboards", kit::list(rows, kit::searched("Search whiteboards, separate words with commas", screen, false)))
}

fn piece(row: &Value, board: Option<&String>, again: &str, screen: &Value, view: &mut View) -> Value {
    let (id, kind, title, content) = (text(row, "id"), text(row, "kind"), text(row, "title"), text(row, "content"));
    let mut actions = vec![];
    let short = |most| start(content, most);
    let (shown, subtitle) = match kind {
        "section" => (titled(title, "Untitled Section").to_owned(), short(60)),
        "card" if title.is_empty() => (short(50), String::new()),
        "textElement" => (if title.is_empty() { short(50) } else { title.to_owned() }, short(80)),
        "mindmap" => (titled(title, "Mindmap").to_owned(), short(60)),
        "highlightElement" => (titled(&short(80), "Highlight").to_owned(), String::new()),
        _ => (titled(title, kind).to_owned(), short(60)),
    };
    let whole = json!({"kind": "object", "id": id, "type": kind, "title": shown});
    match kind {
        "section" => {
            actions.push(kit::copy(view, "Copy Title", title, "Title copied"));
            actions.push(kit::copy(view, "Copy ID", id, "ID copied"));
        }
        "textElement" | "mindmap" | "highlightElement" => actions.push(kit::copy(view, "Copy Content", content, "Content copied")),
        "pdfCard" => actions.push(view.action("View PDF Text", "push", json!({"kind": "pdf", "id": id, "title": shown, "from": 1}))),
        "card" => {
            actions.push(view.action("View Card", "push", whole));
            actions.extend(open(view, screen, kind, id));
            actions.push(kit::copy(view, "Copy Title", title, "Title copied"));
            actions.push(kit::copy(view, "Copy Content Preview", content, "Content copied"));
        }
        _ => actions.push(view.action("View Media", "push", whole)),
    }
    if kind.ends_with("Card") {
        actions.extend(open(view, screen, kind, id));
    }
    actions.extend(board.cloned());
    actions.push(again.to_owned());
    Row { id: &format!("{kind}-{id}"), title: &shown, subtitle: &subtitle, icon: icon(kind), accessories: vec![], actions }.build()
}

fn draw_board(screen: &Value, view: &mut View) -> Page {
    let title = titled(text(screen, "title"), "Whiteboard");
    let board = page_of(screen, "whiteboard", text(screen, "id")).map(|page| view.action("Open Whiteboard", "open", page));
    let again = kit::refresh(view);
    if array(&screen["rows"]).is_empty() {
        let raw = text(screen, "raw");
        let actions = board.into_iter().chain([kit::copy(view, "Copy Raw Content", raw, "Content copied"), again]).collect();
        let body = if raw.trim().is_empty() { "This whiteboard is empty.".to_owned() } else { format!("Heptabase described this whiteboard in its own way:\n\n{}", kit::prose(&raw.chars().take(4000).collect::<String>())) };
        return Page::new(title, kit::detail(&format!("# {}\n\n{body}", ui::escape_markdown(title)), &[], actions));
    }
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", text(row, "title"), text(row, "content")));
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for row in rows {
        let (name, item) = (text(row, "section"), piece(row, board.as_ref(), &again, screen, view));
        match sections.last_mut() {
            Some((last, items)) if *last == name => items.push(item),
            _ => sections.push((name, vec![item])),
        }
    }
    let sections = sections.into_iter().map(|(name, items)| ui::section(name, items)).collect();
    let children = kit::rows_or(sections, "Nothing Found", "No object holds all of these words.", std::slice::from_ref(&again));
    Page::new(title, kit::list(children, kit::searched("Search this whiteboard", screen, more)))
}

fn draw_pdf(screen: &Value, view: &mut View) -> Page {
    let (id, from, total) = (text(screen, "id"), screen["from"].as_u64().unwrap_or(1), screen["total"].as_u64());
    let mut actions: Vec<String> = open(view, screen, "pdfCard", id).into_iter().collect();
    let title = ui::escape_markdown(&kit::line(titled(text(screen, "title"), "PDF")));
    let Some(body) = screen["content"].as_str() else {
        actions.push(kit::refresh(view));
        let how = "Heptabase has not read this PDF yet. Open it once in Heptabase, then come back and refresh.";
        return Page::new("PDF Not Read Yet", kit::detail(&format!("# {title}\n\n{how}"), &[kit::fact("Status", "Not read yet")], actions));
    };
    let to = from.saturating_add(PDF_PAGES - 1);
    if total.is_none_or(|total| to < total) {
        actions.push(view.action(&format!("Next {PDF_PAGES} Pages"), "pages", to.saturating_add(1)));
    }
    if from > 1 {
        actions.push(view.action(&format!("Previous {PDF_PAGES} Pages"), "pages", from.saturating_sub(PDF_PAGES).max(1)));
    }
    actions.push(kit::copy(view, "Copy Content", body, "Content copied"));
    kit::key(view, "c");
    actions.push(kit::refresh(view));
    let to = total.map_or(to, |total| to.min(total));
    let facts = [kit::fact("Pages", format!("{from} – {to}")), kit::fact("Total Pages", total.map(|total| total.to_string()).unwrap_or_default())];
    let body = if body.is_empty() { "These pages hold no text." } else { body };
    Page::new(format!("PDF Pages {from} – {to}"), kit::detail(&format!("# {title}\n\n{body}"), &facts, actions))
}

fn draw_entries(screen: &Value, view: &mut View) -> Page {
    let back = view.action("Choose Other Days", "back", Value::Null);
    let again = kit::refresh(view);
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", text(row, "date"), text(row, "content")));
    let rows = rows.into_iter().map(|row| {
        let (id, date, content) = (text(row, "id"), text(row, "date"), text(row, "content"));
        let mut actions = vec![view.action("View Full Entry", "push", json!({"kind": "text", "title": date, "content": content, "id": id}))];
        actions.extend(open(view, screen, "journal", id));
        actions.push(kit::copy(view, "Copy Content", content, "Content copied"));
        kit::key(view, "c");
        actions.extend([back.clone(), again.clone()]);
        Row { id: &format!("{date}-{id}"), title: date, subtitle: titled(&start(content, 100), "Empty journal"), icon: icon("journal"), accessories: vec![], actions }.build()
    });
    let period = format!("{} – {}", text(screen, "from"), text(screen, "to"));
    let rows = kit::rows_or(rows.collect(), "No Journal Entries Found", &period, &[back.clone(), again.clone()]);
    Page::new(period, kit::list(rows, kit::searched("Search these entries", screen, more)))
}

/// All entries of a period as one text.
fn digest(screen: &Value) -> (String, String) {
    let entries = array(&screen["rows"]);
    let mut whole = format!("# {}\n\n**Period:** {} to {}\n\n---\n\n", text(screen, "title"), text(screen, "from"), text(screen, "to"));
    for entry in entries {
        whole.push_str(&format!("## {}\n\n{}\n\n---\n\n", text(entry, "date"), titled(text(entry, "content"), "*(No content)*")));
    }
    if entries.is_empty() {
        whole.push_str("*No journal entries found for this period.*");
    }
    let raw: Vec<String> = entries.iter().map(|entry| format!("{}:\n{}", text(entry, "date"), text(entry, "content"))).collect();
    (whole, raw.join("\n\n---\n\n"))
}

fn draw_review(screen: &Value, view: &mut View) -> Page {
    let (today, out) = (text(screen, "to"), sign_out(view));
    let mut preset = |title: &str, name: &str, key: &str| {
        let from = text(screen, key);
        let actions = vec![view.action("Start Review", "push", json!({"kind": "digest", "from": from, "to": today, "title": name})), out.clone()];
        Row { id: key, title, subtitle: &format!("{from} – {today}"), icon: icon("journal"), accessories: vec![], actions }.build()
    };
    let presets = vec![preset("Last 7 Days", "Weekly Review (Last 7 Days)", "week"), preset("Last 30 Days", "Monthly Review (Last 30 Days)", "month")];
    let actions = vec![view.action("Select Dates", "push", json!({"kind": "days"})), out.clone()];
    let custom = Row { id: "custom", title: "Custom Date Range", subtitle: "Choose the days yourself", icon: kit::glyph("✏"), accessories: vec![], actions }.build();
    Page::new("Review Journals", kit::list(vec![ui::section("Presets", presets), ui::section("Custom", vec![custom])], json!({"searchBarPlaceholder": "Choose a period"})))
}

fn draw_text(screen: &Value, view: &mut View) -> Page {
    let (id, kind, title, content) = (text(screen, "id"), text(screen, "type"), text(screen, "title"), text(screen, "content"));
    let mut actions: Vec<String> = open(view, screen, kind, id).into_iter().collect();
    if screen["kind"] == "object" && !title.is_empty() {
        actions.push(view.action("Find Similar Notes", "push", json!({"kind": "search", "server": true, "query": title})));
        kit::key(view, "f");
    }
    actions.push(kit::copy(view, "Copy Content", content, "Content copied"));
    if screen["kind"] == "text" {
        actions.push(kit::copy(view, "Copy Title", title, "Title copied"));
    } else {
        actions.push(kit::refresh(view));
    }
    Page::new(titled(title, "Heptabase"), kit::detail(titled(content, "No content"), &[], actions))
}

fn draw_waiting(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.action("Cancel Sign-In", "cancel", Value::Null), kit::copy(view, "Copy Sign-In Address", text(screen, "address"), "Address copied")];
    let mut root = kit::detail("# Continue in your browser\n\nSign in to Heptabase there and allow the access. This window goes on by itself afterwards.", &[], actions);
    root["props"]["isLoading"] = json!(true);
    Page::new("Sign In to Heptabase", root)
}

impl App for Heptabase {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "create-heptabase-card" => json!({"kind": "create"}),
            "search-heptabase" => json!({"kind": "search", "server": true, "query": ""}),
            "get-journal-range" => json!({"kind": "range"}),
            "search-whiteboards" => json!({"kind": "whiteboards", "server": true, "query": ""}),
            "review-journals" => json!({"kind": "review"}),
            _ => {
                let content = text(&payload["argumentValues"], "content");
                json!({"kind": "append", "send": !content.trim().is_empty(), "values": {"content": content}})
            }
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["waiting"].is_string() {
            return Ok(());
        }
        screen["space"] = json!(kit::pref(payload, "spaceId"));
        signin::ready(ctx).await?;
        let kind = text(screen, "kind").to_owned();
        let query = text(screen, "query").trim().to_owned();
        match kind.as_str() {
            "append" if screen["send"] == true => {
                // Only this once: a refresh after an error shows the form with the text instead.
                screen["send"] = json!(false);
                let content = kit::plain(text(&screen["values"], "content"), MOST_TEXT);
                add(ctx, screen, &content).await.map_err(|fault| if fault.help.is_empty() { fault.with("Edit the Text", "edit", Value::Null) } else { fault })?;
                screen["sent"] = json!(true);
            }
            "search" | "whiteboards" if query.is_empty() => screen["rows"] = json!([]),
            "search" => {
                if screen[TYPE].is_null() {
                    screen[TYPE] = json!(kit::remembered(ctx, TYPE).await.filter(|kept| TYPES.iter().any(|(name, _)| name == kept)).unwrap_or_else(|| "all".into()));
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                let types: Vec<&str> = Some(text(screen, TYPE)).filter(|kind| *kind != "all").into_iter().collect();
                let answer = mcp::call(ctx, "semantic_search_objects", json!({"queries": phrases(&query, 3), "resultObjectTypes": types}), None).await?;
                let mut rows: Vec<Value> = markup::list(&answer, &FOUND)
                    .into_iter()
                    .take(kit::MOST)
                    .map(|one| json!({"id": one.id, "kind": one.kind, "title": kit::line(&one.title), "content": start(&one.content, 200)}))
                    .collect();
                if rows.is_empty() && !answer.trim().is_empty() {
                    rows.push(json!({"id": "", "kind": "card", "title": "Search Results", "content": kit::plain(&answer, MOST_TEXT)}));
                }
                screen["rows"] = json!(rows);
            }
            "whiteboards" => {
                tokio::time::sleep(Duration::from_millis(300)).await;
                screen["rows"] = json!(boards(&mcp::call(ctx, "search_whiteboards", json!({"keywords": phrases(&query, 5)}), None).await?));
            }
            "whiteboard" => {
                let answer = mcp::call(ctx, "get_whiteboard_with_objects", json!({"whiteboardId": screen["id"]}), None).await?;
                screen["rows"] = json!(pieces(&answer));
                screen["raw"] = json!(kit::plain(&answer, MOST_TEXT));
            }
            "object" => {
                let kind = match text(screen, "type") {
                    known @ ("journal" | "videoCard" | "audioCard" | "imageCard" | "highlightElement" | "textElement" | "section") => known,
                    _ => "card",
                };
                let answer = mcp::call(ctx, "get_object", json!({"objectId": screen["id"], "objectType": kind}), None).await?;
                let (title, content) = markup::one(&answer).map_or((String::new(), answer), |one| (one.title, one.content));
                if !title.is_empty() {
                    screen["title"] = json!(kit::line(&title));
                }
                screen["content"] = json!(kit::plain(&content, MOST_TEXT));
            }
            "pdf" => {
                let from = screen["from"].as_u64().unwrap_or(1);
                let answer = mcp::call(ctx, "get_pdf_pages", json!({"pdfCardId": screen["id"], "startPageNumber": from, "endPageNumber": from.saturating_add(PDF_PAGES - 1)}), None).await?;
                let pdf = markup::pdf(&answer);
                screen["content"] = json!(pdf.text.map(|text| kit::plain(&text, MOST_TEXT)));
                screen["total"] = json!(pdf.total);
                screen["title"] = json!(kit::line(&pdf.title));
            }
            "entries" | "digest" => screen["rows"] = json!(journals(ctx, screen).await?),
            "range" | "review" | "days" if screen["to"].is_null() => {
                let today = dates::now().date();
                let ago = |days| json!(today.checked_sub_days(Days::new(days)).unwrap_or(today).to_string());
                (screen["to"], screen["week"], screen["month"]) = (ago(0), ago(7), ago(30));
                screen["from"] = if kind == "days" { ago(0) } else { ago(7) };
            }
            _ => {}
        }
        Ok(())
    }

    async fn tick(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> bool {
        let Some(result) = screen["waiting"].as_str().and_then(signin::outcome) else { return false };
        screen["waiting"] = Value::Null;
        match result {
            Ok(()) => kit::refill(self, ctx, payload, screen).await,
            Err(reason) => screen["fault"] = signin::needed(&reason).json(),
        }
        true
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = Choice { tooltip: "Filter by Type", key: TYPE, selected: titled(text(screen, TYPE), "all"), reload: true, keep: Some(TYPE) };
        (screen["kind"] == "search" && !screen["waiting"].is_string()).then(|| choice.build(view, &kit::options(&TYPES)))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["waiting"].is_string() {
            return draw_waiting(screen, view);
        }
        match text(screen, "kind") {
            "search" => draw_search(screen, view),
            "whiteboards" => draw_boards(screen, view),
            "whiteboard" => draw_board(screen, view),
            "object" | "text" => draw_text(screen, view),
            "pdf" => draw_pdf(screen, view),
            "entries" => draw_entries(screen, view),
            "range" => period_form("Get Journal Range", "Get Journals", screen, view),
            "days" => period_form("Custom Review", "Start Review", screen, view),
            "review" => draw_review(screen, view),
            "digest" => {
                let (whole, raw) = digest(screen);
                let actions = vec![kit::copy(view, "Copy All for AI", &whole, "Review copied"), kit::copy(view, "Copy Raw Content", &raw, "Content copied"), kit::refresh(view)];
                Page::new(text(screen, "title"), kit::detail(&whole, &[], actions))
            }
            _ if screen["sent"] == true => {
                let markdown = format!("# Added to today's journal\n\n{}", kit::prose(text(&screen["values"], "content")));
                Page::new("Append to Journal", kit::detail(&markdown, &[], vec![view.action("Add More", "write-more", Value::Null)]))
            }
            _ => writing(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => {
                let (attempt, address) = signin::begin(ctx).await?;
                (screen["fault"], screen["waiting"], screen["address"]) = (Value::Null, json!(attempt), json!(address));
                Ok(After::Redraw)
            }
            "cancel" => {
                signin::stop(ctx, text(screen, "waiting")).await;
                screen["waiting"] = Value::Null;
                Ok(After::Reload)
            }
            "forget" => {
                signin::sign_out(ctx).await?;
                Ok(After::Reload)
            }
            "sign-out" => {
                if !kit::confirm(ctx, "Sign out of Heptabase?", "Tezbar forgets the sign-in on this computer and gives its access back.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                let everywhere = signin::sign_out(ctx).await?;
                Ok(After::Changed("Signed out".into(), if everywhere { "The access is given back." } else { "Heptabase could not be told. The access there ends by itself." }.into()))
            }
            "edit" => {
                screen["fault"] = Value::Null;
                Ok(After::Redraw)
            }
            "write-more" => {
                screen["sent"] = Value::Null;
                kit::reset(screen);
                Ok(After::Redraw)
            }
            "paste-in" => {
                let pasted = kit::plain(&kit::clipboard(ctx).await?, MOST_TEXT);
                if pasted.trim().is_empty() {
                    return Err(Fault::titled("The Clipboard Has No Text", "Copy a text first."));
                }
                let typed = kit::entry(payload, "content");
                let whole = if typed.is_empty() { pasted } else { format!("{typed}\n\n{pasted}") };
                // A new round, because the app keeps what was typed into a field of the same name.
                kit::reset(screen);
                screen["values"] = json!({"content": whole});
                Ok(After::Redraw)
            }
            "write" => {
                kit::typed(screen, payload);
                let content = kit::plain(kit::entry(payload, "content"), MOST_TEXT);
                let errors = if content.is_empty() { vec![("content".to_owned(), "A text is needed".to_owned())] } else { vec![] };
                kit::check(screen, errors)?;
                match add(ctx, screen, &content).await {
                    Ok((title, message)) => Ok(After::Done(title.into(), message.into())),
                    Err(fault) => {
                        // The sign-in ended meanwhile. The form comes back with its text afterwards.
                        if fault.help.iter().any(|(_, verb, _)| verb == "sign-in") {
                            screen["fault"] = fault.json();
                        }
                        Err(fault)
                    }
                }
            }
            "period" => {
                let (from, to) = period(screen, payload)?;
                let review = screen["kind"] == "days";
                Ok(After::Push(json!({"kind": if review { "digest" } else { "entries" }, "local": !review, "from": from.to_string(), "to": to.to_string(), "title": format!("Review ({from} – {to})")})))
            }
            "pages" => {
                screen["from"] = data;
                Ok(After::Reload)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        for screen in array(&state["stack"]) {
            signin::stop(ctx, text(screen, "waiting")).await;
        }
        return Ok(sdk::unchanged());
    }
    kit::serve(&Heptabase, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whiteboards_come_as_json_or_as_tags() {
        let names = |answer: &str| boards(answer).iter().map(|board| text(board, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(r#"[{"id":"1","name":"Доска"},{"id":"2","title":"B"},{"name":"no id"},5]"#), ["Доска", "B"]);
        assert_eq!(names(r#"{"whiteboards":[{"id":"1","name":"A"}]}"#), ["A"]);
        assert_eq!(names("<whiteboard id=\"1\" name=\"C\" />"), ["C"]);
        assert!(names("nothing").is_empty() && names("5").is_empty());
    }

    #[test]
    fn objects_of_a_whiteboard_are_grouped() {
        let answer = "<whiteboard id=\"w\" name=\"W\"><pdfCard id=\"1\" title=\"P\"/><card id=\"2\"># T\nx</card><highlightElement id=\"3\">h</highlightElement><imageCard id=\"4\"/><section id=\"5\" title=\"S\"/></whiteboard>";
        let found = pieces(answer);
        let short: Vec<_> = found.iter().map(|one| (text(one, "section"), text(one, "id"), text(one, "title"))).collect();
        assert_eq!(short, [("Sections", "5", "S"), ("Cards", "2", "T"), ("Media", "1", "P"), ("Media", "4", ""), ("Highlights", "3", "")]);
    }

    #[test]
    fn periods_have_limits() {
        let read = |from: &str, to: &str| {
            let mut screen = json!({});
            period(&mut screen, &json!({"formValues": {"startDate": from, "endDate": to}})).map(|(from, to)| format!("{from} {to}")).map_err(|_| screen["errors"].as_object().map(|errors| errors.keys().cloned().collect::<Vec<_>>().join(" ")).unwrap_or_default())
        };
        assert_eq!(read("2026-01-01", "2026-04-03T10:00:00Z"), Ok("2026-01-01 2026-04-03".into()));
        assert_eq!(read("2026-01-01", "2026-04-04"), Err("endDate".into()));
        assert_eq!(read("2026-01-02", "2026-01-01"), Err("endDate".into()));
        assert_eq!(read("", "nonsense"), Err("endDate startDate".into()));
    }

    #[test]
    fn small_rules() {
        assert_eq!([with_title("a\nb "), with_title("# a"), with_title("#a"), with_title("")], ["# a\nb", "# a", "# #a", "# "]);
        assert_eq!(phrases(" a, ,b,c,d", 3), ["a", "b", "c"]);
        assert_eq!(start("при\nвет 🙂🙂", 9), "при вет 🙂");
        let screen = json!({"space": "s 1"});
        assert_eq!(page_of(&screen, "journal", "2026/1").as_deref(), Some("https://app.heptabase.com/s%201/card/2026%2F1"));
        assert_eq!((page_of(&screen, "card", ""), page_of(&json!({}), "card", "1")), (None, None));
        let review = digest(&json!({"title": "T", "from": "a", "to": "b", "rows": [{"date": "d", "content": ""}, {"date": "e", "content": "x"}]}));
        assert_eq!(review.0, "# T\n\n**Period:** a to b\n\n---\n\n## d\n\n*(No content)*\n\n---\n\n## e\n\nx\n\n---\n\n");
        assert_eq!(review.1, "d:\n\n\n---\n\ne:\nx");
    }
}
