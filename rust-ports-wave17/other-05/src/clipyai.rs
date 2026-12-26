//! Clipyai: ready-made prompts for the text or picture on the clipboard, chats about it, and a
//! history of the actions.
//!
//! The clipboard is read when the command opens, to show it. It is sent to OpenAI only by an
//! action, together with the prompt, and nothing else is.
mod openai;
mod shelf;
mod task;

use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use std::sync::Arc;
use task::{Phase, Run};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MOST_TEXT: usize = 200_000;
const MOST_MESSAGES: usize = 200;

async fn clipboard(ctx: &ExtensionContext) -> Value {
    let read = |format: &'static str| async move { ctx.host("host.clipboard.read", json!({"format": format})).await.unwrap_or_default() };
    let (text, picture) = (read("text").await, read("image").await);
    let text = text.as_str().or_else(|| text["text"].as_str()).unwrap_or_default().trim().to_owned();
    let picture = picture.as_str().or_else(|| picture["data"].as_str()).unwrap_or_default();
    let picture = picture.rsplit(',').next().unwrap_or_default().to_owned();
    let problem = if text.len() > MOST_TEXT {
        "The text on the clipboard is too long: 200 KB at most."
    } else if picture.len() > shelf::MOST_PICTURE {
        "The picture on the clipboard is too large: 15 MB at most."
    } else {
        ""
    };
    if !problem.is_empty() {
        return json!({"type": "empty", "problem": problem});
    }
    let kind = match (text.is_empty(), picture.is_empty()) {
        (true, true) => "empty",
        (false, true) => "text",
        (true, false) => "image",
        (false, false) => "mixed",
    };
    json!({"type": kind, "text": ui::bounded(&text, MOST_TEXT), "picture": if picture.is_empty() { String::new() } else { shelf::hold(picture) }})
}

/// The clipboard after a prompt, or alone, as the first message of a conversation.
fn first_message(prompt: &str, clip: &Value) -> Value {
    let parts = [prompt.trim(), kit::text(clip, "text")];
    let text = parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
    json!({"role": "user", "text": text, "picture": clip["picture"]})
}

/// The messages in the shape of the API, with their pictures.
async fn wire(ctx: &ExtensionContext, messages: &[Value]) -> Result<Value, Fault> {
    let mut out = vec![];
    for message in messages {
        let (text, name) = (kit::text(message, "text"), kit::text(message, "picture"));
        let content = if name.is_empty() {
            json!(text)
        } else {
            let url = format!("data:image/png;base64,{}", shelf::picture(ctx, name).await?);
            let mut parts = vec![json!({"type": "image_url", "image_url": {"url": url, "detail": "high"}})];
            if !text.is_empty() {
                parts.insert(0, json!({"type": "text", "text": text}));
            }
            json!(parts)
        };
        out.push(json!({"role": message["role"], "content": content}));
    }
    Ok(json!(out))
}

fn history_limit(payload: &Value) -> usize {
    kit::setting(payload, "historyLimit").and_then(|limit| limit.parse().ok()).unwrap_or(20)
}

/// Keeps the answer of a quick action. Chats are not part of the history.
async fn keep(ctx: &ExtensionContext, payload: &Value, run: &Run) -> Result<(), Fault> {
    let text = run.snapshot().text;
    if run.question["hotkey"].is_null() || text.trim().is_empty() {
        return Ok(());
    }
    let entry = json!({"at": kit::now(), "hotkey": run.question["hotkey"], "clip": run.question["clip"], "text": text});
    shelf::remember(ctx, entry, history_limit(payload)).await
}

/// Ends what is running and keeps what has arrived.
async fn finish(ctx: &ExtensionContext, payload: &Value) -> Result<(), Fault> {
    match task::run(payload) {
        Some(run) if run.stop().await => keep(ctx, payload, &run).await,
        _ => Ok(()),
    }
}

/// Asks in the background. `question` holds the id of the screen and the messages.
async fn start(ctx: &ExtensionContext, payload: &Value, question: Value) -> Result<(), Fault> {
    finish(ctx, payload).await?;
    let (payload_there, messages) = (payload.clone(), kit::array(&question["messages"]).to_vec());
    task::start(ctx, payload, question, move |ctx: ExtensionContext, run: Arc<Run>| async move {
        let messages = wire(&ctx, &messages).await?;
        openai::ask(&ctx, &payload_there, messages, &run).await?;
        keep(&ctx, &payload_there, &run).await
    })
}

