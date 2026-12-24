//! Chapters and verses of the Bhagavad Gita with their Sanskrit text. Verses are shown and copied
//! exactly as the chosen service sends them, with chapter, verse and translator.
use crate::shared::{self, common, failure, list, with_icon, with_panel, ACT, RUN};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

const VEDIC: &str = "https://vedicscriptures.github.io/bhagavad-gita";
const RAPID_HOST: &str = "bhagavad-gita3.p.rapidapi.com";
const SITE: &str = "https://vedicscriptures.github.io/";
/// Verses asked for at the same time.
const BATCH: usize = 8;
/// The longest chapter has 78 verses.
const MOST_VERSES: u64 = 100;
const SCRIPTURES: [&str; 4] = ["Bible", "Quran", "Torah", "Dhammapada"];
const NOTE: &str = "Written by Tezbar AI. It can be wrong, also about quotes and their sources: check them in the scripture itself.";

struct Source<'a> {
    vedic: bool,
    key: &'a str,
}

impl<'a> Source<'a> {
    fn new(preferences: &'a Value) -> Self {
        Self { vedic: preferences["apiSource"] != "gita", key: ui::text(preferences, "apiKey").trim() }
    }

    fn store(&self, part: &str) -> String {
        format!("{}-{part}", if self.vedic { "vedic" } else { "rapid" })
    }

    async fn rapid(&self, path: &str) -> Result<Value, String> {
        let request = web::Request::get(format!("https://{RAPID_HOST}/v2/chapters/{path}"))
            .header("X-RapidAPI-Key", self.key)
            .header("X-RapidAPI-Host", RAPID_HOST)
            .timeout(20);
        request.json().await
    }

    /// The 18 chapters: number, name, meaning of the name, verse count.
    async fn chapters(&self, ctx: &ExtensionContext, force: bool) -> Result<Vec<Value>, String> {
        let store = self.store("chapters");
        let saved = sdk::read_store(ctx, &store).await.unwrap_or_default();
        if !force && !list(&saved["chapters"]).is_empty() {
            return Ok(list(&saved["chapters"]).to_vec());
        }
        let answer = match self.vedic {
            true => web::Request::get(format!("{VEDIC}/")).timeout(20).json().await?,
            false => self.rapid("?limit=18").await?,
        };
        let chapters: Vec<Value> = list(&answer).iter().filter_map(|row| self.chapter(row)).collect();
        if chapters.is_empty() {
            return Err("The service sent no chapters. Try again later.".into());
        }
        let copy = chapters.clone();
        let _ = sdk::update_store(ctx, &store, move |saved| {
            *saved = json!({"chapters": copy});
            Ok(())
        })
        .await;
        Ok(chapters)
    }

    fn chapter(&self, row: &Value) -> Option<Value> {
        let number = row["chapter_number"].as_u64().filter(|n| (1..=18).contains(n))?;
        let verses = row["verses_count"].as_u64().filter(|n| (1..=MOST_VERSES).contains(n))?;
        let (name, meaning) = match self.vedic {
            true => (ui::text(row, "name"), ui::text(row, "translation")),
            false => (ui::text(row, "name_meaning"), ui::text(row, "name")),
        };
        let search = [ui::text(&row["meaning"], "en"), ui::text(&row["meaning"], "hi"), ui::text(row, "transliteration")];
        Some(json!({
            "number": number,
            "verses": verses,
            "name": ui::clean_line(name, 300),
            "meaning": ui::clean_line(meaning, 300),
            "search": search.map(|s| ui::clean_line(s, 300)),
        }))
    }

