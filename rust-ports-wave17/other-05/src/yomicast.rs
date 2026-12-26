//! Yomicast: a Japanese-English dictionary that works without a network.
//!
//! The words are JMdict by the Electronic Dictionary Research and Development Group, CC BY-SA 4.0,
//! in the JSON edition of the project jmdict-simplified. The package does not contain them: they
//! are downloaded when the user asks for it and kept in the data folder.
mod dictionary;
mod kana;

use crate::kit::{self, After, App, Fault, Row, View};
use dictionary::{Dictionary, Entry};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LATEST: &str = "https://api.github.com/repos/scriptin/jmdict-simplified/releases/latest";
const PROJECT: &str = "https://github.com/scriptin/jmdict-simplified";
const JMDICT: &str = "https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project";
const LICENCE: &str = "https://creativecommons.org/licenses/by-sa/4.0/";
const CREDIT: &str = "Words: JMdict by the EDRDG, CC BY-SA 4.0";
/// The archive has 15 MB today.
const MAX_ARCHIVE: usize = 80 * 1024 * 1024;

/// An update that is running, or how the last one ended.
#[derive(Clone, Default)]
struct Work {
    text: String,
    problem: String,
    stop: Arc<AtomicBool>,
}

static WORK: Mutex<Option<Work>> = Mutex::new(None);

fn working() -> Option<Work> {
    kit::lock(&WORK).clone().filter(|work| !work.text.is_empty())
}

fn tell(text: String) {
    if let Some(work) = kit::lock(&WORK).as_mut() {
        work.text = text;
    }
}

/// Ends the update when it is dropped, also when that happens because the window closed.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
        tell(String::new());
    }
}

impl Running {
    fn start() -> Result<Self, Fault> {
        let mut work = kit::lock(&WORK);
        if work.as_ref().is_some_and(|work| !work.text.is_empty()) {
            return Err(Fault::titled("Already Updating", "The dictionary is being updated at the moment."));
        }
        let stop = Arc::new(AtomicBool::new(false));
        *work = Some(Work { text: "Looking for the latest dictionary".into(), problem: String::new(), stop: stop.clone() });
        Ok(Self(stop))
    }
}

fn file(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("jmdict.db")
}

/// The archive with English words and examples in a release: its address and its size.
fn asset(release: &Value) -> Option<(String, u64)> {
    let wanted = |name: &str| name.starts_with("jmdict-examples-eng-") && name.ends_with(".json.zip");
    let asset = kit::array(&release["assets"]).iter().find(|asset| wanted(kit::text(asset, "name")))?;
    let url = web::safe_link(kit::text(asset, "browser_download_url")).filter(|url| url.starts_with("https://github.com/"))?;
    Some((url, asset["size"].as_u64().unwrap_or(0)))
}

/// Downloads the latest dictionary and puts it in the place of the old one.
async fn update(ctx: &ExtensionContext, running: Running) -> Result<String, Fault> {
    let reply = web::Request::get(LATEST).header("Accept", "application/vnd.github+json").send().await?;
    if reply.status == 403 || reply.status == 429 {
        return Err(Fault::titled("Too Many Requests", "GitHub limits how often it can be asked from one network. Try again in an hour."));
    }
    let release = kit::judge(&reply, "GitHub")?;
    let (url, size) = asset(&release).ok_or_else(|| Fault::titled("No Dictionary Found", "The latest release of jmdict-simplified has no English dictionary. Try again later."))?;
    let (tag, path) = (kit::show(&release["tag_name"]), file(ctx));
    let old = path.clone();
    let installed = kit::blocking(move || Ok(Dictionary::open(&old).map(|old| old.about("release")).unwrap_or_default())).await?;
    if !tag.is_empty() && installed == tag {
        return Ok("The dictionary is already up to date".into());
    }
    tell(format!("Downloading {} MB from GitHub", size.div_ceil(1024 * 1024)));
    let reply = web::Request::get(url).follow().limit(MAX_ARCHIVE).timeout(270).send().await?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "GitHub"));
    }
    tell("Indexing the words".into());
    let stop = running.0.clone();
    let go_on = move |count: u64| {
        tell(format!("Indexing the words: {count} done"));
        !stop.load(Ordering::SeqCst)
    };
    let count = kit::blocking(move || dictionary::build(reply.body, &tag, &path, &go_on)).await?;
    Ok(format!("Dictionary updated: {count} entries"))
}

