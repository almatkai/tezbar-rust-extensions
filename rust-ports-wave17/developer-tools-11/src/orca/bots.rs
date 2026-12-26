//! Orca's bots: pick one, send it a question and wait for the answer.
use super::cli::{call, Problem};
use super::talk::{self, quote};
use crate::kit::{self, array, entry, line, tag, text, After, Fault, Page, Row, View};
use crate::places;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;

const LAST: &str = "last-bot";
/// How long an answer is waited for, and how many failed looks in a row are forgiven.
const PATIENCE: i64 = 10 * 60_000;
const FAILURES: u64 = 3;

/// The `bot.json` of a folder. Its size is limited, because anything can lie there.
fn described(folder: &Path) -> Option<Value> {
    let file = folder.join("bot.json");
    if std::fs::metadata(&file).ok()?.len() > 1024 * 1024 {
        return None;
    }
    let raw: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let id = text(&raw, "id");
    let name = text(&raw, "name");
    (!id.is_empty()).then(|| json!({"id": id, "name": line(if name.is_empty() { id } else { name }), "agent": text(&raw, "agent"), "folder": folder.to_string_lossy()}))
}

/// The folders of all bots by their id.
fn folders() -> HashMap<String, String> {
    let entries = std::fs::read_dir(places::home().join(".orca").join("bots")).into_iter().flatten().flatten().take(1000);
    entries.filter_map(|entry| described(&entry.path())).map(|bot| (text(&bot, "id").to_owned(), text(&bot, "folder").to_owned())).collect()
}

/// The bot of the setting, if its folder is one.
fn favourite(payload: &Value) -> Option<Value> {
    let folder = kit::pref(payload, "defaultBot");
    described(&places::expand(folder.trim_end_matches(['/', '\\']))).filter(|bot| !folder.is_empty() && !text(bot, "agent").is_empty())
}

fn bots(answer: &Value, folders: &HashMap<String, String>, favourite: &str, last: &str) -> Vec<Value> {
    let known = array(&answer["bots"]).iter().filter(|raw| !text(raw, "id").is_empty());
    let mut bots: Vec<Value> = known
        .map(|raw| {
            let (id, name) = (text(raw, "id"), text(raw, "name"));
            json!({
                "id": id, "name": line(if name.is_empty() { id } else { name }), "agent": raw["agent"], "about": line(text(raw, "specialty")),
                "paused": raw["paused"] == true, "folder": folders.get(id), "favourite": id == favourite,
            })
        })
        .collect();
    bots.sort_by_cached_key(|bot| {
        let id = text(bot, "id");
        let rank = if id == favourite { 0 } else if id == last { 1 } else if bot["paused"] == true { 3 } else { 2 };
        (rank, text(bot, "name").to_lowercase())
    });
    bots
}

/// The first screen of "Ask Default Bot".
pub fn first(payload: &Value) -> Value {
    let question = payload["argumentValues"]["prompt"].as_str().unwrap_or_default().trim();
    if kit::pref(payload, "defaultBot").is_empty() {
        return json!({"view": "bots", "local": true, "question": question});
    }
    match favourite(payload) {
        Some(bot) if question.is_empty() => json!({"view": "ask", "bot": bot}),
        Some(bot) => json!({"view": "answer", "bot": bot, "question": question, "phase": "new"}),
        None => json!({"view": "bad-bot"}),
    }
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "view") {
        "bots" => {
            let answer = call(payload, &["bot", "list"]).await?;
            let last = kit::remembered(ctx, LAST).await;
            let favourite = favourite(payload).unwrap_or_default();
            screen["rows"] = bots(&answer, &folders(), text(&favourite, "id"), last.as_str().unwrap_or_default()).into();
        }
        "bad-bot" => return Err(Fault::setup("Not an Orca Bot Folder", "The folder in the settings holds no bot.json with an agent. Choose one inside ~/.orca/bots.")),
        "answer" if screen["phase"] == "new" => send(ctx, payload, screen).await?,
        _ => {}
    }
    Ok(())
}

/// Asks before the question goes out, and sends it once.
async fn send(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let (bot, question) = (screen["bot"].clone(), text(screen, "question").to_owned());
    let message = format!("Orca starts {} in the folder of this bot.\n\n{}", text(&bot, "agent"), kit::plain(&question, 1000));
    if !kit::confirm(ctx, &format!("Ask {}?", text(&bot, "name")), &message, "Send").await? {
        *screen = json!({"view": "ask", "bot": bot, "values": {"prompt": question}, "no": screen["no"]});
        return Ok(());
    }
    // Knowing the last bot is a convenience; the question goes out without it as well.
    let _ = kit::remember(ctx, LAST, bot["id"].clone()).await;
    let (folder, prompt) = (format!("path:{}", text(&bot, "folder")), format!("--prompt={question}"));
    let sent = call(payload, &["agent", "launch", "--agent", text(&bot, "agent"), "--worktree", &folder, "--surface", "chat", &prompt]).await;
    screen["since"] = json!(kit::now());
    match sent {
        Ok(answer) => {
            let session = text(&answer["outcome"], "sessionId");
            screen["session"] = json!(session);
            // Without a session the bot runs in a terminal, where there is nothing to read.
            screen["phase"] = json!(if session.is_empty() { "terminal" } else { "waiting" });
        }
        Err(Problem { late: true, .. }) => screen["phase"] = json!("unsure"),
        Err(problem) => {
            screen["phase"] = json!("unsent");
            screen["trouble"] = json!(problem.fault.told());
        }
    }
    Ok(())
}

