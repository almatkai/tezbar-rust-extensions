//! Mound: reads the journals of the app Pile and adds new posts and journals to them. An entry that is
//! there already is never changed; see `files`.
use crate::kit::{self, array, text, After, App, Choice, Fault, Page, Row, View};
use files::HIGHLIGHTS;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod files;

const LONGEST: usize = 500_000;

/// Tests use a folder of their own and never see the one of the user.
#[cfg(feature = "fixture-network")]
fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_HOME").map(PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// Runs file work away from the thread that answers the app.
async fn blocking<T: Send + 'static>(work: impl FnOnce(&Path) -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    let home = home().ok_or_else(|| Fault::titled("No Home Folder", "The home folder of this user was not found."))?;
    tokio::task::spawn_blocking(move || work(&home)).await.map_err(|_| "The file work stopped unexpectedly")?
}

struct Mound;

/// The chosen journal, or the first one.
fn current(screen: &Value) -> Option<&Value> {
    let piles = array(&screen["piles"]);
    piles.iter().find(|pile| pile["path"] == screen["pile"]).or(piles.first())
}

fn create_pile(view: &mut View) -> String {
    let id = view.action("Create Pile", "push", json!({"form": "pile"}));
    kit::keys(view, &["cmd", "shift"], "n");
    id
}

fn create_post(view: &mut View, pile: &Value) -> String {
    let id = view.action("Create Post", "push", json!({"form": "post", "path": pile["path"], "name": pile["name"]}));
    kit::key(view, "n");
    id
}

