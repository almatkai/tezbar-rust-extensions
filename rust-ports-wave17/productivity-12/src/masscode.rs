//! massCode: finds snippets through the API of the massCode app on this computer.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

/// Snippets whose code is loaded together with the list; the app has no event for a selection.
const PREVIEWS: usize = 30;
const EXCERPT: usize = 20_000;
const HOME: &str = "https://masscode.io";

struct Mass {
    port: Option<u16>,
    token: String,
    examples: bool,
}

/// One row per fragment, as the list of massCode's API names them. It has no code.
fn fragments(list: &Value) -> Vec<Value> {
    let mut rows = vec![];
    for snippet in kit::array(list) {
        let Some(id) = snippet["id"].as_u64() else { continue };
        let folder = ui::clean_line(text(&snippet["folder"], "name"), 200);
        for content in kit::array(&snippet["contents"]) {
            let Some(part) = content["id"].as_u64() else { continue };
            rows.push(json!({
                "snippet": id, "part": part, "title": ui::clean_line(text(snippet, "name"), 300),
                "folder": if folder.is_empty() { "Inbox" } else { &folder },
                "label": ui::clean_line(text(content, "label"), 200), "language": ui::clean_line(text(content, "language"), 60),
                "code": content["value"],
            }));
        }
    }
    rows
}

/// Small snippets of our own for trying the list without massCode.
fn examples() -> Value {
    let one = |id: u32, name: &str, folder: Value, language: &str, code: &str| {
        json!({"id": id, "name": name, "folder": folder, "contents": [{"id": 1, "label": "Fragment 1", "language": language, "value": code}]})
    };
    json!([
        one(1, "Read a file line by line", json!({"name": "Python"}), "python", "with open(\"notes.txt\", encoding=\"utf-8\") as notes:\n    for line in notes:\n        print(line.rstrip())"),
        one(2, "Undo the last commit, keep the changes", json!({"name": "Git"}), "shell", "git reset --soft HEAD~1"),
        one(3, "Center a box", json!({"name": "Styles"}), "css", ".box {\n  display: grid;\n  place-items: center;\n}"),
        one(4, "Count rows by day", json!(null), "sql", "SELECT date(created_at) AS day, count(*)\nFROM visits\nGROUP BY day\nORDER BY day DESC;"),
    ])
}

fn code(snippet: &Value, part: u64) -> Option<String> {
    kit::array(&snippet["contents"]).iter().find(|c| c["id"] == part)?["value"].as_str().map(str::to_owned)
}

fn gone() -> Fault {
    Fault::titled("No Code in This Fragment", "massCode has no text for it. It may have been deleted, or not been downloaded yet.")
}

impl Mass {
    /// Asks the app on this computer. The address is fixed; only the port is a setting.
    async fn ask(&self, path: &str) -> Result<Value, Fault> {
        let port = self.port.ok_or_else(|| Fault::setup("Port Not Usable", "The port is a number from 1 to 65535. massCode uses 4321 unless you changed it.", None))?;
        let url = format!("http://127.0.0.1:{port}{path}");
        let request = || {
            let request = Request::get(&url).allow_http().limit(16 * 1024 * 1024);
            if self.token.is_empty() { request } else { request.bearer(&self.token) }
        };
        let reply = kit::read(request).await.map_err(|_| Fault::setup("massCode Does Not Answer", "Start massCode and turn on API integrations in its preferences. The port there and in the extension settings must be the same.", Some(("Get massCode", HOME))))?;
        if reply.status == 401 {
            return Err(Fault::setup("Token Not Accepted", "massCode wants a token. Make one in massCode under Preferences > API and enter it in the extension settings.", None));
        }
        let said = if reply.ok() { String::new() } else { ui::clean_line(text(&reply.json().unwrap_or_default(), "message"), 300) };
        kit::judge(reply, "massCode").map_err(|fault| if said.is_empty() { fault } else { Fault::titled(&fault.title, said) })
    }

    /// The full code of a fragment as it is now.
    async fn full(&self, row: &Value) -> Result<String, Fault> {
        if let Some(code) = row["code"].as_str() {
            return Ok(code.into());
        }
        let snippet = self.ask(&format!("/snippets/{}", row["snippet"].as_u64().unwrap_or_default())).await?;
        code(&snippet, row["part"].as_u64().unwrap_or_default()).ok_or_else(gone)
    }

    /// Loads the code beside the first rows. A snippet that fails shows its reason in its row only.
    async fn previews(&self, screen: &mut Value) {
        let (found, _) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
        let mut wanted: Vec<u64> = found.iter().filter(|row| row["code"].is_null()).filter_map(|row| row["snippet"].as_u64()).collect();
        wanted.dedup();
        wanted.truncate(PREVIEWS);
        let old = screen["loaded"].take();
        let mut loaded = Map::new();
        let mut missing = vec![];
        for id in wanted {
            let key = id.to_string();
            match old[&key].clone() {
                Value::Null => missing.push(id),
                known => drop(loaded.insert(key, known)),
            }
        }
        for batch in missing.chunks(6) {
            let asked = futures(self, batch).await;
            for (id, answer) in batch.iter().zip(asked) {
                let parts = match answer {
                    Ok(snippet) => kit::array(&snippet["contents"]).iter().map(|c| (kit::id(&c["id"]), c["value"].as_str().map_or(Value::Null, |v| json!(ui::bounded(v, EXCERPT))))).collect::<Map<_, _>>().into(),
                    Err(fault) => json!({"error": fault.message}),
                };
                loaded.insert(id.to_string(), parts);
            }
        }
        screen["loaded"] = loaded.into();
    }
}