    /// Every verse of a chapter. What arrived before a failure is kept, so a retry goes on from there.
    async fn verses(&self, ctx: &ExtensionContext, chapter: u64, count: u64) -> Result<Vec<Value>, String> {
        let store = self.store(&format!("chapter-{chapter}"));
        let saved = sdk::read_store(ctx, &store).await.unwrap_or_default();
        let mut verses = saved.as_object().cloned().unwrap_or_default();
        let wanted: Vec<u64> = (1..=count).filter(|n| !verses.contains_key(&n.to_string())).collect();
        let mut problem = None;
        if self.vedic {
            for batch in wanted.chunks(BATCH) {
                let mut calls = JoinSet::new();
                for number in batch.iter().copied() {
                    calls.spawn(async move { (number, vedic_verse(chapter, number).await) });
                }
                while let Some(done) = calls.join_next().await {
                    match done.map_err(|_| "Loading stopped unexpectedly")? {
                        (number, Ok(verse)) => _ = verses.insert(number.to_string(), verse),
                        (_, Err(reason)) => problem = Some(reason),
                    }
                }
                if problem.is_some() {
                    break;
                }
            }
        } else if !wanted.is_empty() {
            let answer = self.rapid(&format!("{chapter}/verses/")).await?;
            verses.extend(list(&answer).iter().filter_map(|row| rapid_verse(chapter, row)));
        }
        let in_order = ordered(&verses, count);
        if !wanted.is_empty() && !verses.is_empty() {
            let _ = sdk::update_store(ctx, &store, move |saved| {
                *saved = Value::Object(verses);
                Ok(())
            })
            .await;
        }
        match problem {
            Some(reason) => Err(reason),
            None if in_order.is_empty() => Err("The service sent no verses. Try again later.".into()),
            None => Ok(in_order),
        }
    }
}

fn ordered(verses: &Map<String, Value>, count: u64) -> Vec<Value> {
    (1..=count).filter_map(|n| verses.get(&n.to_string()).cloned()).collect()
}

async fn vedic_verse(chapter: u64, number: u64) -> Result<Value, String> {
    let row = web::Request::get(format!("{VEDIC}/{chapter}/{number}/")).timeout(20).json().await?;
    if row["chapter"] != chapter || row["verse"] != number || ui::text(&row, "slok").trim().is_empty() {
        return Err(format!("The service has no text for verse {chapter}:{number}"));
    }
    // Translators in the order of preference; the first who translated this verse.
    let sources = [("siva", "et"), ("tej", "ht"), ("adi", "et"), ("gambir", "et")];
    let found = sources.iter().find(|(who, field)| !ui::text(&row[*who], field).trim().is_empty());
    let (translation, author) = found.map_or(("", ""), |(who, field)| (ui::text(&row[*who], field), ui::text(&row[*who], "author")));
    Ok(json!({"verse": number, "sanskrit": ui::text(&row, "slok").trim(), "translation": translation.trim(), "by": author}))
}

fn rapid_verse(chapter: u64, row: &Value) -> Option<(String, Value)> {
    let number = row["verse_number"].as_u64().filter(|n| (1..=MOST_VERSES).contains(n))?;
    if row["chapter_number"].as_u64().is_some_and(|n| n != chapter) {
        return None;
    }
    let first = &row["translations"][0];
    let verse = json!({
        "verse": number,
        "sanskrit": ui::text(row, "text").trim(),
        "translation": ui::text(first, "description").trim(),
        "by": ui::text(first, "author_name"),
    });
    Some((number.to_string(), verse))
}

fn color(preferences: &Value) -> &'static str {
    match ui::text(preferences, "colorScheme") {
        "blue" => "#3B82F6",
        "green" => "green",
        "purple" => "#8B5CF6",
        "red" => "red",
        _ => "orange",
    }
}

fn language(preferences: &Value) -> &str {
    Some(ui::text(preferences, "translationLanguage")).filter(|l| !l.is_empty()).unwrap_or("English")
}

/// Shows several lines of a verse as one quote, each on its own line.
fn quote(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.map(|l| format!("> **{}**", ui::escape_markdown(l))).collect::<Vec<_>>().join("  \n")
}

fn verse_markdown(chapter: u64, verse: &Value, sanskrit: bool) -> String {
    let mut out = format!("## Chapter {chapter}, Verse {}\n\n", verse["verse"]);
    if sanskrit {
        out.push_str(&format!("### Sanskrit\n\n{}\n\n", quote(ui::text(verse, "sanskrit"))));
    }
    let translation = match ui::text(verse, "translation") {
        "" => "The service has no translation of this verse.".to_owned(),
        text => ui::escape_markdown(text).replace('\n', "\n\n"),
    };
    out.push_str(&format!("### Translation\n\n{translation}"));
    let by = ui::text(verse, "by");
    if !by.is_empty() {
        out.push_str(&format!("\n\n*{}*", ui::escape_markdown(by)));
    }
    out
}