/// Looks for the answer. True when the view changes.
pub async fn tick(payload: &Value, screen: &mut Value) -> bool {
    if screen["phase"] != "waiting" {
        return false;
    }
    let before = (screen["phase"].clone(), screen["trouble"].clone());
    match talk::read(payload, text(screen, "session")).await {
        Ok(talk) => look(screen, &talk, kit::now()),
        Err(problem) => {
            let failures = screen["failures"].as_u64().unwrap_or(0) + 1;
            screen["failures"] = json!(failures);
            if failures >= FAILURES {
                screen["phase"] = json!("unread");
                screen["trouble"] = json!(problem.fault.told());
            }
        }
    }
    before != (screen["phase"].clone(), screen["trouble"].clone())
}

/// What a look at the conversation means for the screen.
fn look(screen: &mut Value, talk: &Value, now: i64) {
    screen["failures"] = json!(0);
    let trouble = talk::error(talk);
    screen["trouble"] = json!(trouble);
    let late = now - screen["since"].as_i64().unwrap_or(0) >= PATIENCE;
    match talk::reply(talk).filter(|_| trouble.is_none()) {
        Some(reply) if talk["state"] == "done" => {
            screen["reply"] = json!(reply);
            screen["phase"] = json!("answered");
        }
        // A turn that is over without an answer will not get one by waiting.
        _ if talk["state"] == "done" => screen["phase"] = json!("ended"),
        _ if late => screen["phase"] = json!("late"),
        _ => {}
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let bot = &screen["bot"];
    let name = text(bot, "name");
    match text(screen, "view") {
        "bots" => list(screen, view),
        "ask" => {
            let hint = format!("Message {name}…");
            let field = kit::field("TextArea", "prompt", "Prompt", screen, json!(""), json!({"placeholder": hint}));
            Page::new(name, kit::form(vec![field], vec![view.submit("Send", "send", Value::Null)]))
        }
        _ => answer(screen, view),
    }
}

fn list(screen: &Value, view: &mut View) -> Page {
    let question = !text(screen, "question").is_empty();
    let (rows, more) = kit::matching(screen, |row| ["name", "about", "agent"].map(|key| text(row, key)).join(" "));
    let build = |bot: &Value| {
        let paused = bot["paused"] == true;
        let actions = vec![view.action(if question { "Send Question" } else { "Message Bot" }, "pick", bot["id"].clone()), kit::refresh(view)];
        let accessories = vec![tag(if bot["favourite"] == true { "Default" } else { "" }, kit::BLUE), tag(text(bot, "agent"), kit::GRAY), tag(if paused { "Paused" } else { "" }, kit::YELLOW)];
        Row { id: text(bot, "id"), title: text(bot, "name"), subtitle: text(bot, "about"), icon: kit::tinted("●", if paused { kit::GRAY } else { kit::GREEN }), accessories, actions }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [view.action("Open Orca", "app", Value::Null), kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Bots", "No bot matches. New ones are made in Orca.", &ids);
    Page::new("Orca Bots", kit::list(rows, kit::searched(if question { "Which bot do you want to ask?" } else { "Search bots" }, screen, more)))
}

fn answer(screen: &Value, view: &mut View) -> Page {
    let (name, trouble, phase) = (text(&screen["bot"], "name"), text(screen, "trouble"), text(screen, "phase"));
    let shown = tezbar_port_kit::ui::escape_markdown(name);
    let error = format!("**Error**\n\n{}", quote(trouble));
    let body = match phase {
        "answered" => super::spoken(text(screen, "reply")),
        "ended" if trouble.is_empty() => format!("*{shown} did not answer. Its chats in Orca show what happened.*"),
        "terminal" => format!("*The question was sent. {shown} runs in a terminal, so its answer appears in Orca.*"),
        "late" => format!("*{shown} is still working. The answer will be in its chats in Orca.*"),
        "unsure" => format!("*Orca did not confirm the question in time. It may have been sent all the same: look at the chats of {shown} in Orca before you ask again.*"),
        "waiting" if trouble.is_empty() => format!("*{shown} is thinking…*"),
        _ => error,
    };
    let mut actions = vec![view.action("Open Orca", "app", Value::Null)];
    if phase == "answered" {
        actions.push(kit::copy(view, "Copy Reply", text(screen, "reply"), "Reply copied"));
        actions.push(view.action("Paste Reply", "paste", text(screen, "reply")));
    }
    match phase {
        "unsent" => actions.push(view.action("Send Again", "resend", Value::Null)),
        "unread" | "late" => actions.push(view.action("Look Again", "reread", Value::Null)),
        _ => {}
    }
    actions.push(view.action(&format!("New Question for {}", line(name)), "push", json!({"view": "ask", "bot": screen["bot"]})));
    kit::key(view, "n");
    if !text(screen, "session").is_empty() {
        actions.push(kit::copy(view, "Copy Session ID", text(screen, "session"), "Session ID copied"));
        kit::shortcut(view, &["cmd", "shift"], "c");
    }
    let mut root = kit::detail(&format!("{}\n\n{body}", quote(text(screen, "question"))), &[], actions);
    root["props"]["isLoading"] = json!(phase == "waiting");
    Page::new(name, root)
}

pub fn act(verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "pick" => {
            let bot = array(&screen["rows"]).iter().find(|bot| bot["id"] == *data).ok_or_else(Fault::unknown)?;
            if bot["paused"] == true {
                return Err(Fault::titled("Bot Is Paused", "Resume it in Orca, then ask it."));
            }
            if text(bot, "folder").is_empty() {
                return Err(Fault::titled("Bot Folder Not Found", "The bot.json of this bot is not in ~/.orca/bots."));
            }
            if text(bot, "agent").is_empty() {
                return Err(Fault::titled("Bot Has No Agent", "Choose an agent for this bot in Orca."));
            }
            let question = text(screen, "question");
            Ok(After::Push(if question.is_empty() { json!({"view": "ask", "bot": bot}) } else { json!({"view": "answer", "bot": bot, "question": question, "phase": "new"}) }))
        }
        "send" => {
            kit::typed(screen, payload, &[]);
            let question = entry(payload, "prompt");
            if question.is_empty() {
                kit::check(screen, vec![("prompt".into(), "Enter a question for this bot".into())])?;
            }
            Ok(After::Push(json!({"view": "answer", "bot": screen["bot"], "question": question, "phase": "new"})))
        }
        "resend" if screen["phase"] == "unsent" => {
            screen["phase"] = json!("new");
            screen["trouble"] = Value::Null;
            Ok(After::Reload)
        }
        "reread" if !text(screen, "session").is_empty() => {
            for (key, value) in [("phase", json!("waiting")), ("since", json!(kit::now())), ("failures", json!(0)), ("trouble", Value::Null)] {
                screen[key] = value;
            }
            Ok(After::Redraw)
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bots_are_sorted_by_use() {
        let answer = json!({"bots": [
            {"id": "a", "name": "Анна", "agent": "claude", "paused": true}, {"id": "b", "name": "beta"}, {"id": "c"}, {"id": "d", "name": "Alpha"}, {"name": "no id"}, 5,
        ]});
        let folders = HashMap::from([("a".to_owned(), "/srv/a".to_owned())]);
        let bots = bots(&answer, &folders, "c", "b");
        assert_eq!(bots.iter().map(|bot| text(bot, "name")).collect::<Vec<_>>(), ["c", "beta", "Alpha", "Анна"]);
        assert_eq!((&bots[3]["folder"], &bots[0]["folder"]), (&json!("/srv/a"), &Value::Null));
    }

    #[test]
    fn a_folder_is_a_bot_only_with_its_file() {
        let folder = tempfile::tempdir().unwrap();
        assert!(described(folder.path()).is_none());
        for bad in ["", "[]", "{\"id\": 5}"] {
            std::fs::write(folder.path().join("bot.json"), bad).unwrap();
            assert!(described(folder.path()).is_none(), "{bad}");
        }
        std::fs::write(folder.path().join("bot.json"), r#"{"id": "b", "agent": "claude"}"#).unwrap();
        let bot = described(folder.path()).unwrap();
        assert_eq!((text(&bot, "name"), text(&bot, "agent")), ("b", "claude"));
        let payload = json!({"preferences": {"defaultBot": format!("{}/", folder.path().display())}});
        assert_eq!(text(&favourite(&payload).unwrap(), "id"), "b");
        assert!(favourite(&json!({})).is_none());
    }

    #[test]
    fn an_answer_ends_the_wait() {
        let after = |state: &str, entries: Value, now: i64| {
            let mut screen = json!({"phase": "waiting", "since": 0});
            look(&mut screen, &json!({"state": state, "entries": entries}), now);
            text(&screen, "phase").to_owned()
        };
        let answered = json!([["user", "?"], ["assistant", "!"]]);
        assert_eq!(after("done", answered.clone(), 1), "answered");
        assert_eq!(after("working", answered.clone(), 1), "waiting");
        assert_eq!(after("", answered.clone(), 1), "waiting");
        assert_eq!(after("", answered, PATIENCE), "late");
        assert_eq!(after("done", json!([["user", "?"]]), 1), "ended");
        assert_eq!(after("done", json!([["user", "?"], ["assistant", "!"], ["error", "x"]]), 1), "ended");
    }
}
