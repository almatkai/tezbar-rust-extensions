//! What is kept of questions and answers: the open conversation in memory, and the history, saved
//! answers and conversations in files. After the accepted lane `productivity-05`.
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
    /// What the model thought, which it wants back when the conversation goes on.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thoughts: String,
}

/// A conversation, with its oldest turn first.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub id: String,
    /// The id of the user's model.
    pub model: String,
    pub turns: Vec<Turn>,
    pub created: i64,
    pub updated: i64,
    pub pinned: bool,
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

    /// The newest question, as in the original.
    pub fn title(&self) -> &str {
        self.turns.last().map_or("", |turn| &turn.question)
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

/// Puts a row in front of a list and drops what is too old, pinned rows last of all.
fn put(rows: &mut Vec<Value>, row: Value) {
    rows.retain(|old| old["id"] != row["id"]);
    rows.insert(0, row);
    let mut bytes: usize = rows.iter().map(|row| row.to_string().len()).sum();
    // The new row always stays.
    while rows.len() > 1 && (rows.len() > MOST_ROWS || bytes > MOST_BYTES) {
        let oldest = rows.iter().rposition(|row| row["pinned"] != true).filter(|at| *at > 0).unwrap_or(rows.len() - 1);
        bytes -= rows.remove(oldest).to_string().len();
    }
}

pub async fn read<T: serde::de::DeserializeOwned>(ctx: &ExtensionContext, store: &str) -> Result<Vec<T>, String> {
    Ok(kit::read_list(ctx, store).await?.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect())
}

pub async fn add(ctx: &ExtensionContext, store: &str, turn: Turn) -> Result<(), String> {
    let row = json!(Turn { thoughts: String::new(), ..turn });
    kit::change_list(ctx, store, move |rows| {
        put(rows, row);
        Ok(())
    })
    .await
}

/// Removes one row, or all of them without an id.
pub async fn remove(ctx: &ExtensionContext, store: &str, id: Option<String>) -> Result<(), String> {
    kit::change_list(ctx, store, move |rows| {
        rows.retain(|row| id.as_ref().is_some_and(|id| row["id"] != id.as_str()));
        Ok(())
    })
    .await
}

pub async fn pin(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    kit::change_list(ctx, CHATS, move |rows| {
        for row in rows.iter_mut().filter(|row| row["id"] == id.as_str()) {
            let pinned = row["pinned"] == true;
            if let Some(row) = row.as_object_mut() {
                row.insert("pinned".into(), json!(!pinned));
            }
        }
        Ok(())
    })
    .await
}

/// Keeps a finished turn: in the history, in the saved conversation and in the open one. Two
/// windows may go on with the same conversation, so the turn is added to what the file has.
pub async fn finish(ctx: &ExtensionContext, session: &str, chat: Chat, turn: Turn) -> Result<(), String> {
    let noted = add(ctx, HISTORY, turn.clone()).await;
    let (id, own) = (chat.id.clone(), turn.clone());
    let saved = kit::change_list(ctx, CHATS, move |rows| {
        let known = rows.iter().find(|row| row["id"] == chat.id.as_str()).and_then(|row| serde_json::from_value::<Chat>(row.clone()).ok());
        let mut whole = Chat { model: chat.model.clone(), ..known.unwrap_or(chat) };
        whole.put(turn);
        put(rows, json!(whole));
        Ok(whole)
    })
    .await;
    with(session, |now| {
        if now.id == id {
            // The model may have been changed meanwhile.
            match &saved {
                Ok(whole) => *now = Chat { model: now.model.clone(), ..whole.clone() },
                Err(_) => now.put(own),
            }
        }
    });
    saved.map(drop).and(noted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: usize, size: usize) -> Turn {
        Turn { id: id.to_string(), question: format!("Вопрос {id}"), answer: "я".repeat(size), created: 1, ..Turn::default() }
    }

    #[test]
    fn lists_are_bounded_and_keep_what_is_pinned() {
        let mut rows = vec![json!("damaged"), json!({"id": "pin", "pinned": true})];
        for id in 0..MOST_ROWS + 5 {
            put(&mut rows, json!(turn(id, 1)));
        }
        assert_eq!((rows.len(), &rows[0]["id"], &rows[MOST_ROWS - 1]["id"]), (MOST_ROWS, &json!("1004"), &json!("pin")));
        put(&mut rows, json!(turn(700, 2)));
        assert_eq!((rows.len(), &rows[0]["id"], &rows[1]["id"]), (MOST_ROWS, &json!("700"), &json!("1004")));
        put(&mut rows, json!(turn(1, MOST_BYTES)));
        assert_eq!(rows.len(), 1);
        let mut chat = Chat::default();
        for id in 0..MOST_TURNS + 5 {
            chat.put(turn(id, 1));
        }
        chat.put(turn(204, 3));
        assert_eq!((chat.turns.len(), chat.turns[0].id.as_str(), chat.title()), (MOST_TURNS, "5", "Вопрос 204"));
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
