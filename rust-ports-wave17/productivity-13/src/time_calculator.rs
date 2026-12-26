//! Time Addition Calculator: adds up times such as 8:30, 8.5 or 0830.
//!
//! Every field reports its changes, so the sum is always up to date. What counts as a time follows
//! the original exactly, including how JavaScript reads the beginning of a number.
use crate::kit::{self, Panel, Step, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FIRST_LINES: usize = 10;
const MORE_LINES: usize = 5;
const MOST_LINES: usize = 500;
/// More hours than anyone adds up, and few enough for exact sums.
const MOST_MINUTES: f64 = 6e10;

/// JavaScript's `parseInt(text, 10)`: spaces, a sign, digits; the rest does not matter.
fn leading_integer(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: f64 = digits[..end].parse().ok()?;
    Some(if text.starts_with('-') { -number } else { number })
}

/// JavaScript's `parseFloat(text)`, without "Infinity".
fn leading_decimal(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let start = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let whole = digits(start);
    let (mut end, mut any) = (start + whole, whole > 0);
    if bytes.get(end) == Some(&b'.') {
        let part = digits(end + 1);
        any |= part > 0;
        end += 1 + part;
    }
    if !any {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let power = digits(end + 1 + sign);
        if power > 0 {
            end += 1 + sign + power;
        }
    }
    // Rust reads "5." and ".5" as well.
    text[..end].parse().ok()
}

/// The minutes of an entry, `None` when it is empty, or what is wrong with it.
fn minutes(input: &str) -> Result<Option<u64>, &'static str> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    let total = if input.contains(':') {
        let parts: Vec<&str> = input.split(':').collect();
        let [hours, minutes] = parts[..] else { return Err("Invalid format. Use HH:MM") };
        let (Some(hours), Some(minutes)) = (leading_integer(hours), leading_integer(minutes)) else { return Err("Invalid time values") };
        if hours < 0.0 {
            return Err("Hours cannot be negative");
        }
        if !(0.0..=59.0).contains(&minutes) {
            return Err("Minutes must be between 0-59");
        }
        hours * 60.0 + minutes
    } else {
        let hours = leading_decimal(input).ok_or("Invalid decimal format")?;
        if hours < 0.0 {
            return Err("Time cannot be negative");
        }
        (hours * 60.0).round()
    };
    if total > MOST_MINUTES {
        return Err("This time is too long");
    }
    // Not negative, whole and small, as checked above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(Some(total as u64))
}

