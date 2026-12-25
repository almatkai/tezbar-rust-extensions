//! Filler text from hipsum.co, copied or pasted without opening a window.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// How many the user wants: the argument, else the preference, else three.
fn wanted(payload: &Value, argument: &str, preference: &str) -> u8 {
    [&payload["argumentValues"][argument], &payload["preferences"][preference]]
        .iter()
        .find_map(|value| value.as_str()?.trim().parse::<u8>().ok().filter(|n| (1..=99).contains(n)))
        .unwrap_or(3)
}

fn address(kind: &str, unit: &str, number: u8, lorem: bool) -> String {
    let kind = if kind == "hipster-latin" { kind } else { "hipster-centric" };
    format!("https://hipsum.co/api/?type={kind}&{unit}={number}&start-with-lorem={}", u8::from(lorem))
}

/// The paragraphs or sentences of an answer, one per line.
fn lines(answer: &Value) -> Result<String, Fault> {
    let lines: Vec<String> = kit::array(answer).iter().filter_map(Value::as_str).map(|line| ui::clean_line(line, 100_000)).filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return Err(Fault::titled("No Text", "Hipster Ipsum sent no text. Try again later."));
    }
    Ok(lines.join("\n"))
}

async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    // The window would take the text otherwise.
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (argument, unit, name) = match command {
        "paragraphs" => ("numberOfParagraphs", "paras", "paragraph"),
        "sentences" => ("numberOfSentences", "sentences", "sentence"),
        _ => return Err("Unknown command".into()),
    };
    let preferences = &payload["preferences"];
    let number = wanted(payload, argument, unit);
    let url = address(text(preferences, "type"), unit, number, preferences["startWithLorem"] == true);
    let reply = kit::read(|| web::Request::get(&url).header("Accept", "application/json").limit(1024 * 1024)).await?;
    let filler = lines(&kit::judge(&reply, "Hipster Ipsum")?)?;
    let what = kit::count(number.into(), name);
    let said = match text(preferences, "action") {
        "paste" => {
            paste(ctx, &filler).await?;
            format!("Pasted {what}")
        }
        "pasteAndCopy" => {
            // Pasting may use the clipboard itself, so the copy comes last.
            paste(ctx, &filler).await?;
            ui::copy_text(ctx, &filler, "").await?;
            format!("Pasted and copied {what}")
        }
        _ => {
            ui::copy_text(ctx, &filler, "").await?;
            format!("Copied {what} to the clipboard")
        }
    };
    Ok(sdk::no_view(&said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_argument_wins_over_the_preference() {
        let payload = |argument: Value, preference: Value| json!({"argumentValues": {"n": argument}, "preferences": {"p": preference}});
        assert_eq!(wanted(&payload(json!("5"), json!("2")), "n", "p"), 5);
        assert_eq!(wanted(&payload(json!(""), json!("2")), "n", "p"), 2);
        assert_eq!(wanted(&payload(json!("0"), json!("много")), "n", "p"), 3);
        assert_eq!(wanted(&json!(null), "n", "p"), 3);
        assert_eq!(address("hipster-latin", "paras", 2, true), "https://hipsum.co/api/?type=hipster-latin&paras=2&start-with-lorem=1");
        assert!(address("a&b=1", "sentences", 1, false).ends_with("type=hipster-centric&sentences=1&start-with-lorem=0"));
    }

    #[test]
    fn only_text_is_taken_from_an_answer() {
        assert_eq!(lines(&json!(["Один  раз\u{7}", 3, " ", "two 🎵"])).unwrap(), "Один раз\ntwo 🎵");
        for bad in [json!([]), json!(null), json!({"a": "b"}), json!([" "])] {
            assert!(lines(&bad).is_err());
        }
    }
}
