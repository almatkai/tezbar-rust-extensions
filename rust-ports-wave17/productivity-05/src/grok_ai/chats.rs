//! What is kept of questions and answers: the open conversation in memory, and the history, saved
//! answers and saved conversations in files.
use crate::kit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub const HISTORY: &str = "history";
pub const SAVED: &str = "saved";
pub const CHATS: &str = "conversations";
const LIST: &str = "items";
const MOST_ROWS: usize = 1000;
const MOST_TURNS: usize = 200;
const MOST_BYTES: usize = 3_000_000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub created: i64,
}

/// A conversation, with its oldest turn first.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub id: String,
    /// The id of the user's model.
    pub model: String,
    pub turns: Vec<Turn>,
    pub updated: i64,
    /// It is among the saved ones, so that new answers are saved with it.
    #[serde(skip)]
    pub kept: bool,
}

impl Chat {
    /// Adds a turn. One that was stopped while it was being saved comes a second time.
    pub fn put(&mut self, turn: Turn) {
        self.turns.retain(|old| old.id != turn.id);
        self.turns.push(turn);
        let extra = self.turns.len().saturating_sub(MOST_TURNS);
        self.turns.drain(..extra);
        self.updated = kit::now();
    }

    pub fn title(&self) -> &str {
        self.turns.first().map_or("", |turn| &turn.question)
    }
}

// ---- The open conversation ----

pub fn session(payload: &Value) -> String {
    ui::text(payload, "sessionId").to_owned()
}

/// Reads or changes the open conversation of a session.
pub fn with<T>(session: &str, change: impl FnOnce(&mut Chat) -> T) -> T {
    static OPEN: OnceLock<Mutex<HashMap<String, Chat>>> = OnceLock::new();
    let mut open = OPEN.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = change(open.entry(session.to_owned()).or_default());
    open.retain(|_, chat| !(chat.id.is_empty() && chat.model.is_empty()));
    result
}

// ---- Files ----

/// Puts a row in front of a list and drops what is too old.
fn put(rows: &mut Vec<Value>, row: Value) {
    rows.retain(|old| old["id"] != row["id"]);
    rows.insert(0, row);
    let mut bytes = 0;
    let fits = |row: &Value| {
        bytes += row.to_string().len();
        bytes <= MOST_BYTES
    };
    // The new row always stays.
    let kept = rows.iter().map(fits).take_while(|fits| *fits).count().clamp(1, MOST_ROWS);
    rows.truncate(kept);
}

pub async fn read<T: serde::de::DeserializeOwned>(ctx: &ExtensionContext, store: &str) -> Result<Vec<T>, String> {
    let rows = kit::read_list(ctx, store, LIST).await.map_err(|_| "What was saved could not be read")?;
    Ok(rows.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect())
}

pub async fn add(ctx: &ExtensionContext, store: &str, row: Value) -> Result<(), String> {
    kit::change_list(ctx, store, LIST, move |rows| put(rows, row)).await
}

/// Removes one row, or all of them without an id.
pub async fn remove(ctx: &ExtensionContext, store: &str, id: Option<String>) -> Result<(), String> {
    kit::change_list(ctx, store, LIST, move |rows| rows.retain(|row| id.as_ref().is_some_and(|id| row["id"] != id.as_str()))).await
}

/// Keeps a finished turn: in the files as the settings want it, then in the open conversation.
pub async fn finish(ctx: &ExtensionContext, session: &str, chat: &str, turn: Turn, history: bool, auto: bool) -> Result<(), String> {
    let mut saved = if history { add(ctx, HISTORY, json!(turn)).await } else { Ok(()) };
    let mut open = with(session, |open| open.clone());
    if open.id != chat {
        return saved;
    }
    open.kept |= auto;
    open.put(turn);
    if open.kept {
        saved = saved.and(add(ctx, CHATS, json!(open)).await);
    }
    with(session, |now| {
        if now.id == chat {
            // The model may have been changed meanwhile.
            open.model.clone_from(&now.model);
            *now = open;
        }
    });
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: usize, size: usize) -> Turn {
        Turn { id: id.to_string(), question: "Вопрос".into(), answer: "я".repeat(size), created: 1 }
    }

    #[test]
    fn lists_are_bounded() {
        let mut rows = vec![json!("damaged")];
        for id in 0..MOST_ROWS + 5 {
            put(&mut rows, json!(turn(id, 1)));
        }
        assert_eq!((rows.len(), &rows[0]["id"]), (MOST_ROWS, &json!("1004")));
        put(&mut rows, json!(turn(700, 2)));
        assert_eq!((rows.len(), &rows[0]["id"], &rows[1]["id"]), (MOST_ROWS, &json!("700"), &json!("1004")));
        put(&mut rows, json!(turn(1, MOST_BYTES)));
        assert_eq!(rows.len(), 1);
        let mut chat = Chat::default();
        for id in 0..MOST_TURNS + 5 {
            chat.put(turn(id, 1));
        }
        chat.put(turn(204, 3));
        assert_eq!((chat.turns.len(), chat.turns[0].id.as_str(), chat.title()), (MOST_TURNS, "5", "Вопрос"));
    }

    #[test]
    fn sessions_have_their_own_conversation() {
        with("a", |chat| chat.id = "1".into());
        with("b", |chat| chat.id = "2".into());
        assert_eq!((with("a", |chat| chat.id.clone()), with("c", |chat| chat.id.clone())), ("1".into(), String::new()));
        with("a", |chat| *chat = Chat::default());
        assert!(with("a", |chat| chat.id.is_empty()));
    }
}