/// Updates beside an open window, which draws how far it is.
fn start(ctx: &ExtensionContext) -> Result<(), Fault> {
    let running = Running::start()?;
    let (background, stop) = (ctx.clone(), running.0.clone());
    ctx.spawn(async move {
        let mut job = Box::pin(update(&background, running));
        let result = loop {
            tokio::select! {
                result = &mut job => break result,
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    let _ = background.invalidate();
                    if stop.load(Ordering::SeqCst) {
                        break Err(Fault::from("The update was cancelled"));
                    }
                }
            }
        };
        drop(job);
        if let Some(work) = kit::lock(&WORK).as_mut() {
            work.text = String::new();
            work.problem = result.err().map(|fault| fault.message).unwrap_or_default();
        }
        let _ = background.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = background.invalidate();
    })?;
    Ok(())
}

/// An entry as a page. `tags` explains the short names of the kinds of word.
fn page(entry: &Entry, tags: &Value) -> String {
    let title = entry.kanji.as_deref().unwrap_or(&entry.kana);
    let clean = |text: &str| ui::escape_markdown(&ui::clean_line(text, 2000));
    let mut out = format!("## {}\n\n", clean(title));
    if entry.kanji.is_some() {
        out += &format!("{}\n\n", clean(&entry.kana));
    }
    let mut number = 0;
    for sense in entry.senses.iter().take(60) {
        let kind = |kind: &String| if kind == "n" { "Noun".to_owned() } else { tags[kind].as_str().unwrap_or(kind).to_owned() };
        let kinds = sense.kinds.iter().map(kind).collect::<Vec<_>>().join(", ");
        out += &format!("##### {}\n\n", clean(&kinds));
        for word in &sense.words {
            number += 1;
            out += &format!("{number}. {}\n", clean(word));
        }
        if let Some((japanese, english)) = &sense.example {
            out += &format!("\n> {}\n>\n> {}\n", clean(japanese), clean(english));
        }
        out.push('\n');
    }
    format!("{out}---\n\n{}", ui::escape_markdown(CREDIT))
}

struct Yomicast;

