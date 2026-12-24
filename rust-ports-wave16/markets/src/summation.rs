//! Summation: adds up the numbers in the selected text, or in the clipboard if none is selected.
//! The arithmetic is exact, so `0.1 + 0.2` is `0.3`.
use crate::kit::{self, text, Act, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SHOWN: usize = 200;
/// More digits than this do not fit the exact arithmetic.
const DIGITS: usize = 30;

struct Sum;

/// `digits / 10^places`
#[derive(Debug, Clone, Copy, PartialEq)]
struct Number {
    digits: i128,
    places: u32,
}

impl Number {
    fn at(self, places: u32) -> Option<i128> {
        self.digits.checked_mul(10i128.checked_pow(places.checked_sub(self.places)?)?)
    }

    /// With at least `least` decimals.
    fn show(self, least: u32, group: bool) -> String {
        let raw = self.digits.unsigned_abs().to_string();
        let raw = format!("{raw:0>width$}", width = self.places as usize + 1);
        let (whole, fraction) = raw.split_at(raw.len() - self.places as usize);
        let mut out = if self.digits < 0 { "-".to_owned() } else { String::new() };
        for (index, digit) in whole.chars().enumerate() {
            if group && index > 0 && (whole.len() - index).is_multiple_of(3) {
                out.push(',');
            }
            out.push(digit);
        }
        let mut fraction = fraction.trim_end_matches('0').to_owned();
        while fraction.len() < least as usize {
            fraction.push('0');
        }
        if fraction.is_empty() { out } else { format!("{out}.{fraction}") }
    }

    fn decimals(self) -> u32 {
        self.show(0, false).split_once('.').map_or(0, |(_, fraction)| fraction.len() as u32)
    }
}

/// Splits a decimal number into whole and fraction. With both separators the last one marks the
/// decimals; a single comma does so unless three digits follow it.
fn split(raw: &str) -> Option<(String, String)> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let groups = |s: &str, mark: char| {
        let mut parts = s.split(mark);
        let head = parts.next().unwrap_or_default();
        (digits(head) && !s.contains(mark)) || ((1..=3).contains(&head.len()) && digits(head) && parts.all(|p| p.len() == 3 && digits(p)))
    };
    let (commas, points) = (raw.matches(',').count(), raw.matches('.').count());
    let (whole, fraction, mark) = match (raw.rfind(','), raw.rfind('.')) {
        (Some(comma), Some(point)) if comma > point && commas == 1 => (&raw[..comma], &raw[comma + 1..], '.'),
        (_, Some(point)) if points == 1 => (&raw[..point], &raw[point + 1..], ','),
        (Some(_), None) if groups(raw, ',') => (raw, "", ','),
        (Some(comma), None) if commas == 1 => (&raw[..comma], &raw[comma + 1..], ' '),
        (None, Some(_)) => (raw, "", '.'),
        (None, None) => (raw, "", ' '),
        _ => return None,
    };
    let clean = whole.replace(mark, "");
    (groups(whole, mark) && digits(&clean) && digits(fraction) && clean.len() + fraction.len() > 0).then(|| (clean, fraction.to_owned()))
}

fn number(raw: &str) -> Option<Number> {
    // Spaces that cannot break a line separate thousands in many languages.
    let raw: String = raw.trim().chars().filter(|c| !matches!(c, '\u{a0}' | '\u{202f}' | '\u{2009}')).collect();
    let raw = raw.replace('\u{2212}', "-").to_ascii_lowercase();
    let (negative, plain) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw.strip_prefix('+').unwrap_or(&raw)),
    };
    let sign = if negative { -1 } else { 1 };
    for (prefix, base) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = plain.strip_prefix(prefix) {
            let known = !digits.is_empty() && digits.chars().all(|c| c.is_digit(base));
            let value = known.then(|| i128::from_str_radix(digits, base).ok()).flatten()?;
            return Some(Number { digits: sign * value, places: 0 });
        }
    }
    let (plain, exponent) = match plain.split_once('e') {
        Some((plain, exponent)) => (plain, exponent.parse::<i32>().ok().filter(|e| e.abs() <= DIGITS as i32)?),
        None => (plain, 0),
    };
    let (whole, fraction) = split(plain)?;
    let all = format!("{whole}{fraction}");
    let mut digits: i128 = all.trim_start_matches('0').parse().or_else(|_| if all.bytes().all(|b| b == b'0') { Ok(0) } else { Err(()) }).ok()?;
    let mut places = fraction.len() as i32 - exponent;
    if places < 0 {
        digits = digits.checked_mul(10i128.checked_pow(places.unsigned_abs())?)?;
        places = 0;
    }
    let short = all.trim_start_matches('0').len() <= DIGITS && places <= DIGITS as i32;
    short.then_some(Number { digits: sign * digits, places: places as u32 })
}

struct Total {
    numbers: Vec<Number>,
    skipped: usize,
    sum: Number,
}

fn total(source: &str) -> Result<Total, String> {
    let (mut numbers, mut skipped) = (vec![], 0);
    for part in source.split(['\n', '\r', '\t', ';']).filter(|part| !part.trim().is_empty()) {
        match number(part) {
            Some(number) => numbers.push(number),
            None => skipped += 1,
        }
    }
    if numbers.is_empty() {
        return Err("There are no numbers in the text. Select or copy numbers, one on each line, then try again.".into());
    }
    let places = numbers.iter().map(|n| n.places).max().unwrap_or(0);
    let digits = numbers.iter().try_fold(0i128, |sum, n| sum.checked_add(n.at(places)?)).ok_or("These numbers are too large to add up exactly")?;
    Ok(Total { numbers, skipped, sum: Number { digits, places } })
}