/// Up to six snippets side by side.
async fn futures(app: &Mass, ids: &[u64]) -> Vec<Result<Value, Fault>> {
    let jobs = ids.iter().map(|id| (app.port, app.token.clone(), *id)).collect();
    kit::fan_out(jobs, 6, |(port, token, id)| async move { Mass { port, token, examples: false }.ask(&format!("/snippets/{id}")).await }).await
}

fn words(row: &&Value) -> String {
    ["title", "folder", "label", "language"].map(|name| text(row, name)).join(" ")
}

fn page(row: &Value, body: &str) -> String {
    format!("**Fragment:** {}\n\n**Language:** {}\n\n{body}", ui::escape_markdown(text(row, "label")), ui::escape_markdown(text(row, "language")))
}

/// What the side panel says about the code of a row.
fn preview(row: &Value, loaded: &Value) -> String {
    let entry = &loaded[row["snippet"].to_string()];
    let part = &entry[row["part"].to_string()];
    let language = text(row, "language");
    let body = match (row["code"].as_str().or(part.as_str()), entry["error"].as_str()) {
        (Some(code), _) => kit::fenced(language, code),
        (None, Some(error)) => ui::escape_markdown(error),
        (None, None) if entry.is_object() => ui::escape_markdown(&gone().message),
        (None, None) => "Press “Show Code” to load it.".into(),
    };
    page(row, &body)
}

impl App for Mass {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "snippets", "server": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "code" {
            screen["code"] = self.full(&screen["row"]).await?.into();
            return Ok(());
        }
        if screen["searching"] != true || !screen["rows"].is_array() {
            let list = if self.examples { examples() } else { self.ask("/snippets?isDeleted=0").await? };
            if !list.is_array() {
                return Err(Fault::setup("Another Program Answered", "Something on this port is not massCode. Check the port in the extension settings.", None));
            }
            screen["rows"] = fragments(&list).into();
            screen["loaded"] = Value::Null;
        }
        if !self.examples {
            self.previews(screen).await;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "code" {
            let (row, code) = (&screen["row"], text(screen, "code"));
            let ids = vec![kit::copy(view, "Copy to Clipboard", code, "Snippet copied"), view.action("Open in massCode", "goto", row["snippet"].clone())];
            return Page::new(text(row, "title"), kit::detail(&page(row, &kit::fenced(text(row, "language"), code)), vec![], ids));
        }
        let (found, more) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
        let mut rows = vec![];
        for row in found {
            let mut ids = vec![
                view.action("Copy to Clipboard", "take", row.clone()),
                view.action("Show Code", "push", json!({"kind": "code", "row": row})),
            ];
            if !self.examples {
                ids.push(view.action("Open in massCode", "goto", row["snippet"].clone()));
            }
            ids.push(kit::refresh(view));
            let mut item = Row {
                id: &format!("{}-{}", row["snippet"], row["part"]),
                title: text(row, "title"),
                icon: kit::icon("raycast-document", "secondary-text"),
                accessories: vec![kit::note(text(row, "folder"))],
                actions: ids,
                ..Row::default()
            }.build();
            kit::aside(&mut item, &preview(row, &screen["loaded"]), vec![]);
            rows.push(item);
        }
        let any = !rows.is_empty();
        if !any {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Snippets", "Snippets that you save in massCode appear here.", &ids));
        }
        let mut root = kit::searchable("Search snippets", more, rows);
        root["props"]["isShowingDetail"] = json!(any);
        Page::new("massCode", root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        if verb == "take" {
            ui::copy_text(ctx, &self.full(&data).await?, "").await?;
            return kit::said("Snippet Copied", text(&data, "title"));
        }
        let id = data.as_u64().ok_or("This snippet has no number")?;
        kit::open_app(ctx, &format!("masscode://goto?snippetId={id}"), "massCode could not be opened. Is it installed?").await?;
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let wishes = &payload["preferences"];
    let port = text(wishes, "port").trim();
    let port = if port.is_empty() { Some(4321) } else { port.parse().ok().filter(|p| *p > 0) };
    let app = Mass { port, token: text(wishes, "token").trim().into(), examples: wishes["enableMockData"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fragment_becomes_a_row() {
        let rows = fragments(&json!([
            {"id": 7, "name": "Мост", "folder": null, "contents": [{"id": 1, "label": "a", "language": "rust"}, {"id": 2}]},
            {"id": "../x", "contents": [{"id": 1}]}, {"id": 8, "contents": null}, 5,
        ]));
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["folder"], &rows[1]["part"]), (&json!("Inbox"), &json!(2)));
        assert!(fragments(&examples()).iter().all(|row| row["code"].is_string()));
    }

    #[test]
    fn a_preview_says_why_it_is_missing() {
        let row = json!({"snippet": 7, "part": 2, "label": "a", "language": "rust", "code": null});
        assert!(preview(&row, &json!({"7": {"2": "let a;"}})).ends_with("```rust\nlet a;\n```"));
        assert!(preview(&row, &json!({"7": {"1": "x"}})).contains("no text for it"));
        assert!(preview(&row, &json!({"7": {"error": "Не найден"}})).contains("Не найден"));
        assert!(preview(&row, &json!({})).contains("Show Code"));
    }
}
