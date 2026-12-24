//! Pronounce the Word: IPA, recordings and meanings of English words from the Free Dictionary API.
use crate::shared::{self, array, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};
use url::Url;

const STORE: &str = "pronounce";
const REMEMBERED: usize = 30;
const AUDIO_LIMIT: usize = 4 * 1024 * 1024;

/// The accent that a file name such as "hello-uk.mp3" ends with.
fn accent(audio: &str) -> &'static str {
    let name = audio.rsplit('/').next().unwrap_or_default().trim_end_matches(".mp3").to_lowercase();
    match name.rsplit('-').next().unwrap_or_default() {
        "us" => "American",
        "uk" => "British",
        "au" => "Australian",
        "ca" => "Canadian",
        "ie" => "Irish",
        "nz" => "New Zealand",
        "in" => "Indian",
        _ => "",
    }
}

/// The page number in the address of a recording on Wikimedia Commons.
fn commons_page(source: &str) -> Option<u64> {
    let url = Url::parse(source).ok()?;
    if url.host_str() != Some("commons.wikimedia.org") {
        return None;
    }
    url.query_pairs().find(|(key, _)| key == "curid")?.1.parse().ok()
}

fn words(value: &Value) -> Vec<String> {
    let clean = list(value).iter().filter_map(Value::as_str).map(|word| ui::clean_line(word, 200));
    clean.filter(|word| !word.is_empty()).take(12).collect()
}

/// The parts of the service's answer that are shown, without what is empty or repeated.
fn read_entry(reply: &Value) -> Option<Value> {
    let entries = list(reply);
    let word = ui::clean_line(ui::text(entries.first()?, "word"), 200);
    let (mut sounds, mut meanings) = (vec![], vec![]);
    for entry in entries.iter().take(10) {
        for sound in list(&entry["phonetics"]).iter().take(20) {
            let audio = ui::text(sound, "audio");
            let found = json!({
                "ipa": ui::clean_line(ui::text(sound, "text"), 200),
                "accent": accent(audio),
                "audio": audio,
                "page": commons_page(ui::text(sound, "sourceUrl")),
            });
            let empty = found["ipa"] == "" && audio.is_empty();
            if !empty && !sounds.contains(&found) {
                sounds.push(found);
            }
        }
        for meaning in list(&entry["meanings"]).iter().take(20) {
            let definitions = list(&meaning["definitions"]).iter().take(8).map(|item| {
                json!({
                    "text": ui::clean_line(ui::text(item, "definition"), 2000),
                    "example": ui::clean_line(ui::text(item, "example"), 2000),
                })
            });
            meanings.push(json!({
                "kind": ui::clean_line(ui::text(meaning, "partOfSpeech"), 100),
                "definitions": definitions.filter(|item| item["text"] != "").collect::<Vec<_>>(),
                "synonyms": words(&meaning["synonyms"]),
                "antonyms": words(&meaning["antonyms"]),
            }));
        }
    }
    (!word.is_empty()).then(|| json!({"word": word, "sounds": sounds, "meanings": meanings}))
}

fn entry_markdown(entry: &Value) -> String {
    let escape = ui::escape_markdown;
    let mut out = format!("# {}\n", escape(ui::text(entry, "word")));
    let mut seen = vec![];
    for sound in list(&entry["sounds"]) {
        let (ipa, accent) = (ui::text(sound, "ipa"), ui::text(sound, "accent"));
        if ipa.is_empty() || seen.contains(&(ipa, accent)) {
            continue;
        }
        seen.push((ipa, accent));
        let accent = if accent.is_empty() { String::new() } else { format!(" ({accent})") };
        out.push_str(&format!("\n**{}**{accent}\n", escape(ipa)));
    }
    for meaning in list(&entry["meanings"]) {
        out.push_str(&format!("\n## {}\n", escape(ui::text(meaning, "kind"))));
        for (index, item) in list(&meaning["definitions"]).iter().enumerate() {
            out.push_str(&format!("\n{}. {}\n", index + 1, escape(ui::text(item, "text"))));
            if item["example"] != "" {
                out.push_str(&format!("\n   *{}*\n", escape(ui::text(item, "example"))));
            }
        }
        for (key, title) in [("synonyms", "Similar"), ("antonyms", "Opposite")] {
            let words: Vec<_> = list(&meaning[key]).iter().filter_map(Value::as_str).map(escape).collect();
            if !words.is_empty() {
                out.push_str(&format!("\n**{title}:** {}\n", words.join(", ")));
            }
        }
    }
    out
}

