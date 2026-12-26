//! Markdown files as slides: preview, choose, write, generate with AI, export as a web page.
mod files;
mod page;

use crate::kit::{self, icon, refresh, show, text, After, App, Fact, Fault, Row, View};
use files::{Folder, Style};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "slides";
const DEFAULT_FILE: &str = "index.md";
const THEMES: [(&str, &str); 3] = [("default", "Default"), ("gaia", "Gaia"), ("uncover", "Uncover")];
const CREATIVITY: [(&str, &str, &str); 3] = [
    ("0", "Low Creativity", "Stay with well-known facts and plain wording."),
    ("1", "Default Creativity", "Keep a balance between plain facts and lively wording."),
    ("2", "High Creativity", "Use vivid wording and surprising angles, but no invented facts."),
];

struct Slides;

fn folder(payload: &Value) -> Result<Folder, Fault> {
    Folder::from(kit::setting(payload, "slidesDirectory").unwrap_or("~/slides"), text(&payload["preferences"], "pageSeparator"))
}

fn preview(name: &str) -> Value {
    json!({"kind": "preview", "file": name, "at": 0})
}

async fn remember(ctx: &ExtensionContext, name: &str) -> Result<(), String> {
    let name = json!(name);
    sdk::update_store(ctx, STORE, move |store| {
        *store = json!({"selected": name});
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn selected(ctx: &ExtensionContext) -> String {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    Some(text(&store, "selected")).filter(|name| files::is_name(name)).unwrap_or(DEFAULT_FILE).to_owned()
}

fn prompt(topic: &str, creativity: &str, separator: &str) -> String {
    let manner = CREATIVITY.iter().find(|(id, ..)| *id == creativity).unwrap_or(&CREATIVITY[1]).2;
    format!(
        "Write a slide presentation in Markdown for Marp about this topic: {topic}\n\n\
         Order of the slides: a title slide with one sentence about the talk, an overview, up to three slides with the \
         main points as short bullet lists, a conclusion, and a slide with sources. Add further slides only when the \
         topic cannot be understood without them. Every slide starts with a heading. {manner} List a source only when \
         you are sure that it exists, and leave out web addresses you are not sure about.\n\n\
         {separator} Answer with the Markdown alone, without a code block around it."
    )
}

/// Models like to wrap a whole answer in a code block although they were asked not to.
fn unwrapped(answer: &str) -> &str {
    let answer = answer.trim();
    let inner = answer.strip_prefix("```markdown").or_else(|| answer.strip_prefix("```md")).and_then(|rest| rest.strip_suffix("```"));
    inner.map_or(answer, str::trim)
}

/// Asks before a file of the same name is replaced.
async fn store_deck(ctx: &ExtensionContext, payload: &Value, title: &str, content: String) -> Result<After, Fault> {
    let folder = folder(payload)?;
    let name = files::name_for(title);
    if folder.has(&name).await {
        let message = format!("{name} is already in the slides folder. Its text would be lost.");
        if !kit::confirm(ctx, "Replace the existing presentation?", &message, "Replace").await? {
            return Ok(After::Stay);
        }
    }
    folder.write(&name, content).await?;
    remember(ctx, &name).await?;
    Ok(After::Push(preview(&name)))
}

/// Writes the web page next to the Markdown file and opens it.
async fn export(ctx: &ExtensionContext, folder: &Folder, name: &str) -> Result<After, Fault> {
    let source = folder.read(name).await?;
    let target = files::page_name(name);
    // A page made here may be replaced; anybody else's file is worth a question.
    if folder.has(&target).await && !folder.read(&target).await.is_ok_and(|old| old.starts_with(page::MARK)) {
        let message = format!("{target} is already in the slides folder and was not made by this extension.");
        if !kit::confirm(ctx, "Replace the existing web page?", &message, "Replace").await? {
            return Ok(After::Stay);
        }
    }
    folder.write(&target, page::render(&source, folder.newline, name)).await?;
    kit::launch(ctx, &folder.path(&target)?.to_string_lossy(), "The presentation could not be opened in the browser").await?;
    Ok(After::Stay)
}

fn draw_preview(screen: &Value, view: &mut View) -> (String, Value) {
    let name = text(screen, "file");
    let slides = kit::array(&screen["slides"]);
    let missing = screen["missing"] == true;
    let mut ids = vec![];
    if slides.len() > 1 {
        for (title, step) in [("Next", "next"), ("Previous", "previous"), ("Beginning", "first"), ("End", "last")] {
            ids.push(view.action(title, "go", step));
        }
    }
    ids.push(view.action(if missing { "Create" } else { "Edit" }, "edit", name));
    if !missing {
        ids.push(view.action(files::REVEAL, "reveal", name));
        ids.push(view.action("Open With...", "programs", name));
    }
    ids.push(view.action("Select File", "push", json!({"kind": "list", "search": "here"})));
    if !missing {
        ids.push(view.action("Open in Browser", "browser", name));
    }
    ids.push(refresh(view));
    if missing {
        let path = ui::escape_markdown(text(screen, "path"));
        let markdown = format!("# No Slides Here Yet\n\nThere is no file {path}. Create it, or select another file.\n\nThe slides folder can be changed in the extension settings.");
        return (name.into(), kit::detail(&markdown, vec![], ids));
    }
    let slide = slides.get(position(screen)).and_then(Value::as_str).unwrap_or_default();
    (name.into(), kit::detail(if slide.is_empty() { "*This slide is empty.*" } else { slide }, vec![], ids))
}

fn position(screen: &Value) -> usize {
    screen["at"].as_u64().and_then(|at| usize::try_from(at).ok()).unwrap_or(0)
}

fn draw_list(screen: &Value, view: &mut View) -> (String, Value) {
    let title = "Markdown Presentations".to_owned();
    let new = json!({"kind": "create"});
    if screen["missing"] == true {
        let ids = [view.action("Create Folder", "folder", Value::Null), refresh(view)];
        let message = format!("There is no folder {}. Create it, or choose another one in the extension settings.", text(screen, "path"));
        return (title, kit::list(vec![kit::nothing("Slides Folder Not Found", &message, &ids)], kit::props(screen, "Search presentations", false)));
    }
    let (decks, more) = kit::visible(screen, kit::array(&screen["decks"]).iter(), |deck| format!("{} {}", show(&deck["headline"]), show(&deck["name"])));
    if decks.is_empty() {
        let ids = [view.action("Create Presentation", "push", new), refresh(view)];
        let empty = if text(screen, "query").is_empty() {
            kit::nothing("No Presentations Yet", "Markdown files in the slides folder show up here.", &ids)
        } else {
            kit::nothing("No Matching Presentations", "Try another name.", &ids)
        };
        return (title, kit::list(vec![empty], kit::props(screen, "Search presentations", false)));
    }
    // All previews together have to stay well below the size limit of a view.
    let room = (900_000 / decks.len()).min(60_000);
    let rows = decks
        .into_iter()
        .map(|deck| {
            let name = text(deck, "name");
            let headline = text(deck, "headline");
            let own = text(deck, "icon");
            let actions = vec![
                view.action("Select File", "select", name),
                view.action("Edit File", "edit", name),
                view.action("Open With...", "programs", name),
                view.action(files::REVEAL, "reveal", name),
                kit::danger(view, files::TRASH, "trash", json!(name)),
                view.action("Open Slides Folder", "open-folder", Value::Null),
                view.action("Create Presentation", "push", new.clone()),
                refresh(view),
            ];
            let symbol = own.to_ascii_lowercase();
            let symbol = if symbol.is_empty() || !symbol.bytes().all(|b| b.is_ascii_alphanumeric()) { "document" } else { &symbol };
            let mut row = Row {
                id: name,
                title: if headline.is_empty() { name.rsplit_once('.').map_or(name, |(stem, _)| stem) } else { headline },
                subtitle: name,
                icon: icon(symbol, "secondaryText"),
                extras: vec![if screen["selected"] == name { "★" } else { "" }.into()],
                actions,
            }
            .build();
            let facts = vec![
                Fact::Label("File", name.into()),
                Fact::Label("Created At", deck["created"].as_i64().map(|at| kit::local(at, "%Y-%m-%d")).unwrap_or_default()),
                Fact::Label("Page Count", show(&deck["pages"])),
                Fact::Label("Icon", own.into()),
                Fact::Label("Pagination", if deck["paginate"] == true { "Enabled" } else { "" }.into()),
            ];
            kit::aside(&mut row, &ui::bounded(text(deck, "content"), room), facts);
            row
        })
        .collect();
    (title, kit::list(rows, kit::also(kit::props(screen, "Search presentations", more), "isShowingDetail", true)))
}

fn draw_create(screen: &Value, view: &mut View) -> (String, Value) {
    let ids = vec![view.submit("Create File", "create", Value::Null), kit::open(view, "Marp Theming Documentation", "https://github.com/marp-team/marp-core/tree/main/themes")];
    let pages = if screen["newline"] == true { "Two empty lines start a new slide." } else { "A line with --- starts a new slide." };
    let fields = vec![
        kit::field("TextField", "title", "Title", json!(""), json!({"placeholder": "Name of the presentation", "required": true})),
        kit::field("TextArea", "content", "Content", json!(""), json!({"placeholder": "# First slide", "info": pages})),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::describe("Export", "Theme and page numbers are written to the top of the file, where you can change them later. They apply to the web page."),
        kit::choice("Dropdown", "theme", "Theme", json!("default"), THEMES.iter().map(|(id, name)| (*id, (*name).to_owned()))),
        kit::field("Checkbox", "paginate", "Paginate", json!(false), json!({"label": "Show page numbers"})),
    ];
    ("Create Presentation".into(), kit::form(fields, ids))
}

fn draw_topic(screen: &Value, view: &mut View) -> (String, Value) {
    let ids = vec![view.submit("Generate", "generate", Value::Null)];
    let fields = vec![
        kit::field("TextField", "topic", "Topic", screen["topic"].clone(), json!({"placeholder": "What is the presentation about?", "required": true})),
        kit::choice("Dropdown", "creativity", "Creativity", screen["creativity"].clone(), CREATIVITY.iter().map(|(id, name, _)| (*id, (*name).to_owned()))),
    ];
    ("Generate Presentation".into(), kit::form(fields, ids))
}

async fn load_preview(folder: &Folder, screen: &mut Value) -> Result<(), Fault> {
    let name = text(screen, "file").to_owned();
    let path = folder.path(&name)?;
    if !folder.has(&name).await {
        let (path, missing) = (path.to_string_lossy(), true);
        *screen = json!({"kind": "preview", "file": name, "at": 0, "missing": missing, "path": path, "slides": []});
        return Ok(());
    }
    let deck = files::parse(&folder.read(&name).await?, folder.newline);
    let at = position(screen).min(deck.slides.len().saturating_sub(1));
    *screen = json!({"kind": "preview", "file": name, "at": at, "slides": deck.slides, "paginate": deck.paginate});
    Ok(())
}

async fn load_programs(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let reply = ctx.host("host.apps.list", json!({})).await?;
    let mut programs: Vec<Value> = kit::array(&reply)
        .iter()
        // A Windows Store app has no program file that could be handed a document.
        .filter(|app| !text(app, "name").is_empty() && Path::new(text(app, "path")).is_absolute())
        .map(|app| json!({"name": show(&app["name"]), "path": app["path"]}))
        .collect();
    programs.sort_by_cached_key(|app| text(app, "name").to_lowercase());
    screen["programs"] = json!(programs);
    Ok(())
}

fn draw_programs(screen: &Value, view: &mut View) -> (String, Value) {
    let (programs, more) = kit::visible(screen, kit::array(&screen["programs"]).iter(), |app| show(&app["name"]));
    let mut rows: Vec<Value> = programs
        .into_iter()
        .map(|app| {
            let actions = vec![view.action("Open", "open-with", app["path"].clone())];
            Row { id: text(app, "path"), title: text(app, "name"), icon: icon("square", "secondaryText"), actions, ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        rows.push(kit::nothing("No Programs Found", "Try another name.", &[refresh(view)]));
    }
    (format!("Open {} With", text(screen, "file")), kit::list(rows, kit::props(screen, "Search programs", more)))
}

impl App for Slides {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "select-markdown-presentation" => json!({"kind": "list", "search": "here"}),
            "create-markdown-presentation" => json!({"kind": "create"}),
            "generate-markdown-slides" => {
                let arguments = &payload["argumentValues"];
                let topic = ui::clean_line(text(arguments, "topic"), 1000);
                let creativity = Some(text(arguments, "creativity")).filter(|given| !given.is_empty()).unwrap_or("1");
                json!({"kind": if topic.is_empty() { "topic" } else { "generated" }, "topic": topic, "creativity": creativity})
            }
            _ => json!({"kind": "preview", "at": 0}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "preview" => {
                if text(screen, "file").is_empty() {
                    screen["file"] = json!(selected(ctx).await);
                }
                load_preview(&folder(payload)?, screen).await
            }
            "list" => {
                let folder = folder(payload)?;
                let decks = folder.decks().await?;
                screen["missing"] = json!(decks.is_none());
                screen["path"] = json!(folder.dir.to_string_lossy());
                screen["decks"] = decks.unwrap_or_default().into();
                screen["selected"] = json!(selected(ctx).await);
                Ok(())
            }
            "create" => {
                screen["newline"] = json!(folder(payload)?.newline);
                Ok(())
            }
            "generated" => {
                let separator = if folder(payload)?.newline { "Separate the slides with two empty lines." } else { "Separate the slides with a line that holds only ---." };
                let answer = kit::ask_ai(ctx, &prompt(text(screen, "topic"), text(screen, "creativity"), separator)).await;
                let answer = answer.map_err(|error| Fault::titled("No Presentation Generated", format!("{error} The AI model is set up in the settings of Tezbar.")))?;
                screen["content"] = json!(ui::bounded(unwrapped(&answer), 300_000));
                Ok(())
            }
            "programs" => load_programs(ctx, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => draw_list(screen, view),
            "create" => draw_create(screen, view),
            "topic" => draw_topic(screen, view),
            "programs" => draw_programs(screen, view),
            "generated" => {
                let content = text(screen, "content");
                let ids = vec![
                    view.action("Create Presentation", "keep", Value::Null),
                    kit::copy(view, "Copy to Clipboard", content, "Copied the presentation"),
                    view.action("Generate Again", "refresh", Value::Null),
                    view.action("Change Topic", "topic", Value::Null),
                ];
                ("Generated Presentation".into(), kit::detail(&kit::own_markdown(content), vec![], ids))
            }
            _ => draw_preview(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = data.as_str().unwrap_or_default();
        let values = &payload["formValues"];
        match verb {
            "go" => {
                let count = kit::array(&screen["slides"]).len();
                let (at, last) = (position(screen), count.saturating_sub(1));
                let next = match name {
                    "next" => (at + 1).min(last),
                    "previous" => at.saturating_sub(1),
                    "first" => 0,
                    _ => last,
                };
                screen["at"] = json!(next);
                return Ok(if screen["paginate"] == true { After::Said(format!("Slide {}/{count}", next + 1)) } else { After::Redraw });
            }
            "topic" => {
                screen["kind"] = json!("topic");
                return Ok(After::Redraw);
            }
            "generate" => {
                let topic = ui::clean_line(text(values, "topic"), 1000);
                if topic.is_empty() {
                    return Err(Fault::titled("Topic Is Missing", "Say what the presentation is about."));
                }
                *screen = json!({"kind": "generated", "topic": topic, "creativity": text(values, "creativity")});
                return Ok(After::Reload);
            }
            "keep" => return store_deck(ctx, payload, text(screen, "topic"), text(screen, "content").to_owned()).await,
            "create" => {
                let title = ui::clean_line(text(values, "title"), 300);
                if title.is_empty() {
                    return Err(Fault::titled("Title Is Missing", "Give the presentation a name."));
                }
                let theme = THEMES.iter().find(|(id, _)| *id == text(values, "theme")).unwrap_or(&THEMES[0]).0;
                let content = files::with_front_matter(text(values, "content"), &title, theme, values["paginate"] == true);
                return store_deck(ctx, payload, &title, content).await;
            }
            _ => {}
        }
        let folder = folder(payload)?;
        match verb {
            "select" => {
                remember(ctx, name).await?;
                screen["selected"] = json!(name);
                Ok(After::Push(preview(name)))
            }
            "edit" => {
                if !folder.has(name).await {
                    folder.write(name, files::starter(folder.newline)).await?;
                }
                kit::launch(ctx, &folder.path(name)?.to_string_lossy(), "The file could not be opened").await?;
                Ok(After::Left(String::new()))
            }
            "browser" => export(ctx, &folder, name).await,
            "programs" => Ok(After::Push(json!({"kind": "programs", "search": "here", "file": name}))),
            "open-with" => {
                let path = folder.path(text(screen, "file"))?;
                let reply = ctx.host("host.shell.openWithApp", json!({"path": path.to_string_lossy(), "appPath": name})).await?;
                ui::checked(reply, "This program could not open the file")?;
                Ok(After::Left(String::new()))
            }
            "reveal" | "open-folder" => {
                let path = if verb == "reveal" { folder.path(name)? } else { folder.dir.clone() };
                let reply = ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await?;
                ui::checked(reply, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            "folder" => {
                folder.create().await?;
                Ok(After::Reload)
            }
            "trash" => {
                if !kit::confirm(ctx, "Move this presentation to the trash?", name, files::TRASH).await? {
                    return Ok(After::Stay);
                }
                files::trash(folder.path(name)?).await?;
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Slides, ctx, command, op, payload, state).await
}

/// How a file says it wants to be shown.
impl Style {
    fn theme(&self) -> &'static str {
        THEMES.iter().find(|(id, _)| *id == self.theme_name).unwrap_or(&THEMES[0]).0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_block_around_an_answer_goes() {
        assert_eq!(unwrapped("```markdown\n# A\n```\n"), "# A");
        assert_eq!(unwrapped("# A\n```\ncode\n```"), "# A\n```\ncode\n```");
        assert_eq!(unwrapped("```markdown"), "```markdown");
    }

    #[test]
    fn the_wish_reaches_the_prompt() {
        let text = prompt("Кофе ☕", "2", "SEPARATOR");
        assert!(text.contains("Кофе ☕") && text.contains("SEPARATOR") && text.contains("vivid"));
        assert!(prompt("a", "nonsense", "").contains("balance"));
    }
}