impl App for Yomicast {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"kind": "words", "search": "remote", "query": ui::clean_line(kit::text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "about" {
            return Ok(());
        }
        let (work, path, query) = (working(), file(ctx), kit::text(screen, "query").trim().to_owned());
        let was_working = screen["work"].is_string();
        screen["work"] = json!(work.as_ref().map(|work| &work.text));
        screen["problem"] = json!(kit::lock(&WORK).as_ref().map(|work| work.problem.clone()).unwrap_or_default());
        screen["ready"] = json!(path.is_file());
        if path.is_file() && (work.is_none() || !was_working) {
            let found = kit::blocking(move || {
                let dictionary = Dictionary::open(&path)?;
                let tags: Value = serde_json::from_str(&dictionary.about("tags")).unwrap_or_default();
                let found = if query.is_empty() { vec![] } else { dictionary.search(&query)? };
                let row = |(id, entry): &(i64, Entry)| {
                    let definition = entry.senses.first().and_then(|sense| sense.words.first());
                    json!({"id": id.to_string(), "kanji": entry.kanji, "kana": entry.kana, "definition": definition, "page": page(entry, &tags)})
                };
                Ok((found.iter().map(row).collect::<Vec<_>>(), dictionary.about("date")))
            });
            match found.await {
                Ok((rows, date)) => (screen["rows"], screen["date"]) = (json!(rows), json!(date)),
                // Without this the way to a new dictionary would be gone.
                Err(fault) => (screen["ready"], screen["problem"]) = (json!(false), json!(fault.message)),
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Translate Japanese".to_owned();
        if screen["kind"] == "about" {
            let text = format!(
                "# About the Dictionary\n\nThe words and their translations come from **JMdict**, the property of the Electronic Dictionary Research and Development Group, used in conformance with the Group's licence. The example sentences come from the Tanaka Corpus and Tatoeba.\n\nThey are distributed under the Creative Commons licence Attribution-ShareAlike 4.0. This extension uses the JSON edition of the project *jmdict-simplified*; it changed the arrangement of the data, not the words.\n\nDictionary of {}",
                ui::escape_markdown(kit::text(screen, "date"))
            );
            let actions = vec![kit::open(view, "Open JMdict", JMDICT), kit::open(view, "Open jmdict-simplified", PROJECT), kit::open(view, "Open License", LICENCE)];
            return ("About the Dictionary".into(), kit::detail(&text, vec![], actions));
        }
        let props = kit::props(screen, "Search Yomicast...", false);
        if let Some(text) = screen["work"].as_str() {
            let cancel = view.action("Cancel Update", "cancel", Value::Null);
            return (title, kit::list(vec![kit::nothing("Updating the Dictionary", text, &[cancel])], props));
        }
        let update = view.action("Update Dictionary", "update", Value::Null);
        let problem = kit::text(screen, "problem");
        if screen["ready"] != true {
            let message = if problem.is_empty() { "Press Return to download it once: about 15 MB. After that it works without a network." } else { problem };
            return (title, kit::list(vec![kit::nothing("Dictionary Not Set Up", message, &[update])], props));
        }
        let about = view.action("About the Dictionary", "push", json!({"kind": "about", "date": screen["date"]}));
        let open = screen["detail"] == true;
        let mut rows = vec![];
        for row in kit::array(&screen["rows"]) {
            let (kanji, reading) = (kit::text(row, "kanji"), kit::text(row, "kana"));
            let (name, subtitle) = if kanji.is_empty() { (reading, "") } else { (kanji, if open { "" } else { reading }) };
            let actions = vec![view.action("Toggle Detail", "toggle", Value::Null), kit::copy(view, "Copy Word", name, "Copied the word"), about.clone(), update.clone()];
            let mut item = Row { id: kit::text(row, "id"), title: name, subtitle, icon: Value::Null, extras: vec![kit::text(row, "definition").into()], actions }.build();
            if open {
                kit::aside(&mut item, kit::text(row, "page"), vec![]);
            }
            rows.push(item);
        }
        if rows.is_empty() {
            let (headline, message) = match (kit::text(screen, "query").trim().is_empty(), problem) {
                (_, problem) if !problem.is_empty() => ("The Update Failed".to_owned(), problem.to_owned()),
                (true, _) => ("Search in Japanese or English".to_owned(), format!("Kanji, kana, Latin letters such as \"sake\", or English words. Dictionary of {}. {CREDIT}", kit::text(screen, "date"))),
                _ => ("No Word Found".to_owned(), "Try the beginning of the word, or its English meaning.".to_owned()),
            };
            return (title, kit::list(vec![kit::nothing(&headline, &message, &[update, about])], props));
        }
        (title, kit::list(rows, if open { kit::with_panel(props) } else { props }))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "toggle" => screen["detail"] = json!(screen["detail"] != true),
            "update" => {
                start(ctx)?;
                return Ok(After::Reload);
            }
            "cancel" => {
                if let Some(work) = working() {
                    work.stop.store(true, Ordering::SeqCst);
                }
                screen["work"] = json!("Cancelling");
            }
            _ => {}
        }
        Ok(After::Redraw)
    }

    /// While the dictionary is updated, and once more when that is over.
    fn due(&self, screen: &Value) -> bool {
        screen["work"].is_string() || working().is_some()
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "update-dictionary" {
        return kit::serve(&Yomicast, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let running = Running::start().map_err(|fault| fault.message)?;
    update(ctx, running).await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dictionary::Sense;

    #[test]
    fn the_right_archive_is_chosen() {
        let named = |name: &str, url: &str| json!({"name": name, "browser_download_url": url, "size": 5});
        let good = "https://github.com/scriptin/jmdict-simplified/releases/download/a/b.json.zip";
        let release = json!({"assets": [named("jmdict-eng-3.json.zip", good), named("jmdict-examples-eng-3.json.tgz", good), named("jmdict-examples-eng-3.json.zip", good)]});
        assert_eq!(asset(&release), Some((good.into(), 5)));
        assert_eq!(asset(&json!({"assets": [named("jmdict-examples-eng-3.json.zip", "https://evil.example/a")]})), None);
        assert_eq!(asset(&Value::Null), None);
    }

    #[test]
    fn pages_explain_the_kinds_of_word() {
        let sense = |kind: &str, words: &[&str], example| Sense { kinds: vec![kind.into()], words: words.iter().map(|word| (*word).into()).collect(), example };
        let entry = Entry { kanji: Some("酒".into()), kana: "さけ".into(), senses: vec![sense("n", &["alcohol", "sake"], Some(("酒だ".into(), "It is <sake>".into()))), sense("v1", &["to [drink]"], None)] };
        let page = page(&entry, &json!({"v1": "Ichidan verb", "n": "noun (common)"}));
        assert!(page.starts_with("## 酒\n\nさけ\n\n##### Noun\n\n1. alcohol\n2. sake\n\n> 酒だ\n>\n> It is \\<sake\\>\n"), "{page}");
        assert!(page.contains("##### Ichidan verb\n\n3. to \\[drink\\]\n") && page.contains("EDRDG"));
    }
}