fn entry_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let entry = state["entry"].clone();
    let mut actions = vec![];
    for (index, sound) in list(&entry["sounds"]).iter().enumerate() {
        if sound["audio"] == "" {
            continue;
        }
        let title = match (ui::text(sound, "accent"), ui::text(sound, "ipa")) {
            ("", "") => format!("Play Recording {}", index + 1),
            ("", ipa) => format!("Play {ipa}"),
            (accent, _) => format!("Play {accent}"),
        };
        let play = view.action(&title, "play", index);
        if actions.len() < 9 {
            shared::shortcut(&mut view, &play, false, &(actions.len() + 1).to_string());
        }
        actions.push(play);
    }
    let silent = actions.is_empty();
    if let Some(sound) = list(&entry["sounds"]).iter().find(|sound| sound["ipa"] != "") {
        actions.push(view.action("Copy Pronunciation", "copy", ui::text(sound, "ipa")));
    }
    actions.push(view.action("Look Up Another Word", "back", Value::Null));
    let mut markdown = entry_markdown(&entry);
    if silent {
        markdown.push_str("\n---\n\nThere is no recording of this word.\n");
    }
    let mut root = shared::detail(&ui::bounded(&markdown, 200_000), &actions);
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    shared::finish(view, state, "Pronounce", root)
}

fn list_view(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let mut sections = vec![];
    if !query.is_empty() {
        let look_up = view.action("Look Up", "look-up", query.as_str());
        let row = ui::list_item("query", &query, "Look up this word", None, vec![look_up]);
        sections.push(ui::section("Search", vec![row]));
    }
    let suggestions = list(&state["suggestions"]).iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
    let missing = ui::text(state, "missing").to_owned();
    if !missing.is_empty() {
        let rows = suggestions.iter().enumerate().map(|(index, word)| {
            let look_up = view.action("Look Up", "look-up", word.as_str());
            ui::list_item(&format!("suggestion-{index}"), word, "", None, vec![look_up])
        });
        let rows: Vec<_> = rows.collect();
        let title = if rows.is_empty() { format!("\"{missing}\" was not found") } else { format!("\"{missing}\" was not found. Did you mean") };
        let rows = if rows.is_empty() { vec![ui::list_item("missing", "No similar words", "Check the spelling", None, vec![])] } else { rows };
        // The answer to the last search goes first.
        sections.insert(0, ui::section(&title, rows));
    }
    let history = list(&data["history"]).iter().filter_map(Value::as_str).filter(|word| shared::contains(word, &query));
    let rows = history.enumerate().map(|(index, word)| {
        let actions = vec![view.action("Look Up", "look-up", word), view.action("Remove from History", "forget", word)];
        shared::shortcut(&mut view, &actions[1], false, "d");
        ui::list_item(&format!("history-{index}"), word, "", None, actions)
    });
    let rows: Vec<_> = rows.collect();
    if !rows.is_empty() {
        sections.push(ui::section("Recent", rows));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "Type an English word", "Press Enter to see how it is pronounced.", &[]));
    }
    shared::finish(view, state, "Pronounce", shared::search_list(&query, "Type an English word", sections))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if state["entry"].is_object() {
        return Ok(entry_view(state));
    }
    Ok(list_view(&sdk::read_store(ctx, STORE).await?, state))
}

