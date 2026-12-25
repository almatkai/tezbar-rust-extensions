//! Reads a text aloud, piece by piece, while the user goes on working. One reading at a time; a new
//! one ends the one before. The next piece is made while one plays.
//!
//! Tezbar ends an extension shortly after its last screen closes, so a reading holds a lease.
use crate::{
    player::{self, Audio},
    task::Fault,
};
use serde_json::json;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock,
    },
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::{watch, Mutex};

/// Characters in the first piece, which has to be there soon, and in the others.
const FIRST: usize = 200;
const OTHERS: usize = 600;
const KEEP: &str = "speech";
/// The last sound of a piece must not be cut off.
const TAIL: Duration = Duration::from_millis(120);

pub type Making = Pin<Box<dyn Future<Output = Result<Audio, Fault>> + Send>>;
/// Speaks one piece of text.
pub type Maker = Box<dyn Fn(String) -> Making + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Nothing is read, or it is over.
    Silent,
    /// The first piece is being made.
    Preparing,
    /// The text that is heard now, the number of its piece and how many there are.
    Speaking(String, usize, usize),
    Failed(Fault),
}

#[derive(Clone)]
pub struct Status {
    id: u64,
    /// What is read, to tell whether the same command was given twice.
    pub about: String,
    pub phase: Phase,
}

impl Status {
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Preparing | Phase::Speaking(..))
    }
}

static NOW: LazyLock<watch::Sender<Status>> = LazyLock::new(|| watch::channel(Status { id: 0, about: String::new(), phase: Phase::Silent }).0);
/// The context of the whole process. The one of a command ends with its screen.
static ROOT: std::sync::Mutex<Option<ExtensionContext>> = std::sync::Mutex::new(None);
/// Whether the lease is held and a task waits to give it back.
static LEASE: Mutex<bool> = Mutex::const_new(false);

/// Keeps the context while the process runs. `None` ends the reading and lets go of it: as long as
/// there is a copy, the connection to Tezbar stays open and the process cannot end cleanly.
pub fn set_root(ctx: Option<&ExtensionContext>) {
    if ctx.is_none() {
        stop();
    }
    *ROOT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = ctx.cloned();
}