fn new_id() -> String {
    format!("s{}", kit::now())
}

fn preview(clip: &Value) -> String {
    if !kit::text(clip, "problem").is_empty() {
        return kit::text(clip, "problem").into();
    }
    let text = kit::text(clip, "text");
    let mut out: String = text.chars().take(100).collect();
    if out.len() < text.len() {
        out.push_str("...");
    }
    if !kit::text(clip, "picture").is_empty() {
        out.push_str(" [1 image]");
    }
    if out.is_empty() { "Copy a text or a picture, then refresh.".into() } else { out }
}

/// A message without its picture, as text.
fn said(message: &Value) -> String {
    let picture = if kit::text(message, "picture").is_empty() { "" } else { "[1 Image] " };
    format!("{picture}{}", kit::text(message, "text"))
}

struct Clipyai;

impl Clipyai {
    fn settings_actions(view: &mut View) -> Vec<String> {
        vec![
            view.action("View History", "push", json!({"kind": "history", "search": "here"})),
            view.action("Manage Hotkeys", "push", json!({"kind": "hotkeys", "search": "here"})),
            view.action("Open Extension Settings", "settings", Value::Null),
            view.action("Refresh Clipboard", "refresh", Value::Null),
        ]
    }

    fn menu_list(screen: &Value, view: &mut View) -> Value {
        let clip = &screen["clip"];
        let (kind, ready) = (kit::text(clip, "type"), clip["type"] != "empty");
        let mark = match kind {
            "text" => "🔤",
            "image" => "🖼️",
            "mixed" => "📄",
            _ => "⚠️",
        };
        let state = if ready { "Ready" } else { "No content" };
        let more = Self::settings_actions(view);
        let with = |first: Vec<String>| [first, more.clone()].concat();
        let mut rows = vec![json!({"part": "Chat", "title": "Start Chat", "subtitle": format!("Begin a conversation with the clipboard ({kind})")})];
        rows.extend(kit::array(&screen["hotkeys"]).iter().map(|hotkey| json!({"part": "Quick Actions", "title": hotkey["title"], "subtitle": hotkey["subtitle"], "hotkey": hotkey})));
        rows.push(json!({"part": "Clipboard Preview", "title": format!("Current Clipboard ({kind})"), "subtitle": preview(clip), "preview": true}));
        let (shown, scroll) = kit::visible(screen, rows.iter(), |row| format!("{} {}", kit::text(row, "title"), kit::text(row, "subtitle")));
        let mut out = vec![];
        for (index, row) in shown.into_iter().enumerate() {
            let title = kit::text(row, "title");
            let (icon, actions, extra) = if row["hotkey"].is_object() {
                (shelf::sign(kit::text(&row["hotkey"], "icon")), with(vec![view.action(title, "run", row["hotkey"].clone())]), state.to_owned())
            } else if row["preview"] == true {
                let length = kit::text(clip, "text").chars().count() + if kit::text(clip, "picture").is_empty() { 0 } else { 1000 };
                let copy = if kit::text(clip, "text").is_empty() { vec![] } else { vec![view.action("Copy Clipboard Text", "copy-clip", Value::Null)] };
                let mut actions = with(copy);
                // Return on this row reads the clipboard again.
                actions.rotate_right(1);
                (kit::icon(mark, "blue"), actions, if ready { format!("~{length} chars") } else { "Empty".into() })
            } else {
                (kit::icon("💬", "blue"), with(vec![view.action(title, "chat", Value::Null)]), state.to_owned())
            };
            out.push((kit::text(row, "part").to_owned(), Row { id: &index.to_string(), title, subtitle: kit::text(row, "subtitle"), icon, extras: vec![extra], actions }.build()));
        }
        let children = if out.is_empty() { vec![kit::nothing("No Hotkey Found", "No hotkey has these words.", &more)] } else { kit::sections(out) };
        kit::list(children, kit::props(screen, "Search hotkeys...", scroll))
    }

