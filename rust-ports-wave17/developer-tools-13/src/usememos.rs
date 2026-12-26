//! The newest memos of a Memos server. With an AI key each one gets a short title, a few at a time
//! while the list is already on screen; finished titles are kept.
//!
//! Servers up to 0.23 name a memo by `uid` and send archived ones along (`rowStatus`). Newer ones
//! name it `memos/<id>`, call the same thing `state`, and list archived memos only when asked.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "summaries";
/// Titles asked for at the same time.
const BATCH: usize = 5;
/// Kept titles. When there are more, only those of the memos on screen stay.
const KEPT: usize = 2000;

struct Ai {
    url: Result<String, Fault>,
    key: String,
    model: String,
    language: String,
}

struct Memos {
    server: Result<String, Fault>,
    token: Result<String, Fault>,
    ai: Option<Ai>,
}

/// One memo of either kind of server.
fn memo(raw: &Value, server: &str) -> Option<Value> {
    let uid = ui::clean_line(text(raw, "uid"), 200);
    let id = text(raw, "name").strip_prefix("memos/").unwrap_or_default();
    let (id, page) = if uid.is_empty() { (id, "memos") } else { (uid.as_str(), "m") };
    if id.is_empty() {
        return None;
    }
    let place = if uid.is_empty() { text(raw, "state") } else { text(raw, "rowStatus") };
    Some(json!({
        "id": id, "old": !uid.is_empty(), "url": format!("{server}/{page}/{}", sdk::encode_component(id)),
        "pinned": raw["pinned"] == true, "archived": place == "ARCHIVED",
        "content": ui::bounded(text(raw, "content"), 60_000), "tags": kit::strings(&raw["tags"]).join(", "),
        "created": text(raw, "createTime"), "updated": text(raw, "updateTime"),
    }))
}

fn section(memo: &Value) -> usize {
    match (memo["archived"] == true, memo["pinned"] == true) {
        (true, _) => 2,
        (_, true) => 0,
        _ => 1,
    }
}

impl Ai {
    fn mark(&self, content: &str) -> String {
        Sha256::digest(format!("{}\n{content}", self.language)).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    async fn title(&self, content: &str) -> Result<String, Fault> {
        let url = format!("{}/chat/completions", self.url.clone()?);
        let system = format!("Summarize what the user sends as one short title. Write it in {}, and answer with nothing but the title.", self.language);
        let body = json!({"model": self.model, "messages": [{"role": "system", "content": system}, {"role": "user", "content": content}]});
        // Titles cost the user money: each is asked for once.
        let request = Request::post(url, body).bearer(&self.key).allow_http().timeout(45).limit(1024 * 1024);
        let reply = request.send().await.map_err(|error| Fault::titled("No Answer", error))?;
        let answer = kit::judge(reply, "The AI service")?;
        let title = ui::clean_line(text(&answer["choices"][0]["message"], "content"), 300);
        if title.is_empty() { Err(kit::unreadable("The AI service")) } else { Ok(title) }
    }
}

impl Memos {
    async fn list(&self, extra: &str) -> Result<Vec<Value>, Fault> {
        let (server, token) = (self.server.clone()?, self.token.clone()?);
        let url = format!("{server}/api/v1/memos?pageSize=30{extra}");
        let request = || Request::get(&url).bearer(&token).header("Accept", "application/json").allow_http().limit(8 * 1024 * 1024);
        let answer = kit::judge(kit::read(request).await?, "The Memos server")?;
        // A server without memos may leave the list out.
        if !answer.is_object() || !(answer["memos"].is_array() || answer["memos"].is_null()) {
            return Err(kit::unreadable("The Memos server"));
        }
        Ok(kit::array(&answer["memos"]).iter().filter_map(|raw| memo(raw, &server)).collect())
    }

    async fn fetch(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let mut all = self.list("").await?;
        if all.iter().all(|memo| memo["old"] != true) {
            let archived = self.list("&state=ARCHIVED").await?;
            let more = archived.into_iter().filter(|memo| memo["archived"] == true && all.iter().all(|known| known["id"] != memo["id"])).collect::<Vec<_>>();
            all.extend(more);
        }
        all.sort_by_key(section);
        if let Some(ai) = &self.ai {
            // Without a readable store the titles are made again.
            let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            for memo in &mut all {
                let content = text(memo, "content").trim();
                if !content.is_empty() {
                    let mark = ai.mark(content);
                    memo["summary"] = store[&mark].clone();
                    memo["mark"] = json!(mark);
                }
            }
        }
        screen["rows"] = json!(all);
        screen["trouble"] = Value::Null;
        Ok(())
    }