async fn suggest(word: &str) -> Vec<String> {
    let url = format!("https://api.datamuse.com/sug?s={}&max=5", sdk::encode_component(word));
    // Suggestions are an extra. Without them the word is still reported as missing.
    let reply = web::Request::get(url).json().await.unwrap_or_default();
    list(&reply).iter().map(|item| ui::clean_line(ui::text(item, "word"), 200)).filter(|word| !word.is_empty()).take(5).collect()
}

async fn look_up(ctx: &ExtensionContext, state: &mut Value, word: &str) -> CoreResult {
    let word = ui::clean_line(word, 200);
    if word.is_empty() || matches!(word.as_str(), "." | "..") {
        return Err("Enter a word first".into());
    }
    let url = format!("https://api.dictionaryapi.dev/api/v2/entries/en/{}", sdk::encode_component(&word));
    let reply = web::Request::get(url).send().await?;
    if reply.status == 404 {
        state["suggestions"] = json!(suggest(&word).await);
        state["missing"] = json!(word);
        return show(ctx, state).await;
    }
    let entry = read_entry(&reply.success()?.json()?).ok_or("The dictionary sent an answer that was not understood")?;
    let name = ui::text(&entry, "word").to_owned();
    shared::change(ctx, STORE, move |data| {
        let history = array(data, "history");
        history.retain(|old| old.as_str().is_some_and(|old| old.to_lowercase() != name.to_lowercase()));
        history.insert(0, json!(name));
        history.truncate(REMEMBERED);
        Ok(())
    })
    .await?;
    state["entry"] = entry;
    state["missing"] = Value::Null;
    show(ctx, state).await
}

fn is_mp3(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || (bytes.first() == Some(&0xFF) && bytes.get(1).is_some_and(|b| b & 0xE0 == 0xE0))
}

/// The MP3 version of a recording on Wikimedia Commons.
fn commons_mp3(reply: &Value) -> Option<String> {
    let derivatives = &reply["query"]["pages"][0]["videoinfo"][0]["derivatives"];
    let mp3 = list(derivatives).iter().find(|file| ui::text(file, "type").starts_with("audio/mpeg"))?;
    let url = Url::parse(ui::text(mp3, "src")).ok()?;
    (url.scheme() == "https" && url.host_str() == Some("upload.wikimedia.org")).then(|| url.into())
}

async fn fetch_mp3(url: String) -> Result<Vec<u8>, String> {
    let reply = web::Request::get(url).limit(AUDIO_LIMIT).timeout(20).send().await?.success()?;
    if is_mp3(&reply.body) { Ok(reply.body) } else { Err("The recording is not an MP3 file".into()) }
}

/// The dictionary's own files are often missing. Most recordings come from Wikimedia Commons,
/// so that is asked first.
async fn recording(sound: &Value) -> Result<Vec<u8>, String> {
    let mut failure = None;
    if let Some(page) = sound["page"].as_u64() {
        let url = format!(
            "https://commons.wikimedia.org/w/api.php?action=query&format=json&formatversion=2&pageids={page}&prop=videoinfo&viprop=derivatives"
        );
        let found = match web::Request::get(url).json().await {
            Ok(reply) => commons_mp3(&reply).ok_or_else(|| "The recording was not found".to_owned()),
            Err(error) => Err(error),
        };
        match found {
            Ok(url) => match fetch_mp3(url).await {
                Ok(bytes) => return Ok(bytes),
                Err(error) => failure = Some(error),
            },
            Err(error) => failure = Some(error),
        }
    }
    let audio = ui::text(sound, "audio");
    let audio = if audio.starts_with("//") { format!("https:{audio}") } else { audio.to_owned() };
    let own = Url::parse(&audio).ok().filter(|url| url.scheme() == "https" && url.host_str() == Some("api.dictionaryapi.dev"));
    match own {
        Some(url) => fetch_mp3(url.into()).await.map_err(|error| failure.unwrap_or(error)),
        None => Err(failure.unwrap_or_else(|| "This recording cannot be played".into())),
    }
}

