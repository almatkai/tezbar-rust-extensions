//! Copies highlights from Readwise in the paste format of Tana.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use chrono::{DateTime, Datelike, Local, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://readwise.io/api/v2";
const SERVICE: &str = "Readwise";
const CATEGORIES: [(&str, &str); 6] = [
    ("all", "All Categories"),
    ("articles", "Articles"),
    ("books", "Books"),
    ("podcasts", "Podcasts"),
    ("supplementals", "Supplementals"),
    ("tweets", "Tweets"),
];
/// Pages of 1000 highlights fetched for one book.
const PAGES: usize = 5;

/// The fields of the template form: id, title and a hint.
const SOURCE_FIELDS: [(&str, &str, &str); 14] = [
    ("articleSupertag", "Article Supertag", "Works with or without #"),
    ("bookSupertag", "Book Supertag", "Works with or without #"),
    ("podcastSupertag", "Podcast Supertag", "Works with or without #"),
    ("supplementalSupertag", "Supplemental Supertag", "Works with or without #"),
    ("tweetSupertag", "Tweet Supertag", "Works with or without #"),
    ("title", "Title", ""),
    ("author", "Author", ""),
    ("authorSupertag", "Author Supertag", "Added to the author, for example #person"),
    ("id", "ID", ""),
    ("category", "Category", ""),
    ("source", "Source", ""),
    ("coverImageUrl", "Cover URL", ""),
    ("url", "URL", "Address of the source"),
    ("readwiseUrl", "Readwise URL", "Address of the highlights in Readwise"),
];
const HIGHLIGHT_FIELDS: [(&str, &str, &str); 9] = [
    ("highlightSupertag", "Supertag", "Works with or without #"),
    ("highlightLocation", "Location", ""),
    ("highlightNote", "Note", "Empty: the note goes right under its highlight"),
    ("highlightNoteSupertag", "Note Supertag", "Used when the field for the note is empty"),
    ("highlightColor", "Color", ""),
    ("highlightTags", "Tags", ""),
    ("highlightUrl", "URL", ""),
    ("highlightHighlightedAt", "Highlighted At", ""),
    ("highlightUpdatedAt", "Updated At", ""),
];

struct Readwise;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Readwise, ctx, command, op, payload, state).await
}

// ---------------------------------------------------------------- service

fn token_fault(title: &str, message: &str) -> Fault {
    Fault::setup(title, message).link("Get a Token", "https://readwise.io/access_token")
}

async fn get(payload: &Value, path: &str) -> Result<Value, Fault> {
    let token = kit::key(payload, "readwiseToken").ok_or_else(|| token_fault("Token Missing", "Enter your Readwise access token in the settings."))?;
    let reply = Request::get(format!("{API}{path}")).header("Authorization", format!("Token {token}")).limit(16 << 20).timeout(30).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err(token_fault("Token Not Accepted", "Readwise did not accept the access token. Enter a new one in the settings."));
    }
    let answer = kit::judge(&reply, SERVICE)?;
    if answer["results"].is_array() { Ok(answer) } else { Err(Fault::titled("Unknown Answer", "Readwise answered in a format this extension does not know.")) }
}

/// Titles arrive with this one entity.
fn clean_title(title: &str) -> String {
    ui::clean_line(&title.replace("&#39;", "'"), 1000)
}

fn book(raw: &Value) -> Option<Value> {
    let id = kit::show(&raw["id"]);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "title": clean_title(text(raw, "title")), "author": kit::show(&raw["author"]), "category": kit::show(&raw["category"]),
            "cover": text(raw, "cover_image_url"), "count": raw["num_highlights"].as_u64().unwrap_or(0), "source": kit::show(&raw["source"]),
            "url": text(raw, "source_url"), "readwise": text(raw, "highlights_url"),
        })
    })
}

fn highlight(raw: &Value) -> Option<Value> {
    let id = kit::show(&raw["id"]);
    let tags: Vec<String> = kit::array(&raw["tags"]).iter().map(|tag| kit::show(&tag["name"])).filter(|tag| !tag.is_empty()).collect();
    // A location 0 means that there is none.
    let location = Some(kit::show(&raw["location"])).filter(|place| place != "0").unwrap_or_default();
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "text": text(raw, "text"), "note": text(raw, "note"), "location": location, "color": kit::show(&raw["color"]),
            "url": text(raw, "url"), "updated": text(raw, "updated"), "highlighted": text(raw, "highlighted_at"), "tags": tags.join(", "),
        })
    })
}