/// Translations start with their number, "2.47 Thy right …"; the row already says it.
fn without_number(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').trim_start()
}

fn question(title: String, prompt: String) -> Value {
    json!({"title": title, "prompt": prompt, "note": NOTE})
}

fn verse_row(view: &mut ui::View, chapter: u64, verse: &Value, preferences: &Value, shared_ids: &[String]) -> Value {
    let (sanskrit, translation) = (ui::text(verse, "sanskrit"), ui::text(verse, "translation"));
    let place = format!("Bhagavad Gita {chapter}:{}", verse["verse"]);
    let show_sanskrit = preferences["showSanskrit"] != false;
    let language = language(preferences);
    let mut ids = vec![];
    if !translation.is_empty() {
        ids.push(view.action("Copy Translation", "copy", format!("{translation} - {place}")));
    }
    if show_sanskrit {
        ids.push(view.action("Copy Sanskrit", "copy", format!("{sanskrit}\n- {place}")));
    }
    let verse_text = format!("{place}. Sanskrit: \"{sanskrit}\". Translation: \"{translation}\".");
    ids.push(view.action(
        &format!("Explain in {language}"),
        "ask",
        question(
            format!("{place}: explanation"),
            format!("Explain the philosophy of this verse and how it can be applied today. {verse_text} Answer in {language}."),
        ),
    ));
    ids.push(view.action(
        &format!("Translate to {language}"),
        "ask",
        question(
            format!("{place}: translation"),
            format!("Translate this Sanskrit verse into {language}, then say in two sentences in {language} what it means. {place}: \"{sanskrit}\""),
        ),
    ));
    for scripture in SCRIPTURES {
        let prompt = format!(
            "Name the one passage of the {scripture} that is closest in theme to this verse. {verse_text} Quote it, cite \
             its exact place, say why it compares and how sure you are. If you are not certain of the wording or the \
             place, say so plainly; never invent a citation. Answer in {language}, in markdown.",
        );
        let title = format!("{place} and the {scripture}");
        ids.push(view.action(&format!("Comparable Quote in the {scripture}"), "ask", question(title, prompt)));
    }
    ids.extend(shared_ids.iter().cloned());
    let title = format!("Verse {} - {}", verse["verse"], ui::clean_line(without_number(translation), 300));
    let mut row = ui::list_item(&format!("v{}", verse["verse"]), &title, "", None, ids);
    row["props"]["keywords"] = json!([ui::clean_line(translation, 2000), ui::clean_line(sanskrit, 2000)]);
    let row = with_icon(row, json!({"source": "Text", "tintColor": color(preferences)}));
    with_panel(row, &verse_markdown(chapter, verse, show_sanskrit), &[])
}

