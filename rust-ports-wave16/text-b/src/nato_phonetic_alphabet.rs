//! NATO Phonetic Alphabet: the code words, and any text spelled with them.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LONGEST: usize = 2000;

/// Character, code word and how to say it.
const WORDS: [(char, &str, &str); 36] = [
    ('a', "Alfa", "AL-FAH"),
    ('b', "Bravo", "BRAH-VOH"),
    ('c', "Charlie", "CHAR-LEE"),
    ('d', "Delta", "DELL-TAH"),
    ('e', "Echo", "ECK-OH"),
    ('f', "Foxtrot", "FOKS-TROT"),
    ('g', "Golf", "GOLF"),
    ('h', "Hotel", "HOH-TEL"),
    ('i', "India", "IN-DEE-AH"),
    ('j', "Juliett", "JEW-LEE-ETT"),
    ('k', "Kilo", "KEY-LOH"),
    ('l', "Lima", "LEE-MAH"),
    ('m', "Mike", "MIKE"),
    ('n', "November", "NO-VEM-BER"),
    ('o', "Oscar", "OSS-CAH"),
    ('p', "Papa", "PAH-PAH"),
    ('q', "Quebec", "KEH-BECK"),
    ('r', "Romeo", "ROW-ME-OH"),
    ('s', "Sierra", "SEE-AIR-RAH"),
    ('t', "Tango", "TANG-GO"),
    ('u', "Uniform", "YOU-NEE-FORM"),
    ('v', "Victor", "VIK-TAH"),
    ('w', "Whiskey", "WISS-KEY"),
    ('x', "X-ray", "ECKS-RAY"),
    ('y', "Yankee", "YANG-KEY"),
    ('z', "Zulu", "ZOO-LOO"),
    ('0', "Zero", "ZEE-RO"),
    ('1', "One", "WUN"),
    ('2', "Two", "TOO"),
    ('3', "Three", "TREE"),
    ('4', "Four", "FOW-ER"),
    ('5', "Five", "FIFE"),
    ('6', "Six", "SIX"),
    ('7', "Seven", "SEV-EN"),
    ('8', "Eight", "AIT"),
    ('9', "Nine", "NIN-ER"),
];

/// Each word of the term as code words and as sounds. Other characters stay as they are.
fn spell(term: &str) -> Vec<(String, String)> {
    let one = |word: &str| {
        let known = |c: char| WORDS.iter().find(|(key, ..)| *key == c.to_ascii_lowercase());
        let join = |pick: fn(&(char, &'static str, &'static str)) -> &'static str| {
            let parts: Vec<String> = word.chars().map(|c| known(c).map_or(c.to_string(), |entry| pick(entry).to_owned())).collect();
            parts.join(" ")
        };
        (join(|entry| entry.1), join(|entry| entry.2))
    };
    term.split_whitespace().map(one).collect()
}

fn alphabet(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = WORDS
        .iter()
        .map(|(key, word, sound)| {
            let ids = vec![view.action("Copy Code Word", "copy", *word), view.action("Copy Pronunciation", "copy", *sound)];
            ui::list_item(&key.to_string(), &key.to_uppercase().to_string(), word, Some(sound), ids)
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search letters and code words"}), rows);
    view.finish(state, "Full Alphabet", root)
}

fn spelled(state: &mut Value, term: &str) -> CoreResult {
    if term.trim().is_empty() {
        return Err("Enter text to spell".into());
    }
    let shown = shared::shorten(term.trim(), LONGEST);
    let words = spell(&shown);
    let column = |pick: fn(&(String, String)) -> &String| words.iter().map(|pair| pick(pair).as_str()).collect::<Vec<_>>();
    let (codes, sounds) = (column(|pair| &pair.0), column(|pair| &pair.1));
    let paragraphs = |lines: &[&str]| lines.iter().map(|line| ui::escape_markdown(line)).collect::<Vec<_>>().join("\n\n");
    let mut markdown = format!("## Telephony\n\n{}\n\n## Pronunciation\n\n{}\n", paragraphs(&codes), paragraphs(&sounds));
    if shown.len() < term.trim().len() {
        markdown.push_str("\n---\n\nThe text is long, so only its first 2,000 characters are spelled.\n");
    }
    let mut view = ui::View::default();
    let ids = [
        view.action("Copy Telephony", "copy", codes.join("\n")),
        view.action("Copy Pronunciation", "copy", sounds.join("\n")),
    ];
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    Ok(view.finish(state, &shared::glimpse(term, 60), root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let draw = |state: &mut Value| match command {
        "spell" => spelled(state, ui::text(&payload["argumentValues"], "Term")),
        _ => Ok(alphabet(state)),
    };
    match op {
        shared::RUN => draw(state),
        shared::ACTION => match ui::route(state, payload) {
            Some((_, text)) => {
                let text = text.as_str().unwrap_or_default();
                ui::copy_text(ctx, text, &format!("Copied {}", shared::glimpse(text, 60))).await
            }
            None => draw(state),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_spelled() {
        let spelled = spell(" X3 ой!\n👋 ");
        assert_eq!(spelled[0], ("X-ray Three".into(), "ECKS-RAY TREE".into()));
        assert_eq!(spelled[1].0, "о й !");
        assert_eq!(spelled[2].1, "👋");
        assert_eq!(spelled.len(), 3);
        assert!(spell("  ").is_empty());
    }

    #[test]
    fn every_letter_and_digit_has_a_word() {
        for c in ('a'..='z').chain('0'..='9') {
            let word = spell(&c.to_string()).remove(0).0;
            assert!(c.is_ascii_digit() || word.to_ascii_lowercase().starts_with(c), "{c} {word}");
        }
    }
}