    fn hotkey_list(screen: &Value, view: &mut View) -> Value {
        let add = view.action("Add New Hotkey", "push", json!({"kind": "hotkey", "hotkey": {"id": new_id(), "icon": "dot"}, "new": true}));
        let reset = kit::danger(view, "Reset to Defaults", "reset", Value::Null);
        let (shown, more) = kit::visible(screen, kit::array(&screen["hotkeys"]).iter(), |row| format!("{} {}", kit::text(row, "title"), kit::text(row, "subtitle")));
        let mut rows = vec![];
        for hotkey in shown {
            let edit = view.action("Edit Hotkey", "push", json!({"kind": "hotkey", "hotkey": hotkey}));
            let delete = kit::danger(view, "Delete Hotkey", "delete", json!({"id": hotkey["id"], "title": hotkey["title"]}));
            let actions = vec![edit, delete, add.clone(), reset.clone()];
            rows.push(Row { id: kit::text(hotkey, "id"), title: kit::text(hotkey, "title"), subtitle: kit::text(hotkey, "subtitle"), icon: shelf::sign(kit::text(hotkey, "icon")), extras: vec![], actions }.build());
        }
        let children = if rows.is_empty() { vec![kit::nothing("No Hotkeys", "Add one, or go back to the first six.", &[add, reset])] } else { vec![ui::section("Hotkeys", rows)] };
        kit::list(children, kit::props(screen, "Search hotkeys...", more))
    }

    fn history_list(screen: &Value, view: &mut View) -> Value {
        let clear = kit::danger(view, "Clear History", "clear", Value::Null);
        let (shown, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| kit::text(row, "title").to_owned());
        let mut rows = vec![];
        for row in shown {
            let actions = vec![view.action("Open Result", "push", json!({"kind": "result", "id": new_id(), "entry": row["id"]})), view.action("Copy Result", "copy-entry", row["id"].clone()), clear.clone()];
            let when = kit::local(row["at"].as_i64().unwrap_or(0), "%Y-%m-%d %H:%M");
            let extras = vec![format!("{} chars", row["length"].as_u64().unwrap_or(0))];
            rows.push(Row { id: kit::text(row, "id"), title: kit::text(row, "title"), subtitle: &when, icon: shelf::sign(kit::text(row, "icon")), extras, actions }.build());
        }
        let children = if rows.is_empty() {
            let back = view.action("Back", "back", Value::Null);
            vec![kit::nothing("No History", "Every quick action is kept here on this computer: its prompt, the clipboard text or picture, and the answer.", &[back])]
        } else {
            // Say what is stored, where the user can delete it.
            vec![ui::section("Kept on this computer: prompt, clipboard contents and answer", rows)]
        };
        kit::list(children, kit::props(screen, "Search history...", more))
    }

    fn hotkey_form(screen: &Value, view: &mut View) -> Value {
        let hotkey = &screen["hotkey"];
        let id = |name: &str| format!("{name}-{}", kit::text(hotkey, "id"));
        let field = |kind: &str, name: &str, title: &str, hint: &str| kit::field(kind, &id(name), title, json!(kit::text(hotkey, name)), json!({"placeholder": hint, "required": true}));
        let icons = shelf::ICONS.iter().map(|(name, title, sign)| ((*name).to_owned(), format!("{sign} {title}"))).collect();
        let fields = vec![
            field("TextField", "title", "Title", "Name of the action"),
            field("TextField", "subtitle", "Subtitle", "What it does, in a few words"),
            field("TextArea", "prompt", "Prompt", "What the AI should do with the clipboard"),
            kit::choice(&id("icon"), "Icon", kit::text(hotkey, "icon"), icons),
        ];
        let save = view.submit(if screen["new"] == true { "Add Hotkey" } else { "Update Hotkey" }, "save", Value::Null);
        let cancel = view.action("Cancel", "back", Value::Null);
        kit::form(fields, vec![save, cancel])
    }

    /// The actions that every page with an answer has: stop it, or ask once more after a failure.
    fn answer_actions(screen: &Value, view: &mut View) -> Vec<String> {
        let mut out = vec![];
        if screen["phase"] == "working" {
            out.push(view.action("Stop", "stop", Value::Null));
        }
        let fault = &screen["trouble"];
        if fault.is_object() {
            out.push(view.action("Try Again", "again", Value::Null));
            if fault["settings"] == true {
                out.insert(0, view.action("Open Settings", "settings", Value::Null));
            }
            if let Some((title, url)) = fault["link"][0].as_str().zip(fault["link"][1].as_str()) {
                out.push(kit::open(view, title, url));
            }
        }
        out
    }

    fn status(screen: &Value) -> String {
        match kit::text(screen, "phase") {
            "working" => "Thinking...",
            "failed" => "Failed",
            "stopped" => "Stopped",
            _ => "Ready",
        }
        .into()
    }