fn root() -> Option<ExtensionContext> {
    ROOT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

pub fn status() -> Status {
    NOW.borrow().clone()
}

/// Tells about every change from now on.
pub fn watch() -> watch::Receiver<Status> {
    NOW.subscribe()
}

/// Ends the reading. False when nothing was read.
pub fn stop() -> bool {
    NOW.send_if_modified(|now| {
        let busy = now.busy();
        if busy {
            now.phase = Phase::Silent;
            player::stop();
        }
        busy
    })
}

/// Ends the reading for a command that does nothing else, and waits until the lease is back: Tezbar
/// may end the extension as soon as the command has answered.
pub async fn end() -> bool {
    let busy = stop();
    for _ in 0..100 {
        if !busy || !*LEASE.lock().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    busy
}

/// Ends the reading only if it was started for `about`.
pub fn stop_about(about: &str) {
    if status().about == about {
        stop();
    }
}

async fn hold(root: &ExtensionContext) -> Result<(), String> {
    let mut held = LEASE.lock().await;
    if *held {
        return Ok(());
    }
    let reply = root.host("host.background.retain", json!({"key": KEEP, "durable": false})).await?;
    if reply["retained"] != true {
        return Err("Tezbar could not keep the speech running in the background".into());
    }
    *held = true;
    let own = root.clone();
    root.spawn(async move {
        let mut now = NOW.subscribe();
        loop {
            let _ = now.wait_for(|now| !now.busy()).await;
            let mut held = LEASE.lock().await;
            // Another reading can have started meanwhile.
            if !status().busy() {
                let _ = own.host("host.background.release", json!({"key": KEEP})).await;
                *held = false;
                return;
            }
        }
    })
}

/// Starts to read. Returns once the first piece is heard, so that the command can still say what
/// went wrong.
pub async fn say(text: &str, about: &str, make: Maker) -> Result<(), Fault> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let root = root().ok_or("The extension is still starting. Try again.")?;
    let pieces = pieces(text);
    if pieces.is_empty() {
        return Err("There are no words to read in this text.".into());
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    player::stop();
    let mut now = NOW.subscribe();
    NOW.send_replace(Status { id, about: about.to_owned(), phase: Phase::Preparing });
    let started = match hold(&root).await {
        Ok(()) => root.spawn(read(root.clone(), id, pieces, make)),
        failed => failed,
    };
    if let Err(reason) = started {
        if status().id == id {
            stop();
        }
        return Err(reason.into());
    }
    let first = now.wait_for(|now| now.id != id || now.phase != Phase::Preparing).await;
    let phase = first.map(|now| if now.id == id { now.phase.clone() } else { Phase::Silent }).unwrap_or(Phase::Silent);
    match phase {
        Phase::Failed(fault) => Err(fault),
        // Also when it was stopped before it began.
        _ => Ok(()),
    }
}

async fn read(root: ExtensionContext, id: u64, pieces: Vec<String>, make: Maker) {
    let mut now = NOW.subscribe();
    let ended = tokio::select! {
        _ = now.wait_for(|now| now.id != id || !now.busy()) => return,
        ended = speak(&root, id, &pieces, make) => ended,
    };
    let mut heard = false;
    let own = NOW.send_if_modified(|now| {
        let own = now.id == id && now.busy();
        if own {
            heard = matches!(now.phase, Phase::Speaking(..));
            now.phase = ended.clone().map_or_else(Phase::Failed, |()| Phase::Silent);
            player::stop();
        }
        own
    });
    // The command that started the reading is long over.
    if let (true, true, Err(fault)) = (own, heard, ended) {
        let message = json!({"id": "speech-failed", "title": "The rest was not read", "body": fault.text});
        let _ = root.host("host.notifications.show", message).await;
    }
}

async fn speak(root: &ExtensionContext, id: u64, pieces: &[String], make: Maker) -> Result<(), Fault> {
    let mut audio = make(pieces[0].clone()).await?;
    for (index, piece) in pieces.iter().enumerate() {
        let (length, folder) = (audio.length(), root.paths.temp_dir.clone());
        let file = tokio::task::spawn_blocking(move || player::prepare(&audio, &folder)).await.map_err(|_| "The speech could not be prepared")??;
        let mut result = Ok(());
        NOW.send_if_modified(|now| {
            // Stopped at this very moment: then nothing may start any more.
            if now.id != id || !now.busy() {
                return false;
            }
            result = player::play(file);
            now.phase = Phase::Speaking(piece.clone(), index, pieces.len());
            true
        });
        result?;
        let next = async {
            match pieces.get(index + 1) {
                Some(next) => Some(make(next.clone()).await),
                None => None,
            }
        };
        match tokio::join!(tokio::time::sleep(length + TAIL), next).1 {
            Some(next) => audio = next?,
            None => break,
        }
    }
    Ok(())
}

/// Splits a text into pieces of whole sentences. Pieces without any word are left out.
fn pieces(text: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    let mut current = String::new();
    for part in sentences(text) {
        let limit = if found.is_empty() { FIRST } else { OTHERS };
        if !current.is_empty() && current.chars().count() + part.chars().count() > limit {
            found.push(std::mem::take(&mut current));
        }
        current.push_str(part);
    }
    found.push(current);
    let clean = found.iter().map(|piece| piece.trim()).filter(|piece| piece.chars().any(char::is_alphanumeric));
    clean.map(str::to_owned).collect()
}

/// Sentences with the space after them. Very long ones are cut, between words if possible.
fn sentences(text: &str) -> Vec<&str> {
    let mut found = vec![];
    // The start, the characters since then, and the place after the last space.
    let (mut start, mut count, mut space) = (0, 0, 0);
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        let after = at + c.len_utf8();
        count += 1;
        let ends = c == '\n' || matches!(c, '。' | '！' | '？') || c.is_whitespace() && matches!(before, '.' | '!' | '?' | '…');
        if c.is_whitespace() {
            space = after;
        }
        let limit = if found.is_empty() { FIRST } else { OTHERS };
        let cut = if ends { after } else if count < limit { 0 } else if space > start { space } else { after };
        if cut > start {
            found.push(&text[start..cut]);
            count = text[cut..after].chars().count();
            start = cut;
        }
        before = c;
    }
    found.push(&text[start..]);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_lost_between_the_pieces() {
        let bare = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let long = format!("{} {}", "слово ".repeat(500), "👋🏽x".repeat(900));
        for text in ["Hi. How are you?\nFine 3.5 times!", "你好。再见！", &long, "no end", "a. b. c. d."] {
            let found = pieces(text);
            assert_eq!(bare(&found.concat()), bare(text));
            assert!(found.iter().all(|piece| piece.chars().count() <= OTHERS && !piece.trim().is_empty()), "{found:?}");
            assert!(found[0].chars().count() <= FIRST);
        }
    }

    #[test]
    fn pieces_end_with_a_sentence() {
        let text = "This sentence is here to be read aloud. ".repeat(40);
        let found = pieces(&text);
        assert_eq!(found.len(), 4);
        assert!(found.iter().all(|piece| piece.ends_with("aloud.")), "{found:?}");
        assert_eq!(sentences("Version 3.5 is out. Try it"), ["Version 3.5 is out. ", "Try it"]);
    }

    #[test]
    fn a_text_without_words_is_not_read() {
        for text in ["", " \n ", "--- !!! …", "👋"] {
            assert!(pieces(text).is_empty(), "{text}");
        }
    }
}