async fn play(ctx: &ExtensionContext, sound: &Value) -> CoreResult {
    if !ctx.supports("audio.local.v1") {
        return Err("Update Tezbar to play recordings".into());
    }
    let bytes = recording(sound).await?;
    let folder = ctx.paths.temp_dir.clone();
    let file = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let mut file = tempfile::Builder::new().prefix("pronounce-").suffix(".mp3").tempfile_in(folder)?;
        file.write_all(&bytes)?;
        file.flush()?;
        Ok::<_, std::io::Error>(file.into_temp_path())
    });
    let file = file.await.ok().and_then(Result::ok).ok_or("The recording could not be saved")?;
    ctx.play_audio(file.to_str().ok_or("The recording could not be saved")?).await?;
    Ok(sdk::unchanged())
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN | SEARCH => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            state["missing"] = Value::Null;
            state["entry"] = Value::Null;
            show(ctx, state).await
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "look-up" => return look_up(ctx, state, &text).await,
                "play" => return play(ctx, &state["entry"]["sounds"][data.as_u64().unwrap_or(0) as usize]).await,
                "copy" => return ui::copy_text(ctx, &text, "Pronunciation copied").await,
                "back" => state["entry"] = Value::Null,
                "forget" => {
                    let question = format!("Remove \"{text}\" from the history?");
                    if !shared::confirm(ctx, &question, "You can look the word up again at any time.", "Remove").await? {
                        return Ok(sdk::unchanged());
                    }
                    shared::change(ctx, STORE, move |stored| {
                        array(stored, "history").retain(|word| *word != data);
                        Ok(())
                    })
                    .await?;
                }
                _ => {}
            }
            show(ctx, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_come_from_file_names() {
        let at = |name: &str| accent(&format!("https://api.dictionaryapi.dev/media/pronunciations/en/{name}"));
        assert_eq!(["hello-uk.mp3", "hello-US.mp3", "well-known-au.mp3", "hello.mp3", ""].map(at), ["British", "American", "Australian", "", ""]);
    }

    #[test]
    fn only_commons_pages_are_used() {
        assert_eq!(commons_page("https://commons.wikimedia.org/w/index.php?curid=75797336"), Some(75_797_336));
        for bad in ["https://evil.example/w/index.php?curid=1", "https://commons.wikimedia.org/w/index.php?curid=x", ""] {
            assert_eq!(commons_page(bad), None, "{bad}");
        }
        let reply = |src: &str| json!({"query": {"pages": [{"videoinfo": [{"derivatives": [{"type": "audio/ogg", "src": "x"}, {"type": "audio/mpeg", "src": src}]}]}]}});
        assert!(commons_mp3(&reply("https://upload.wikimedia.org/a.mp3")).is_some());
        assert!(commons_mp3(&reply("https://evil.example/a.mp3")).is_none());
        assert!(commons_mp3(&json!({})).is_none());
    }

    #[test]
    fn answers_become_an_entry() {
        let sound = json!({"text": "/a/", "audio": ""});
        let reply = json!([
            {"word": "naïve", "phonetics": [sound, sound, {"audio": ""}], "meanings": [
                {"partOfSpeech": "adjective", "definitions": [{"definition": "a [b](c)"}, {"definition": ""}], "synonyms": ["green", ""]}]},
        ]);
        let entry = read_entry(&reply).unwrap();
        assert_eq!((list(&entry["sounds"]).len(), list(&entry["meanings"][0]["definitions"]).len()), (1, 1));
        let markdown = entry_markdown(&entry);
        assert!(markdown.contains("**Similar:** green") && !markdown.contains("[b](c)"), "{markdown}");
        for bad in [json!([]), json!({}), json!([{"word": ""}])] {
            assert!(read_entry(&bad).is_none());
        }
    }

    #[test]
    fn mp3_files_are_recognized() {
        assert!(is_mp3(b"ID3\x04") && is_mp3(&[0xFF, 0xFB]));
        assert!(!is_mp3(b"") && !is_mp3(b"<html>") && !is_mp3(&[0xFF]));
    }
}