    fn trouble(screen: &Value) -> String {
        let fault = &screen["trouble"];
        if !fault.is_object() {
            return String::new();
        }
        format!("**{}**\n\n{}\n\n", ui::escape_markdown(kit::text(fault, "title")), ui::escape_markdown(kit::text(fault, "message")))
    }

    fn result_page(screen: &Value, view: &mut View) -> Value {
        let (text, title) = (kit::text(screen, "text"), kit::text(&screen["hotkey"], "title"));
        let mut actions = Self::answer_actions(screen, view);
        if !text.is_empty() {
            actions.push(view.action("Copy Result", "copy-result", Value::Null));
        }
        if !text.is_empty() && screen["phase"] != "working" {
            actions.push(view.action("Expand to Chat", "expand", Value::Null));
        }
        actions.push(view.action("Back", "back", Value::Null));
        let waiting = if text.is_empty() && screen["phase"] == "working" { "*Waiting for the answer...*" } else { "" };
        let markdown = format!("# {}\n\n{}{waiting}{text}", ui::escape_markdown(title), Self::trouble(screen));
        let mut facts = vec![
            Fact::Label("Action", title.into()),
            Fact::Label("Status", Self::status(screen)),
            Fact::Label("Characters", text.chars().count().to_string()),
            Fact::Label("Words", text.split_whitespace().count().to_string()),
        ];
        if !kit::text(&screen["clip"], "picture").is_empty() {
            facts.push(Fact::Label("Images", "1".into()));
        }
        kit::detail(&markdown, facts, actions)
    }

    fn chat_page(screen: &Value, view: &mut View) -> Value {
        let messages = kit::array(&screen["messages"]);
        let working = screen["phase"] == "working";
        let mut actions = Self::answer_actions(screen, view);
        if !working {
            let form = json!({"kind": "message", "chat": screen["id"], "messages": messages});
            actions.insert(0, view.action("Send Message", "push", form));
        }
        if messages.iter().any(|message| message["role"] == "assistant") {
            actions.push(view.action("Copy Last Response", "copy-last", Value::Null));
        }
        actions.push(view.action("Copy Full Conversation", "copy-chat", Value::Null));
        actions.push(view.action("Back to Menu", "back", Value::Null));
        let mut pages = vec![];
        if working && messages.last().is_some_and(|message| message["role"] == "user") {
            pages.push("## 🤖 Assistant\n\n*Thinking...*".to_owned());
        }
        // The newest message is at the top, where it can be read without scrolling.
        for message in messages.iter().rev() {
            pages.push(if message["role"] == "user" { format!("## 🧑‍💻 You\n\n{}", ui::escape_markdown(&said(message))) } else { format!("## 🤖 Assistant\n\n{}", said(message)) });
        }
        let markdown = format!("{}{}", Self::trouble(screen), pages.join("\n\n---\n\n"));
        let facts = vec![
            Fact::Label("Messages", messages.len().to_string()),
            Fact::Label("Characters", messages.iter().map(|message| said(message).chars().count()).sum::<usize>().to_string()),
            Fact::Line,
            Fact::Label("Status", Self::status(screen)),
        ];
        kit::detail(&markdown, facts, actions)
    }

    /// Takes over what the task of this screen has so far.
    fn follow(screen: &mut Value, payload: &Value) {
        let Some(run) = task::run(payload).filter(|run| run.question["id"] == screen["id"]) else {
            if screen["phase"] == "working" {
                screen["phase"] = json!("stopped");
            }
            return;
        };
        let now = run.snapshot();
        if screen["kind"] == "chat" {
            let mut messages = kit::array(&run.question["messages"]).to_vec();
            if !now.text.is_empty() {
                messages.push(json!({"role": "assistant", "text": now.text}));
            }
            screen["messages"] = json!(messages);
        } else {
            screen["text"] = json!(now.text);
        }
        let (phase, trouble) = match now.phase {
            Phase::Working => ("working", Value::Null),
            Phase::Done => ("done", Value::Null),
            Phase::Stopped => ("stopped", Value::Null),
            Phase::Failed(fault) => ("failed", json!({"title": fault.title, "message": fault.message, "settings": fault.settings, "link": fault.link})),
        };
        (screen["phase"], screen["trouble"]) = (json!(phase), trouble);
    }
}

