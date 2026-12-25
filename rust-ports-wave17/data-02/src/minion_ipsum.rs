//! Paragraphs of cheerful nonsense for the clipboard.
use crate::kit::text;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SENTENCES: usize = 5;
const WORDS: usize = 6;
const MOST: usize = 200;

/// Own nonsense in the same spirit; the list of the original is not copied.
const SOUNDS: [&str; 30] = [
    "bababa", "banoona", "bibbo", "boppa", "bwaaah", "dooka", "eeeep", "fuffa", "gloop", "hihihi", "jaja buu", "kabloo", "lalaloo", "mamaya", "meeka",
    "nananoo", "oooka", "pappoy", "pikka po", "plippa", "ratata", "singa songa", "tikki", "tooba", "uh-oh", "vavoo", "weeeh", "yaya", "yumma yum", "zoopa",
];

/// The original reads a leading number and ignores what follows it.
fn count(given: &str) -> Result<usize, String> {
    let given = given.trim();
    if given.is_empty() {
        return Ok(1);
    }
    let digits: String = given.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<usize>() {
        Ok(number @ 1..=MOST) => Ok(number),
        _ => Err(format!("Enter a number of paragraphs from 1 to {MOST}")),
    }
}

/// `pick` gives a number below its argument.
fn paragraph(pick: &mut impl FnMut(usize) -> usize) -> String {
    let sentence = |_| {
        let words: Vec<&str> = (0..WORDS).map(|_| SOUNDS[pick(SOUNDS.len()) % SOUNDS.len()]).collect();
        let line = words.join(" ");
        let mut chars = line.chars();
        chars.next().map(|c| format!("{}{}.", c.to_uppercase(), chars.as_str())).unwrap_or_default()
    };
    (0..SENTENCES).map(sentence).collect::<Vec<_>>().join(" ")
}

fn generate(paragraphs: usize) -> Result<String, String> {
    let mut random = vec![0u8; paragraphs * SENTENCES * WORDS * 2];
    getrandom::fill(&mut random).map_err(|_| "The system gave no random numbers")?;
    let mut pairs = random.as_chunks::<2>().0.iter().map(|pair| usize::from(u16::from_le_bytes(*pair)));
    let mut pick = |below: usize| pairs.next().unwrap_or(0) % below;
    Ok((0..paragraphs).map(|_| paragraph(&mut pick)).collect::<Vec<_>>().join("\n\n"))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let paragraphs = count(text(&payload["argumentValues"], "numberOfParagraphs"))?;
    ui::checked(sdk::copy(ctx, &generate(paragraphs)?).await?, "Tezbar could not write to the clipboard")?;
    // The text is ready to paste, so the window goes away. That it stays is no failure.
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
    Ok(sdk::no_view("Copied to clipboard! 📋"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_is_bounded() {
        assert_eq!((count(""), count(" 3 "), count("12abc"), count("200")), (Ok(1), Ok(3), Ok(12), Ok(200)));
        for bad in ["0", "201", "-1", "три", "😀", "99999999999999999999999999"] {
            assert!(count(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_has_the_asked_shape() {
        let text = generate(3).unwrap();
        let paragraphs: Vec<&str> = text.split("\n\n").collect();
        assert_eq!(paragraphs.len(), 3);
        for paragraph in paragraphs {
            assert_eq!(paragraph.matches('.').count(), SENTENCES);
            assert!(paragraph.split(". ").all(|sentence| sentence.starts_with(char::is_uppercase)));
        }
        assert_ne!(generate(2).unwrap(), generate(2).unwrap());
    }
}