    /// Makes the next titles. The first failure ends it; the list stays usable with the texts.
    async fn summarize(&self, ctx: &ExtensionContext, ai: &Ai, screen: &mut Value) -> Result<(), Fault> {
        let waiting: Vec<(String, String)> = pending(screen).take(BATCH).map(|memo| (text(memo, "mark").to_owned(), text(memo, "content").to_owned())).collect();
        let mut made = vec![];
        let mut trouble = None;
        let mut work = tokio::task::JoinSet::new();
        for (mark, content) in waiting {
            let ai = Ai { url: ai.url.clone(), key: ai.key.clone(), model: ai.model.clone(), language: ai.language.clone() };
            work.spawn(async move { (mark, ai.title(&content).await) });
        }
        while let Some(result) = work.join_next().await {
            match result {
                Ok((mark, Ok(title))) => made.push((mark, title)),
                Ok((_, Err(fault))) => trouble = Some(fault),
                Err(_) => trouble = Some("The work was interrupted".into()),
            }
        }
        let mut on_screen = vec![];
        for memo in screen["rows"].as_array_mut().into_iter().flatten() {
            if let Some((_, title)) = made.iter().find(|(mark, _)| memo["mark"] == **mark) {
                memo["summary"] = json!(title);
            }
            on_screen.push(text(memo, "mark").to_owned());
        }
        screen["trouble"] = trouble.map_or(Value::Null, |fault| json!(fault.message));
        let saved = sdk::update_store(ctx, STORE, move |store| {
            if let Some(kept) = store.as_object_mut() {
                if kept.len() > KEPT {
                    kept.retain(|mark, _| on_screen.contains(mark));
                }
                kept.extend(made.into_iter().map(|(mark, title)| (mark, json!(title))));
            }
            Ok(())
        });
        // Titles that could not be kept are only made again next time.
        let _ = saved.await;
        Ok(())
    }
}

/// The memos that still need a title.
fn pending(screen: &Value) -> impl Iterator<Item = &Value> {
    kit::array(&screen["rows"]).iter().filter(|memo| memo["mark"].is_string() && !memo["summary"].is_string())
}

impl App for Memos {
    fn home(&self, _: &Value) -> Value {
        kit::listing("memos", json!({"live": true}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match &self.ai {
            Some(ai) if screen["rows"].is_array() => self.summarize(ctx, ai, screen).await?,
            _ => self.fetch(ctx, screen).await?,
        }
        let unfinished = screen["trouble"].is_null() && pending(screen).next().is_some();
        screen["live"] = json!(unfinished);
        if unfinished {
            kit::again(ctx, Duration::from_millis(50));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let words = |memo: &&Value| format!("{} {} {}", text(memo, "summary"), text(memo, "content"), text(memo, "tags"));
        let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
        let mut children = vec![];
        for memo in rows {
            let content = text(memo, "content");
            let title = memo["summary"].as_str().unwrap_or(content);
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", text(memo, "url"));
            actions.push(view.action("Refresh", "reload", Value::Null));
            let mut row = Row { id: text(memo, "id"), title, actions, ..Row::default() }.build();
            let time = |name| kit::moment(text(memo, name), "%b %-d, %Y %H:%M");
            let facts = vec![kit::fact("Summary", title), kit::fact("Tags", text(memo, "tags")), kit::fact("Created At", time("created")), kit::fact("Updated At", time("updated"))];
            kit::aside(&mut row, content, facts);
            children.push((["Pinned", "Common", "Archived"][section(memo)].to_owned(), row));
        }
        let mut children = kit::sections(children);
        if let Some(why) = screen["trouble"].as_str() {
            let actions = vec![view.action("Refresh", "reload", Value::Null), view.action("Open Settings", "settings", Value::Null)];
            let mut row = Row { id: "trouble", title: "Some Titles Are Missing", icon: kit::icon("raycast-warning", "orange"), actions, ..Row::default() }.build();
            kit::aside(&mut row, &ui::escape_markdown(why), vec![]);
            children.insert(0, row);
        }
        if children.is_empty() {
            let ids = [view.action("Refresh", "reload", Value::Null)];
            children.push(kit::nothing(screen, "No Memos", "The server listed no memos for this token.", &ids));
        }
        let mut list = kit::searchable(screen, "Search memos", hidden, children);
        list["props"]["isShowingDetail"] = json!(true);
        Page::new("List Memos", list)
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "reload" {
            screen["rows"] = Value::Null;
            return Ok(After::Reload);
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let server = kit::server(text(preferences, "memosServerUrl"), "Memos Server URL");
    if command == "open-memos" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, &server.map_err(|fault| fault.message)?).await?;
        return Ok(sdk::no_view(""));
    }
    let base = text(preferences, "openAiBasePath").trim();
    let ai = (!text(preferences, "openAiApiKey").trim().is_empty()).then(|| {
        let key = kit::secret(preferences, "openAiApiKey", "OpenAI API Key");
        Ai {
            url: key.clone().and(kit::server(if base.is_empty() { "https://api.openai.com/v1" } else { base }, "OpenAI Base Path")),
            key: key.unwrap_or_default(),
            model: ui::clean_line(text(preferences, "model"), 200),
            language: if text(preferences, "language") == "en-US" { "English".into() } else { "Chinese".into() },
        }
    });
    let app = Memos { server, token: kit::secret(preferences, "memosServerToken", "Memos Server Token"), ai };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memos_of_old_and_new_servers_are_read() {
        let old = memo(&json!({"name": "memos/12", "uid": "aB/c", "rowStatus": "ARCHIVED", "pinned": true, "content": "Ж"}), "https://m.example").unwrap();
        assert_eq!((text(&old, "url"), section(&old), &old["old"]), ("https://m.example/m/aB%2Fc", 2, &json!(true)));
        let new = memo(&json!({"name": "memos/x1", "state": "NORMAL", "pinned": true, "tags": ["a", 5, "б"]}), "https://m.example").unwrap();
        assert_eq!((text(&new, "url"), section(&new), text(&new, "tags")), ("https://m.example/memos/x1", 0, "a, б"));
        assert!(memo(&json!({"content": "x"}), "s").is_none() && memo(&json!(4), "s").is_none());
    }

    #[test]
    fn only_memos_with_text_wait_for_a_title() {
        let screen = json!({"rows": [{"mark": "a"}, {"mark": "b", "summary": "B"}, {"content": ""}]});
        assert_eq!(pending(&screen).count(), 1);
    }
}