impl App for Clipyai {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "menu", "search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "menu" => {
                screen["version"] = json!(shelf::version());
                screen["hotkeys"] = json!(shelf::hotkeys(ctx).await?);
                screen["clip"] = clipboard(ctx).await;
            }
            "hotkeys" => screen["hotkeys"] = json!(shelf::hotkeys(ctx).await?),
            "history" => {
                let row = |entry: &Value| json!({"id": entry["id"], "at": entry["at"], "title": entry["hotkey"]["title"], "icon": entry["hotkey"]["icon"], "length": kit::text(entry, "text").chars().count()});
                screen["rows"] = shelf::history(ctx).await?.iter().map(row).collect();
            }
            "result" if screen["entry"].is_string() && !screen["text"].is_string() => {
                let entry = shelf::history(ctx).await?.into_iter().find(|entry| entry["id"] == screen["entry"]);
                let entry = entry.ok_or_else(|| Fault::titled("Entry Deleted", "This entry is no longer in the history."))?;
                for part in ["text", "clip", "hotkey"] {
                    screen[part] = entry[part].clone();
                }
            }
            "result" | "chat" => Self::follow(screen, payload),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "hotkeys" => ("Manage Hotkeys".into(), Self::hotkey_list(screen, view)),
            "history" => ("History".into(), Self::history_list(screen, view)),
            "hotkey" => (if screen["new"] == true { "Add Hotkey" } else { "Edit Hotkey" }.into(), Self::hotkey_form(screen, view)),
            "result" => (kit::text(&screen["hotkey"], "title").into(), Self::result_page(screen, view)),
            "chat" => ("Chat".into(), Self::chat_page(screen, view)),
            "message" => {
                let id = format!("message-{}", kit::array(&screen["messages"]).len());
                let field = kit::field("TextArea", &id, "Your Message", json!(""), json!({"placeholder": "Type your message here..."}));
                let actions = vec![view.submit("Send Message", "send", json!(id)), view.action("Cancel", "back", Value::Null)];
                ("Send Message".into(), kit::form(vec![field], actions))
            }
            _ => ("Clipyai".into(), Self::menu_list(screen, view)),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let missing = || Fault::titled("No Content", "There is no text or picture on the clipboard. Copy something, then refresh.");
        match verb {
            "run" => {
                let clip = screen["clip"].clone();
                if clip["type"] == "empty" {
                    return Err(missing());
                }
                let id = new_id();
                let messages = [first_message(kit::text(&data, "prompt"), &clip)];
                start(ctx, payload, json!({"id": id, "messages": messages, "hotkey": data, "clip": clip})).await?;
                return Ok(After::Push(json!({"kind": "result", "id": id, "hotkey": data, "clip": clip, "text": ""})));
            }
            "chat" if screen["clip"]["type"] == "empty" => return Err(missing()),
            "chat" => return Ok(After::Push(json!({"kind": "chat", "id": new_id(), "messages": [first_message("", &screen["clip"])]}))),
            "expand" => {
                let messages = [first_message(kit::text(&screen["hotkey"], "prompt"), &screen["clip"]), json!({"role": "assistant", "text": screen["text"]})];
                return Ok(After::Push(json!({"kind": "chat", "id": new_id(), "messages": messages})));
            }
            "send" => {
                let text = form[data.as_str().unwrap_or_default()].as_str().unwrap_or_default().trim();
                if text.is_empty() {
                    return Err(Fault::titled("Empty Message", "Write a message first."));
                }
                let mut messages = kit::array(&screen["messages"]).to_vec();
                if text.len() > MOST_TEXT || messages.len() >= MOST_MESSAGES {
                    return Err(Fault::titled("Too Long", "This conversation is too long. Start a new chat."));
                }
                messages.push(json!({"role": "user", "text": ui::bounded(text, MOST_TEXT)}));
                start(ctx, payload, json!({"id": screen["chat"], "messages": messages})).await?;
                return Ok(After::Back(String::new()));
            }
            "again" => {
                let question = match kit::text(screen, "kind") {
                    "chat" => {
                        let mut messages = kit::array(&screen["messages"]).to_vec();
                        if messages.last().is_some_and(|message| message["role"] == "assistant") {
                            messages.pop();
                        }
                        json!({"id": screen["id"], "messages": messages})
                    }
                    _ => json!({"id": screen["id"], "messages": [first_message(kit::text(&screen["hotkey"], "prompt"), &screen["clip"])], "hotkey": screen["hotkey"], "clip": screen["clip"]}),
                };
                start(ctx, payload, question).await?;
                return Ok(After::Reload);
            }
            "stop" => {
                finish(ctx, payload).await?;
                return Ok(After::Reload);
            }
            "copy-clip" | "copy-result" | "copy-last" | "copy-chat" | "copy-entry" => {
                let messages = kit::array(&screen["messages"]);
                let text = match verb {
                    "copy-clip" => kit::text(&screen["clip"], "text").to_owned(),
                    "copy-result" => kit::text(screen, "text").to_owned(),
                    "copy-last" => messages.iter().rev().find(|message| message["role"] == "assistant").map(said).unwrap_or_default(),
                    "copy-chat" => messages.iter().rev().map(|message| format!("{}: {}", kit::text(message, "role"), said(message))).collect::<Vec<_>>().join("\n\n"),
                    _ => shelf::history(ctx).await?.iter().find(|entry| entry["id"] == data).map(|entry| kit::text(entry, "text").to_owned()).unwrap_or_default(),
                };
                if text.is_empty() {
                    return Err("There is nothing to copy".into());
                }
                ui::copy_text(ctx, &text, "Copied").await?;
                return Ok(After::Said("Copied to the clipboard".into()));
            }
            "save" => {
                let id = kit::text(&screen["hotkey"], "id").to_owned();
                let value = |name: &str| kit::text(form, &format!("{name}-{id}")).trim().to_owned();
                let hotkey = json!({"id": id, "title": ui::clean_line(&value("title"), 200), "subtitle": ui::clean_line(&value("subtitle"), 300), "prompt": ui::bounded(&value("prompt"), 20_000), "icon": value("icon")});
                if ["title", "subtitle", "prompt"].iter().any(|name| kit::text(&hotkey, name).is_empty()) {
                    return Err(Fault::titled("Missing Fields", "Fill in the title, the subtitle and the prompt."));
                }
                shelf::save_hotkey(ctx, hotkey).await?;
                return Ok(After::Back("Hotkey saved".into()));
            }
            "delete" => {
                let question = format!("\"{}\" will be deleted.", kit::text(&data, "title"));
                if !kit::confirm(ctx, "Delete Hotkey?", &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                shelf::delete_hotkey(ctx, kit::text(&data, "id").to_owned()).await?;
            }
            "reset" => {
                if !kit::confirm(ctx, "Reset to Defaults?", "All your hotkeys will be replaced by the first six.", "Reset").await? {
                    return Ok(After::Stay);
                }
                shelf::reset_hotkeys(ctx).await?;
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear History?", "All kept prompts, clipboard contents and answers will be deleted from this computer.", "Clear").await? {
                    return Ok(After::Stay);
                }
                shelf::clear_history(ctx).await?;
            }
            _ => return Ok(After::Redraw),
        }
        Ok(After::Reload)
    }

    /// While an answer arrives, and when the hotkeys were changed on another screen.
    fn due(&self, screen: &Value) -> bool {
        screen["phase"] == "working" || (screen["kind"] == "menu" && screen["version"] != shelf::version())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        let kept = finish(ctx, payload).await;
        task::forget(payload);
        return kept.map(|()| sdk::unchanged()).map_err(|fault| fault.message);
    }
    kit::serve(&Clipyai, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_comes_before_the_clipboard() {
        assert_eq!(first_message(" Sum up: ", &json!({"text": "Привет 👋"}))["text"], "Sum up:\n\nПривет 👋");
        assert_eq!(first_message("", &json!({"text": "a", "picture": "p1"})), json!({"role": "user", "text": "a", "picture": "p1"}));
        assert_eq!(first_message("Look:", &json!({"picture": "p1"}))["text"], "Look:");
    }

    #[test]
    fn previews() {
        assert_eq!(preview(&json!({"text": "б".repeat(101)})), format!("{}...", "б".repeat(100)));
        assert_eq!(preview(&json!({"text": "a", "picture": "p"})), "a [1 image]");
        assert!(preview(&json!({"type": "empty"})).starts_with("Copy") && preview(&json!({"problem": "Big"})) == "Big");
    }

    #[test]
    fn the_history_has_a_limit() {
        let limit = |value: &str| history_limit(&json!({"preferences": {"historyLimit": value}}));
        assert_eq!((limit(""), limit("5"), limit("0"), limit("x"), limit("-1")), (20, 5, 0, 20, 20));
    }
}