async fn show_verses(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> Value {
    let (chapter, count) = (state["chapter"].as_u64().unwrap_or(1), state["count"].as_u64().unwrap_or(1));
    let title = format!("Chapter {chapter}");
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let rows = match Source::new(preferences).verses(ctx, chapter, count).await {
        Ok(verses) => {
            let settings = [view.action("Open Settings", "settings", Value::Null)];
            verses.iter().map(|verse| verse_row(&mut view, chapter, verse, preferences, &settings)).collect()
        }
        Err(reason) => vec![failure(&mut view, "The verses could not be loaded", &reason, SITE, false)],
    };
    let mut root = shared::local_list(&format!("Search verses in chapter {chapter}"), rows);
    root["props"]["isShowingDetail"] = json!(root["children"][0]["type"] == "List.Item");
    root["props"]["backActionId"] = json!(back);
    view.finish(state, &title, root)
}

async fn show_chapters(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, force: bool) -> Value {
    let source = Source::new(preferences);
    let mut view = ui::View::default();
    let rows = if !source.vedic && source.key.is_empty() {
        let reason = "Add your RapidAPI key in the settings, or choose Vedic Scriptures as the source. That one needs no key.";
        vec![failure(&mut view, "RapidAPI needs a key", reason, "", true)]
    } else {
        match source.chapters(ctx, force).await {
            Err(reason) => vec![failure(&mut view, "The chapters could not be loaded", &reason, SITE, !source.vedic)],
            Ok(chapters) => {
                let language = language(preferences);
                let others = [
                    view.action("Refresh", "refresh", Value::Null),
                    view.action("Open Settings", "settings", Value::Null),
                ];
                let mut row = |chapter: &Value| {
                    let number = &chapter["number"];
                    let prompt = format!("Summarize the main themes and lessons of chapter {number} of the Bhagavad Gita. Answer in {language}.");
                    let mut ids = vec![
                        view.action("View Verses", "verses", json!([number, chapter["verses"]])),
                        view.action(&format!("Summarize in {language}"), "ask", question(format!("Chapter {number}: summary"), prompt)),
                    ];
                    ids.extend(others.iter().cloned());
                    let title = format!("Chapter {number}: {}", ui::text(chapter, "name"));
                    let mut row = ui::list_item(
                        &format!("c{number}"),
                        &title,
                        ui::text(chapter, "meaning"),
                        Some(&format!("{} verses", chapter["verses"])),
                        ids,
                    );
                    row["props"]["keywords"] = chapter["search"].clone();
                    with_icon(row, json!({"source": "Book", "tintColor": color(preferences)}))
                };
                chapters.iter().map(&mut row).collect()
            }
        }
    };
    view.finish(state, "Bhagavad Gita", shared::local_list("Search chapters", rows))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    if op == RUN {
        *state = json!({});
    } else if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "verses" => {
                    state["chapter"] = data[0].clone();
                    state["count"] = data[1].clone();
                }
                "ask" => state["screen"] = data,
                "back" if state["screen"].is_object() => state["screen"] = Value::Null,
                "back" => state["chapter"] = Value::Null,
                "refresh" => force = true,
                _ => {}
            }
        }
    }
    Ok(if state["screen"].is_object() {
        shared::show_answer(ctx, state, force).await
    } else if state["chapter"].is_u64() {
        show_verses(ctx, &payload["preferences"], state).await
    } else {
        show_chapters(ctx, &payload["preferences"], state, force).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verses_are_shown_with_their_place_and_translator() {
        let verse = json!({"verse": 47, "sanskrit": "अ |\n\nआ ||2-47||", "translation": "2.47 Text (a) *b*", "by": "Someone"});
        let text = verse_markdown(2, &verse, true);
        assert!(text.starts_with("## Chapter 2, Verse 47\n\n### Sanskrit\n\n> **अ \\|**  \n> **आ \\|\\|2\\-47\\|\\|**"), "{text}");
        assert!(text.ends_with("2\\.47 Text \\(a\\) \\*b\\*\n\n*Someone*"), "{text}");
        assert!(!verse_markdown(2, &verse, false).contains("Sanskrit"));
        assert!(verse_markdown(2, &json!({"verse": 1}), false).contains("no translation"));
        assert_eq!(without_number("2.47 Thy right"), "Thy right");
    }

    #[test]
    fn rows_of_the_services_are_checked() {
        let vedic = Source { vedic: true, key: "" };
        let good = json!({"chapter_number": 2, "verses_count": 72, "name": "सांख्ययोग", "translation": "Sankhya Yoga", "meaning": {"en": "m"}});
        let chapter = vedic.chapter(&good).unwrap();
        assert_eq!((ui::text(&chapter, "name"), ui::text(&chapter, "meaning")), ("सांख्ययोग", "Sankhya Yoga"));
        for bad in [json!({}), json!({"chapter_number": 19, "verses_count": 1}), json!({"chapter_number": 1, "verses_count": 5000}), json!("x")] {
            assert!(vedic.chapter(&bad).is_none());
        }
        let verse = json!({"chapter_number": 2, "verse_number": 3, "text": " s ", "translations": [{"description": "t\n", "author_name": "A"}]});
        let expected = json!({"verse": 3, "sanskrit": "s", "translation": "t", "by": "A"});
        assert_eq!(rapid_verse(2, &verse), Some(("3".into(), expected)));
        assert_eq!(rapid_verse(1, &verse), None);
    }
}