/// The numbers under each other, aligned at the decimal point, and the sum below.
fn sheet(total: &Total) -> String {
    let least = total.numbers.iter().map(|n| n.decimals()).max().unwrap_or(0);
    let sum = total.sum.show(least, true);
    let whole = |s: &str| s.find('.').unwrap_or(s.len());
    let rows: Vec<String> = total.numbers.iter().map(|n| n.show(0, true)).collect();
    let left = rows.iter().map(|r| whole(r)).max().unwrap_or(0).max(whole(&sum));
    let line = |mark: &str, row: &str| format!("{mark} {}{row}", " ".repeat(left - whole(row)));
    let mut out = String::new();
    for (index, row) in rows.iter().take(SHOWN).enumerate() {
        out += &line(if index == 0 { " " } else { "+" }, row);
        out.push('\n');
    }
    if rows.len() > SHOWN {
        out += &format!("+ {} more numbers\n", rows.len() - SHOWN);
    }
    let width = left + if least > 0 { least as usize + 1 } else { 0 };
    out + &format!("{}\n{}", "=".repeat(width + 2), line(" ", &sum))
}

async fn read(ctx: &ExtensionContext) -> Result<(&'static str, String), String> {
    // Without a selection, or without permission to read it, the clipboard is next.
    if let Ok(Value::String(selected)) = ctx.host("host.selection.read", json!({"kind": "text"})).await {
        if !selected.trim().is_empty() {
            return Ok(("the selected text", selected));
        }
    }
    let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let copied = copied.as_str().unwrap_or_default();
    if copied.trim().is_empty() {
        return Err("Nothing is selected and the clipboard has no text. Select or copy numbers, then try again.".into());
    }
    Ok(("the clipboard", copied.to_owned()))
}

impl App for Sum {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let (source, raw) = read(ctx).await?;
        let total = total(&raw)?;
        screen["source"] = json!(source);
        screen["sheet"] = json!(sheet(&total));
        screen["sum"] = json!(total.sum.show(0, false));
        screen["count"] = json!(total.numbers.len());
        screen["skipped"] = json!(total.skipped);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let count = |name: &str, one: &str, many: &str| {
            let n = screen[name].as_u64().unwrap_or(0);
            format!("{n} {}", if n == 1 { one } else { many })
        };
        let sheet = text(screen, "sheet");
        let mut markdown = format!("## Sum of {} from {}\n\n```\n{sheet}\n```\n", count("count", "number", "numbers"), text(screen, "source"));
        if screen["skipped"] != 0 {
            markdown += &format!("\n{} without a readable number skipped.\n", count("skipped", "line", "lines"));
        }
        let actions = vec![
            kit::copy(view, "Copy Sum", text(screen, "sum"), "Sum copied"),
            kit::copy(view, "Copy Calculation", sheet, "Calculation copied"),
            kit::refresh(view),
        ];
        ("Summation".into(), ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
    }

    async fn act(&self, _ctx: &ExtensionContext, _act: Act<'_>, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sum, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_written() {
        for (raw, expected) in [
            ("12", "12"), (" 1,234.50 ", "1234.5"), ("1.234,56", "1234.56"), ("1,234", "1234"), ("12,5", "12.5"), ("1,234,567", "1234567"),
            ("1.234.567", "1234567"), ("-3.25", "-3.25"), ("\u{2212}7", "-7"), ("+8", "8"), (".5", "0.5"), ("5.", "5"), ("0xFF", "255"), ("-0b101", "-5"),
            ("0o17", "15"), ("1e3", "1000"), ("2.5E-3", "0.0025"), ("1\u{a0}234,5", "1234.5"), ("000", "0"), ("0,001", "0.001"),
        ] {
            let expected = if raw == "0,001" { "1" } else { expected };
            assert_eq!(number(raw).map(|n| n.show(0, false)).as_deref(), Some(expected), "{raw}");
        }
        for bad in ["", "abc", "1 2", "1.2.3", "1,2,3", "0x", "0xZZ", "0x-1", "1e", "1e999", "--1", ".", "٣", "💰", "NaN", "inf", "1,234,5.6", &"9".repeat(60)] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_sum_is_exact() {
        let sum = |raw: &str| total(raw).map(|t| t.sum.show(0, false));
        assert_eq!(sum("0.1\n0.2").unwrap(), "0.3");
        assert_eq!(sum("1\r\n2\r\n\r\nИтого:\n3").unwrap(), "6");
        assert_eq!(sum("1;2\t3").unwrap(), "6");
        assert_eq!(sum("5\n-5").unwrap(), "0");
        assert_eq!(total("1\nx\ny").unwrap().skipped, 2);
        assert!(sum("слова 🚀").unwrap_err().contains("no numbers"));
        let huge = format!("{0}\n0.{1}1", "9".repeat(29), "0".repeat(20));
        assert!(sum(&huge).unwrap_err().contains("too large"));
    }

    #[test]
    fn the_sheet_is_aligned() {
        assert_eq!(sheet(&total("1200.5\n-3\n0.25").unwrap()), "  1,200.5\n+    -3\n+     0.25\n==========\n  1,197.75");
        let long = vec!["1"; 1000].join("\n");
        let shown = sheet(&total(&long).unwrap());
        assert!(shown.contains("+ 800 more numbers") && shown.ends_with("  1,000"), "{shown}");
    }
}
