//! Fillerama: filler sentences and headlines from TV and film quotes, loaded from the Fillerama API.
use crate::shared::{self, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

/// The service answers over plain HTTP only. The request carries nothing but the show.
const API: &str = "http://api.chrisvalleskey.com/fillerama/get.php";
const MOST: usize = 30;

const SHOWS: [(&str, &str); 8] = [
    ("futurama", "Futurama"),
    ("simpsons", "The Simpsons"),
    ("holygrail", "Monty Python and the Holy Grail"),
    ("arresteddevelopment", "Arrested Development"),
    ("dexter", "Dexter"),
    ("doctorwho", "Doctor Who"),
    ("starwars", "Star Wars"),
    ("loremipsum", "Lorem Ipsum"),
];

fn form(state: &mut Value, headline: bool) -> Value {
    let mut view = View::default();
    let actions = [view.submit("Generate and Paste", "make", "paste"), view.submit("Generate and Copy", "make", "copy")];
    let options = SHOWS
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    let mut fields = vec![ui::node("Form.Dropdown", json!({"id": "show", "title": "Show", "defaultValue": SHOWS[0].0}), options)];
    if !headline {
        let props = json!({"id": "count", "title": "Sentences", "placeholder": format!("1 to {MOST}"), "defaultValue": "5"});
        fields.push(ui::node("Form.TextField", props, vec![]));
    }
    let title = if headline { "Generate Filler Headline" } else { "Generate Filler Text" };
    view.finish(state, title, ui::node("Form", json!({"actionIds": actions}), fields))
}

/// Replaces the character references that occur in the quotes.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = rest.find(';').filter(|end| *end <= 10).map(|end| &rest[1..end]);
        let decoded = name.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "hellip" => Some('…'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            _ => name.strip_prefix('#').and_then(|number| number.parse().ok()).and_then(char::from_u32),
        });
        let used = match (decoded, name) {
            (Some(c), Some(name)) => {
                out.push(c);
                name.len() + 2
            }
            _ => {
                out.push('&');
                1
            }
        };
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
}

fn lines(answer: &Value, headline: bool) -> Result<Vec<String>, String> {
    let (list, field) = if headline { ("headers", "header") } else { ("db", "quote") };
    let list = answer[list].as_array().ok_or("The quote service answered in an unknown form")?;
    let lines: Vec<String> = list
        .iter()
        .map(|entry| ui::clean_line(&unescape(ui::text(entry, field)), 2000))
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err("The quote service has nothing for this show".into());
    }
    Ok(lines)
}

/// Different lines in random order; fewer than asked for when there are not enough.
fn pick(mut lines: Vec<String>, count: usize) -> Result<String, String> {
    let count = count.min(lines.len());
    for place in 0..count {
        let other = shared::below((lines.len() - place) as u128)? as usize;
        lines.swap(place, place + other);
    }
    lines.truncate(count);
    Ok(lines.join(" "))
}

fn wanted(values: &Value) -> Result<usize, String> {
    let count = ui::text(values, "count").trim().parse().ok().filter(|n| (1..=MOST).contains(n));
    count.ok_or_else(|| format!("Enter a whole number of sentences from 1 to {MOST}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let headline = command == "generate-headline";
    match op {
        RUN => Ok(form(state, headline)),
        ACT => {
            let Some((_, target)) = ui::route(state, payload) else {
                return Ok(form(state, headline));
            };
            let values = &payload["formValues"];
            let count = if headline { 1 } else { wanted(values)? };
            let show = SHOWS.iter().find(|(id, _)| *id == values["show"]).ok_or("Choose a show")?.0;
            let url = format!("{API}?count=ALL&format=json&show={show}");
            let answer = web::Request::get(url).allow_http().json().await?;
            let text = pick(lines(&answer, headline)?, count)?;
            if target == "copy" {
                return ui::copy_text(ctx, &text, "Copied to the clipboard").await;
            }
            shared::paste(ctx, &text).await?;
            Ok(ui::hud("Pasted"))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_references_become_text() {
        assert_eq!(unescape("Tom &amp; J&hellip; &#039;a&#039; &mdash; b & c; &unknown; &"), "Tom & J… 'a' — b & c; &unknown; &");
        assert_eq!(unescape("&#99999999; ж&ж;"), "&#99999999; ж&ж;");
    }

    #[test]
    fn picked_lines_are_different() {
        let all: Vec<String> = (0..10).map(|n| format!("s{n}.")).collect();
        let text = pick(all.clone(), 6).unwrap();
        let mut words: Vec<_> = text.split(' ').collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), 6);
        assert_eq!(pick(all, 30).unwrap().split(' ').count(), 10);
    }

    #[test]
    fn a_changed_answer_is_an_error() {
        for bad in [json!([]), json!({"db": {}}), json!({"db": []}), json!({"db": [{"quote": " "}, {}]})] {
            assert!(lines(&bad, false).is_err(), "{bad}");
        }
        assert_eq!(lines(&json!({"headers": [{"header": " A\nb "}]}), true).unwrap(), ["A b"]);
    }

    #[test]
    fn the_number_of_sentences_is_limited() {
        for bad in ["", "0", "31", "2.5", "пять"] {
            assert!(wanted(&json!({"count": bad})).is_err(), "{bad}");
        }
        assert_eq!(wanted(&json!({"count": " 30 "})), Ok(30));
    }
}