impl App for Mound {
    fn home(&self, _: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["form"].is_string() {
            return Ok(());
        }
        if let Some(post) = screen["post"].as_str().map(str::to_owned) {
            let pile = PathBuf::from(text(screen, "path"));
            screen["markdown"] = json!(blocking(move |_| files::post(&pile, &post)).await?);
            return Ok(());
        }
        screen["rows"] = json!([]);
        screen["piles"] = json!(blocking(files::piles).await?);
        if let Some(path) = current(screen).map(|pile| PathBuf::from(text(pile, "path"))) {
            let (rows, more) = blocking(move |_| files::posts(&path)).await?;
            screen["rows"] = json!(rows);
            screen["more"] = json!(more);
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let selected = text(current(screen)?, "path");
        let options: Vec<(String, String)> = array(&screen["piles"]).iter().map(|pile| (text(pile, "path").to_owned(), text(pile, "name").to_owned())).collect();
        Some(Choice { tooltip: "Select Pile", key: "pile", selected, reload: true, keep: None }.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "form") {
            "pile" => return draw_pile_form(screen, view),
            "post" => return draw_post_form(screen, view),
            _ => {}
        }
        if screen["post"].is_string() {
            let markdown = Some(text(screen, "markdown")).filter(|markdown| !markdown.is_empty()).unwrap_or("*This post is empty.*");
            let facts = [kit::fact("Created", kit::day_and_time(text(screen, "created"))), kit::fact("Highlight", text(screen, "highlight"))];
            return Page::new("Post", kit::detail(markdown, &facts, vec![]));
        }
        let Some(pile) = current(screen) else {
            let actions = [create_pile(view), kit::refresh(view)];
            let empty = ui::empty("List.EmptyView", "No Piles Yet", "Create a pile, which is a journal in the app Pile, to get started.", &actions);
            return Page::new("Mound", kit::list(vec![empty], kit::searched("Search your posts", screen, false)));
        };
        let (found, more) = kit::matching(screen, |post| text(post, "title").to_owned());
        let mut rows = vec![];
        for post in found {
            let highlight = text(post, "highlight");
            let sign = HIGHLIGHTS.iter().find(|one| one.name == highlight).map_or("⚪", |one| one.sign);
            let open = json!({"post": post["path"], "path": pile["path"], "created": post["created"], "highlight": highlight});
            let actions = vec![view.action("Open Post", "push", open), create_post(view, pile), create_pile(view), kit::refresh(view)];
            let accessories = vec![kit::note(kit::day(text(post, "created")))];
            rows.push(Row { id: text(post, "path"), title: text(post, "title"), icon: kit::glyph(sign), accessories, actions, ..Row::default() }.build());
        }
        if screen["more"] == true && !rows.is_empty() {
            rows = vec![ui::section(&format!("The first {} posts of the journal", files::MOST), rows)];
        }
        let query = text(screen, "query");
        let title = if query.is_empty() { format!("No Posts in {}", text(pile, "name")) } else { "No Results".into() };
        let actions = [create_post(view, pile), create_pile(view), kit::refresh(view)];
        let rows = kit::rows_or(rows, &title, "Press Enter to write a post.", &actions);
        Page::new("Mound", kit::list(rows, kit::searched("Search your posts", screen, more)))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save-post" => {
                kit::typed(screen, payload);
                let content = kit::entry(payload, "content").to_owned();
                let problem = if content.is_empty() { Some("Write something first") } else { (content.len() > LONGEST).then_some("This post is too long") };
                kit::check(screen, problem.map(|error| ("content".to_owned(), error.to_owned())).into_iter().collect())?;
                let chosen = kit::entry(payload, "highlight").to_owned();
                let pile = PathBuf::from(text(screen, "path"));
                blocking(move |home| {
                    // Only a journal that Pile knows is written to.
                    if !files::piles(home)?.iter().any(|known| Path::new(text(known, "path")) == pile) {
                        return Err(Fault::titled("The Post Was Not Created", "Pile does not know this journal any more. Go back and refresh."));
                    }
                    files::create_post(&pile, &content, HIGHLIGHTS.iter().find(|one| one.name == chosen), chrono::Local::now())
                })
                .await?;
                Ok(After::Done("Created the post".into(), text(screen, "name").to_owned()))
            }
            "save-pile" => {
                kit::typed(screen, payload);
                let name = kit::entry(payload, "name").to_owned();
                let mut errors: kit::Errors = files::problem(&name, cfg!(windows)).map(|error| ("name".to_owned(), error.to_owned())).into_iter().collect();
                let place = kit::entries(payload, "path").into_iter().next().unwrap_or_default();
                if place.is_empty() {
                    errors.push(("path".into(), "Choose a folder".into()));
                }
                kit::check(screen, errors)?;
                let theme = if kit::entry(payload, "theme") == "dark" { "dark" } else { "light" };
                let made = name.clone();
                let path = blocking(move |home| files::create_pile(home, &made, theme, Path::new(&place))).await?;
                // The new journal is the chosen one from now on.
                Ok(After::Next(json!({"pile": path}), "Created the pile".into(), kit::line(&name)))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

fn draw_post_form(screen: &Value, view: &mut View) -> Page {
    let mut highlights = vec![json!(["None", "None"])];
    highlights.extend(HIGHLIGHTS.iter().map(|one| json!([one.name, format!("{} {}", one.sign, one.name)])));
    let children = vec![
        kit::field("TextArea", "content", "What Are You Thinking?", screen, json!(""), json!({"placeholder": "Markdown works here"})),
        kit::field("Dropdown", "highlight", "Highlight", screen, json!("None"), json!({"options": highlights})),
        kit::describe("Pile", text(screen, "name")),
    ];
    Page::new("Create Post", kit::form(children, vec![view.submit("Create Post", "save-post", Value::Null)]))
}

fn draw_pile_form(screen: &Value, view: &mut View) -> Page {
    let children = vec![
        kit::input("name", "Name", screen, "", "Journal"),
        kit::field("FilePicker", "path", "Location", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false})),
        kit::field("Dropdown", "theme", "Theme", screen, json!("light"), json!({"options": [["dark", "Dark"], ["light", "Light"]]})),
    ];
    Page::new("Create Pile", kit::form(children, vec![view.submit("Create Pile", "save-pile", Value::Null)]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Mound, ctx, command, op, payload, state).await
}