async fn highlights(payload: &Value, book: &str) -> Result<Vec<Value>, Fault> {
    let mut found = vec![];
    for page in 1..=PAGES {
        let answer = get(payload, &format!("/highlights/?book_id={}&page_size=1000&page={page}", sdk::encode_component(book))).await?;
        found.extend(kit::array(&answer["results"]).iter().filter_map(highlight));
        if !answer["next"].is_string() {
            break;
        }
    }
    // The newest comes first; a book is read from its beginning.
    found.reverse();
    Ok(found)
}

// ---------------------------------------------------------------- output

/// "January 2nd, 2024", the way Tana names its days.
fn day_name(raw: &str) -> String {
    let Ok(time) = DateTime::parse_from_rfc3339(raw) else { return String::new() };
    let time = time.with_timezone(&Local);
    let day = time.day();
    let ending = match (day % 100, day % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{} {day}{ending}, {}", time.format("%B"), time.year())
}

fn moment(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw).map(|time| time.with_timezone(&Utc).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn joined(text: &str) -> String {
    text.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ")
}

/// A book and its highlights with the fields the user named in the template.
fn render(values: Option<&Value>, book: &Value, highlights: &[Value]) -> String {
    let name = |id: &str| values.map(|values| kit::show(&values[id])).unwrap_or_default();
    let tagged = |id: &str| match name(id).replace('#', "") {
        tag if tag.trim().is_empty() => String::new(),
        tag => format!(" #{}", tag.trim()),
    };
    let kind = match text(book, "category") {
        "articles" => tagged("articleSupertag"),
        "books" => tagged("bookSupertag"),
        "podcasts" => tagged("podcastSupertag"),
        "supplementals" => tagged("supplementalSupertag"),
        "tweets" => tagged("tweetSupertag"),
        _ => String::new(),
    };
    let mut out = format!("%%tana%%\n- {}{kind}", text(book, "title"));
    let mut line = |field: &str, value: String, optional: bool| {
        let field = name(field);
        if !field.is_empty() && !(optional && value.is_empty()) {
            out.push_str(&format!("\n  - {field}:: {value}"));
        }
    };
    line("author", format!("{}{}", text(book, "author"), tagged("authorSupertag")), false);
    line("id", text(book, "id").into(), false);
    line("category", text(book, "category").into(), false);
    line("source", text(book, "source").into(), false);
    line("coverImageUrl", text(book, "cover").into(), false);
    line("readwiseUrl", text(book, "readwise").into(), true);
    line("url", text(book, "url").into(), true);
    line("title", text(book, "title").into(), false);
    out.push_str("\n\n");
    let (tag, note_field, note_tag) = (tagged("highlightSupertag"), name("highlightNote"), name("highlightNoteSupertag").replace('#', ""));
    for one in highlights {
        out.push_str(&format!("  - {}{tag}", joined(text(one, "text"))));
        let linked = |raw: &str| Some(day_name(raw)).filter(|day| !day.is_empty()).map(|day| format!("[[{day}]]")).unwrap_or_default();
        for (field, value) in [
            ("highlightLocation", text(one, "location").to_owned()),
            ("highlightTags", text(one, "tags").to_owned()),
            ("highlightUpdatedAt", linked(text(one, "updated"))),
            ("highlightHighlightedAt", linked(text(one, "highlighted"))),
            ("highlightColor", text(one, "color").to_owned()),
            ("highlightUrl", text(one, "url").to_owned()),
        ] {
            let field = name(field);
            if !field.is_empty() && !value.is_empty() {
                out.push_str(&format!("\n    - {field}:: {value}"));
            }
        }
        out.push('\n');
        // Without a saved template there is only the text.
        for note in text(one, "note").lines().filter(|line| !line.is_empty() && values.is_some()) {
            out.push_str(&match (note_field.as_str(), note_tag.trim()) {
                ("", "") => format!("    - {note}\n"),
                ("", tag) => format!("    - {note} #[[{tag}]]\n"),
                (field, _) => format!("    - {field}:: {note}\n"),
            });
        }
    }
    out
}

/// One highlight without the template.
fn bare(one: &Value) -> String {
    let note = joined(text(one, "note"));
    let text = joined(text(one, "text"));
    if note.is_empty() { format!("- {text}") } else { format!("- {text}\n  - **Note:** {note}") }
}

fn example() -> (Value, Vec<Value>) {
    let book = json!({
        "id": "1", "title": "Example Book", "author": "Example Author", "category": "books", "source": "kindle", "url": "",
        "cover": "https://example.com/cover.png", "readwise": "https://example.com/highlights",
    });
    let one = |text: &str, note: &str, tags: &str, location: &str| json!({"text": text, "note": note, "tags": tags, "location": location});
    (book, vec![one("A highlight", "", "", "10"), one("With a note", "First line\nSecond line", "", ""), one("With tags", "", "one, two", "")])
}

// ---------------------------------------------------------------- storage

async fn mark(ctx: &ExtensionContext, ids: Vec<String>, synced: bool) -> Result<(), Fault> {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let change = move |store: &mut Value| {
        let store = store.as_object_mut().ok_or("The sync history is damaged")?;
        for id in ids {
            if synced {
                store.insert(id, json!(now));
            } else {
                store.remove(&id);
            }
        }
        Ok(())
    };
    sdk::update_store(ctx, "synced", change).await?;
    Ok(())
}

/// The sync times of the highlights on this screen.
async fn read_synced(ctx: &ExtensionContext, highlights: &[Value]) -> Result<Value, Fault> {
    let store = sdk::read_store(ctx, "synced").await?;
    let times = highlights.iter().map(|one| text(one, "id")).filter_map(|id| Some((id.to_owned(), json!(store[id].as_str()?))));
    Ok(Value::Object(times.collect::<Map<_, _>>()))
}

// ---------------------------------------------------------------- screens

fn library(screen: &Value, view: &mut View) -> (String, Value) {
    let category = text(screen, "category");
    let mut children = vec![view.dropdown("Category", category, "category", CATEGORIES.into_iter())];
    for book in kit::array(&screen["books"]) {
        let cover = tezbar_port_kit::web::safe_link(text(book, "cover"));
        let actions = vec![
            view.action("Show Highlights", "push", json!({"kind": "book", "search": "here", "book": book})),
            view.action("Update Template", "push", json!({"kind": "template"})),
            kit::danger(view, "Clear Sync History", "clear", Value::Null),
            kit::refresh(view),
        ];
        let row = Row {
            id: text(book, "id"),
            title: text(book, "title"),
            subtitle: text(book, "author"),
            icon: cover.map_or_else(|| kit::icon("book", "secondary"), |cover| json!({"source": cover})),
            accessories: vec![kit::note(match book["count"].as_u64().unwrap_or(0) {
                1 => "1 highlight".into(),
                n => format!("{n} highlights"),
            })],
            actions,
        };
        children.push(row.build());
    }
    if children.len() == 1 {
        let title = if category == "all" { "No Results Found".into() } else { format!("No {category} found") };
        children.push(ui::empty("List.EmptyView", &title, "Your library has nothing here yet.", &[kit::refresh(view)]));
    }
    let props = json!({"searchBarPlaceholder": "Filter library", "pagination": {"hasMore": screen["more"] == true}});
    ("Readwise Library".into(), kit::list(children, props))
}

fn highlight_row(one: &Value, synced: &str, view: &mut View) -> Value {
    let (id, whole, note) = (text(one, "id"), text(one, "text"), text(one, "note"));
    let actions = vec![
        view.action("Copy All Highlights", "copy-all", Value::Null),
        view.action("Copy This Highlight", "copy-one", id),
        view.action("Copy All Unsynced Highlights", "copy-new", Value::Null),
        kit::danger(view, "Reset Sync History", "reset", Value::Null),
        kit::refresh(view),
    ];
    let icon = if synced.is_empty() { kit::icon("checkmark", "secondary") } else { kit::icon("checkmark", "green") };
    let mut item = Row { id, title: whole, subtitle: note, icon, accessories: vec![kit::note(if synced.is_empty() { "" } else { "Synced" })], actions }.build();
    let mut markdown = ui::escape_markdown(whole);
    if !note.is_empty() {
        markdown.push_str(&format!("\n\n---\n\n**Note:** {}", ui::escape_markdown(note)));
    }
    let color = match text(one, "color") {
        "" => vec![],
        color => vec![(color.to_owned(), match color {
            "yellow" => "yellow",
            "green" => "green",
            "blue" => "blue",
            _ => "secondary",
        })],
    };
    let facts = vec![
        Fact::Link("Readwise", "Open in Readwise", format!("https://readwise.io/open/{id}")),
        Fact::Link("URL", "Open in Browser", text(one, "url").into()),
        Fact::Label("Updated", moment(text(one, "updated"))),
        Fact::Label("Location", text(one, "location").into()),
        Fact::Tags("Color", color),
        Fact::Label("Tags", text(one, "tags").into()),
        Fact::Label("Synced", moment(synced)),
    ];
    kit::aside(&mut item, &markdown, facts);
    item
}

fn template_form(screen: &Value, view: &mut View) -> (String, Value) {
    let values = &screen["values"];
    let field = |(id, title, hint): (&str, &str, &str)| kit::field("TextField", id, title, json!(text(values, id)), json!({"placeholder": hint}));
    let separator = || ui::node("Form.Separator", json!({}), vec![]);
    let (book, highlights) = example();
    let preview = render(values.is_object().then_some(values), &book, &highlights);
    let mut children = vec![kit::describe("Source", "Name the Tana field for each Readwise field. Empty ones are left out. The node itself is always named after the title.")];
    children.extend(SOURCE_FIELDS.into_iter().map(field));
    children.extend([separator(), kit::describe("Highlight", "Fields to add to a highlight. Its text is always there.")]);
    children.extend(HIGHLIGHT_FIELDS.into_iter().map(field));
    children.extend([separator(), kit::describe("Saved Template", &preview)]);
    let actions = vec![view.submit("Save Template", "save", Value::Null)];
    ("Update Template".into(), kit::form(children, actions))
}

impl App for Readwise {
    fn home(&self, _: &str) -> Value {
        json!({"kind": "library", "category": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "library" => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
                let category = match text(screen, "category") {
                    "all" => String::new(),
                    category => format!("&category={}", sdk::encode_component(category)),
                };
                let answer = get(payload, &format!("/books/?page_size=100&page={page}{category}")).await?;
                let mut books = if page > 1 { kit::array(&screen["books"]).to_vec() } else { vec![] };
                books.extend(kit::array(&answer["results"]).iter().filter_map(book));
                // A new book may have moved others to the next page.
                let mut seen = std::collections::HashSet::new();
                books.retain(|book| seen.insert(text(book, "id").to_owned()));
                screen["more"] = json!(answer["next"].is_string() && books.len() < 2000);
                (screen["books"], screen["page"]) = (json!(books), json!(page));
            }
            "book" => {
                let found = highlights(payload, text(&screen["book"], "id")).await?;
                screen["synced"] = read_synced(ctx, &found).await?;
                screen["highlights"] = json!(found);
            }
            _ => screen["values"] = sdk::read_store(ctx, "template").await?["values"].clone(),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "library" => library(screen, view),
            "book" => {
                let title = text(&screen["book"], "title");
                let all = kit::array(&screen["highlights"]);
                let (found, more) = kit::visible(screen, all.iter(), |one| format!("{} {}", text(one, "text"), text(one, "note")));
                let mut rows: Vec<Value> = found.into_iter().map(|one| highlight_row(one, text(&screen["synced"], text(one, "id")), view)).collect();
                let mut props = kit::props(screen, "Filter highlights", more);
                props["isShowingDetail"] = json!(!rows.is_empty());
                if rows.is_empty() {
                    let (head, hint) = if all.is_empty() { ("No Highlights", format!("There are none for “{title}”.")) } else { ("No Match", String::new()) };
                    rows.push(ui::empty("List.EmptyView", head, &hint, &[kit::refresh(view)]));
                }
                (title.into(), kit::list(rows, props))
            }
            _ => template_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let all = kit::array(&screen["highlights"]).to_vec();
        let id = |one: &Value| text(one, "id").to_owned();
        let (copied, ids, said) = match verb {
            "category" => {
                screen["category"] = json!(text(&payload["formValues"], "value"));
                return Ok(After::Reload);
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear the sync history?", "Every highlight counts as not synced again. The template stays.", "Clear").await? {
                    return Ok(After::Stay);
                }
                sdk::update_store(ctx, "synced", |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                return Ok(After::Said("Sync History Cleared".into()));
            }
            "reset" => {
                if !kit::confirm(ctx, "Reset the sync history?", "All highlights of this source count as not synced again.", "Reset").await? {
                    return Ok(After::Stay);
                }
                mark(ctx, all.iter().map(id).collect(), false).await?;
                screen["synced"] = json!({});
                return Ok(After::Said("Sync History Reset".into()));
            }
            "save" => {
                let form = &payload["formValues"];
                let fields = SOURCE_FIELDS.iter().chain(&HIGHLIGHT_FIELDS).map(|(id, ..)| ((*id).to_owned(), json!(ui::clean_line(text(form, id), 200))));
                let values = Value::Object(fields.collect());
                sdk::update_store(ctx, "template", move |store| {
                    *store = json!({"values": values});
                    Ok(())
                })
                .await?;
                return Ok(After::Done("Template Saved".into()));
            }
            "copy-all" => {
                let store = sdk::read_store(ctx, "template").await?;
                let values = Some(&store["values"]).filter(|values| values.is_object());
                (render(values, &screen["book"], &all), all.iter().map(id).collect::<Vec<_>>(), "Highlights Copied")
            }
            "copy-one" => {
                let Some(one) = all.iter().find(|one| Some(text(one, "id")) == data.as_str()) else { return Ok(After::Stay) };
                let output = if text(one, "note").is_empty() { text(one, "text").to_owned() } else { format!("%%tana%%\n{}", bare(one)) };
                (output, vec![id(one)], "Highlight Copied")
            }
            "copy-new" => {
                let fresh: Vec<&Value> = all.iter().filter(|one| text(&screen["synced"], text(one, "id")).is_empty()).collect();
                if fresh.is_empty() {
                    return Err(Fault::titled("Nothing New", "All highlights of this source are synced"));
                }
                let lines: String = fresh.iter().map(|one| format!("{}\n", bare(one))).collect();
                (format!("%%tana%%\n{lines}"), fresh.into_iter().map(id).collect(), "Highlights Copied")
            }
            _ => return Ok(After::Stay),
        };
        kit::copy_text(ctx, &copied).await?;
        mark(ctx, ids, true).await?;
        screen["synced"] = read_synced(ctx, &all).await?;
        Ok(After::Said(said.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_template_there_is_only_text() {
        let (book, highlights) = example();
        assert_eq!(render(None, &book, &highlights), "%%tana%%\n- Example Book\n\n  - A highlight\n  - With a note\n  - With tags\n");
    }

    #[test]
    fn a_template_names_the_fields() {
        let (book, mut highlights) = example();
        let values = json!({
            "bookSupertag": "#book", "articleSupertag": "no", "author": "By", "authorSupertag": "person", "url": "URL", "readwiseUrl": "RW", "title": "Name",
            "highlightSupertag": "hl", "highlightLocation": "Place", "highlightTags": "Tags", "highlightNoteSupertag": "#my note", "highlightUpdatedAt": "On",
        });
        highlights[2]["updated"] = json!("2024-01-02T12:00:00Z");
        assert_eq!(
            render(Some(&values), &book, &highlights),
            "%%tana%%\n- Example Book #book\n  - By:: Example Author #person\n  - RW:: https://example.com/highlights\n  - Name:: Example Book\n\n\
             \x20 - A highlight #hl\n    - Place:: 10\n  - With a note #hl\n    - First line #[[my note]]\n    - Second line #[[my note]]\n\
             \x20 - With tags #hl\n    - Tags:: one, two\n    - On:: [[January 2nd, 2024]]\n"
        );
        let named = render(Some(&json!({"highlightNote": "Note", "highlightNoteSupertag": "x"})), &book, &highlights[1..2]);
        assert_eq!(named, "%%tana%%\n- Example Book\n\n  - With a note\n    - Note:: First line\n    - Note:: Second line\n");
    }

    #[test]
    fn dates_and_titles() {
        let day = |d: u32| day_name(&format!("2024-01-{d:02}T12:00:00Z"));
        assert_eq!([1, 2, 3, 4, 11, 12, 13, 21, 22, 23].map(day).map(|name| name[8..name.len() - 6].to_owned()), ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd"]);
        assert_eq!((day_name("x"), moment(""), moment("2024-01-02T03:04:05+01:00")), (String::new(), String::new(), "2024-01-02 02:04".into()));
        assert_eq!(clean_title("It&#39;s 👋\nжизнь"), "It's 👋 жизнь");
    }

    #[test]
    fn entries_of_the_service_are_read_carefully() {
        assert_eq!((book(&json!({})), highlight(&json!(5))), (None, None));
        let one = highlight(&json!({"id": 5, "text": "a\n\nb", "location": 0, "tags": [{"name": "x"}, null], "note": null})).unwrap();
        assert_eq!((text(&one, "location"), text(&one, "tags"), bare(&one)), ("", "x", "- a b".into()));
    }
}