/// "0830" becomes "08:30".
fn spelled_out(typed: &str) -> Option<String> {
    (typed.len() == 4 && typed.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{}:{}", &typed[..2], &typed[2..]))
}

fn total(entries: &[Value]) -> u64 {
    entries.iter().filter_map(|entry| minutes(entry.as_str().unwrap_or_default()).ok().flatten()).sum()
}

/// "16:00 (16.000 hours)"
fn shown(total: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let hours = total as f64 / 60.0;
    format!("{}:{:02} ({hours:.3} hours)", total / 60, total % 60)
}

fn fresh() -> Value {
    json!({"n": kit::now(), "entries": vec![""; FIRST_LINES]})
}

fn field_id(screen: &Value, index: usize) -> String {
    format!("entry-{}-{index}", screen["n"])
}

/// What the form sends along is newer than what its fields have reported.
fn take_over(payload: &Value, state: &mut Value) {
    let screen = kit::top(state);
    let mut entries = kit::list(&screen["entries"]).to_vec();
    for (index, entry) in entries.iter_mut().enumerate() {
        if let Some(typed) = payload["formValues"][field_id(&screen, index)].as_str() {
            *entry = json!(ui::bounded(typed, 200));
        }
    }
    kit::change_top(state, &json!({"entries": entries}));
}

fn typed(payload: &Value, state: &mut Value, index: usize) {
    let screen = kit::top(state);
    let mut entries = kit::list(&screen["entries"]).to_vec();
    let last = index + 1 == entries.len();
    let Some(entry) = entries.get_mut(index) else { return };
    let typed = ui::bounded(&kit::chosen(payload).unwrap_or_default(), 200);
    // The app puts the new text into the field only if nothing else was typed meanwhile.
    let replaced = match spelled_out(&typed) {
        Some(time) => {
            *entry = json!(time);
            if last && entries.len() < MOST_LINES {
                entries.push(json!(""));
            }
            json!({"index": index, "base": typed, "id": format!("{}-{index}", kit::now())})
        }
        None => {
            *entry = json!(typed);
            Value::Null
        }
    };
    kit::change_top(state, &json!({"entries": entries, "replaced": replaced}));
}

fn draw(state: &mut Value) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let entries = kit::list(&screen["entries"]);
    let copy = view.act("Copy Total", "copy-total", Value::Null);
    let more = view.act("Add More Lines", "more", Value::Null);
    let clear = view.danger("Clear All", "clear", Value::Null);
    let actions = [view.keyed(copy, &["cmd"], "c"), view.keyed(more, &["cmd"], "n"), view.keyed(clear, &["ctrl", "shift"], "x")];
    let mut fields = vec![
        kit::remark("Total Time", &shown(total(entries))),
        kit::remark("", "Type four digits, for example 0830, and they become 08:30."),
        ui::node("Form.Separator", json!({}), vec![]),
    ];
    for (index, entry) in entries.iter().enumerate() {
        let entry = entry.as_str().unwrap_or_default();
        let mut field = kit::field("TextField", &field_id(&screen, index), &format!("Entry {}", index + 1), entry, "8:30, 8.5 or 0830");
        field["props"]["actionId"] = json!(view.hook("typed", index));
        if let Err(wrong) = minutes(entry) {
            field["props"]["error"] = json!(wrong);
        }
        let replaced = &screen["replaced"];
        if replaced["index"] == index {
            field["props"]["value"] = json!(entry);
            field["props"]["replacementId"] = replaced["id"].clone();
            field["props"]["replacementBase"] = replaced["base"].clone();
        }
        fields.push(field);
    }
    kit::finish(state, view, "Time Calculator", kit::form(&actions, fields))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match kit::step(ctx, op, payload, state, fresh()).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return Ok(draw(state)),
        Step::Verb(verb, data) => (verb, data),
    };
    if verb == "typed" {
        typed(payload, state, data.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX));
        return Ok(draw(state));
    }
    take_over(payload, state);
    match verb.as_str() {
        "copy-total" => {
            let text = format!("Total: {}", shown(total(kit::list(&kit::top(state)["entries"]))));
            ui::copy_text(ctx, &text, &format!("Copied “{text}”")).await
        }
        "more" => {
            let mut entries = kit::list(&kit::top(state)["entries"]).to_vec();
            if entries.len() + MORE_LINES > MOST_LINES {
                return Err(format!("{MOST_LINES} lines are the limit"));
            }
            entries.extend(std::iter::repeat_n(json!(""), MORE_LINES));
            kit::change_top(state, &json!({"entries": entries}));
            Ok(kit::say(draw(state), "Added 5 more lines"))
        }
        "clear" => {
            kit::change_top(state, &fresh());
            kit::change_top(state, &json!({"replaced": null}));
            Ok(kit::say(draw(state), "Cleared all entries"))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_read_as_the_original_reads_them() {
        for (typed, expected) in [
            ("", None),
            ("   ", None),
            ("8:30", Some(510)),
            ("08:05", Some(485)),
            (" 8 : 30 ", Some(510)),
            ("100:59", Some(6059)),
            ("-0:30", Some(30)),
            ("8h:30min", Some(510)),
            ("1e3:00", Some(60)),
            ("8.5", Some(510)),
            ("8,5", Some(480)),
            (".5", Some(30)),
            ("5.", Some(300)),
            ("1e1", Some(600)),
            ("1e", Some(60)),
            ("7.75 hours", Some(465)),
            ("0.01", Some(1)),
            ("0.008", Some(0)),
            ("0.025", Some(2)),
            ("-0", Some(0)),
        ] {
            assert_eq!(minutes(typed), Ok(expected), "{typed}");
        }
    }

    #[test]
    fn wrong_entries_say_what_is_wrong() {
        for (typed, part) in [
            ("1:2:3", "Use HH:MM"),
            ("a:30", "time values"),
            ("8:", "time values"),
            (":30", "time values"),
            ("-1:30", "Hours cannot"),
            ("8:60", "0-59"),
            ("8:-5", "0-59"),
            ("восемь", "decimal"),
            (".", "decimal"),
            ("-", "decimal"),
            ("-1.5", "cannot be negative"),
            ("-0:x", "time values"),
            ("Infinity", "decimal"),
            ("1e300", "too long"),
            ("99999999999999:00", "too long"),
        ] {
            assert!(minutes(typed).is_err_and(|said| said.contains(part)), "{typed}: {:?}", minutes(typed));
        }
    }

    #[test]
    fn sums_are_exact() {
        let sum = |entries: &[&str]| shown(total(&entries.iter().map(|e| json!(e)).collect::<Vec<_>>()));
        assert_eq!(sum(&[]), "0:00 (0.000 hours)");
        assert_eq!(sum(&["8:30", "7.5", "x", ""]), "16:00 (16.000 hours)");
        assert_eq!(sum(&["0:59", "0:59", "0:03"]), "2:01 (2.017 hours)");
        assert_eq!(sum(&vec!["0.1"; 10]), "1:00 (1.000 hours)");
        assert_eq!(sum(&["23:59", "23:59"]), "47:58 (47.967 hours)");
    }

    #[test]
    fn four_digits_become_a_time() {
        assert_eq!(spelled_out("0830").as_deref(), Some("08:30"));
        assert_eq!(spelled_out("2575").as_deref(), Some("25:75"));
        for other in ["830", "08300", "8.30", "١٢٣٤", "08 3"] {
            assert_eq!(spelled_out(other), None, "{other}");
        }
    }
}
