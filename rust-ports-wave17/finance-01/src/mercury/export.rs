//! Tables of transactions as files: CSV, Markdown and tabs.
use crate::{files, kit::{self, text, After, Fault, View}, money};
use chrono::Local;
use serde_json::{json, Value};

pub const COLUMNS: [&str; 10] = ["Date", "Name", "Amount", "Status", "Account", "Category", "Type", "Note", "Memo", "Transaction ID"];

/// Spreadsheets run a text that starts like a formula, so it gets an apostrophe. Numbers stay.
fn harmless(field: &str) -> String {
    let risky = field.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let digits = field.strip_prefix('-').unwrap_or(field);
    let number = digits.starts_with(|sign: char| sign.is_ascii_digit()) && digits.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
    if risky && !number { format!("'{field}") } else { field.to_owned() }
}

fn quoted(field: &str) -> String {
    let field = harmless(field);
    if field.contains(['"', ',', '\n', '\r']) { format!("\"{}\"", field.replace('"', "\"\"")) } else { field }
}

/// The text of a cell in a Markdown table.
pub fn cell(value: &str) -> String {
    let line = value.replace(['\n', '\r', '\t'], " ");
    tezbar_port_kit::ui::escape_markdown(&line).replace("\\|", "|").replace('|', "\\|")
}

pub fn csv(rows: &[Vec<String>]) -> String {
    let line = |fields: Vec<String>| fields.join(",") + "\n";
    let mut out = line(COLUMNS.iter().map(|name| quoted(name)).collect());
    out.extend(rows.iter().map(|row| line(row.iter().map(|field| quoted(field)).collect())));
    out
}

fn markdown(rows: &[Vec<String>]) -> String {
    let line = |fields: Vec<String>| format!("| {} |\n", fields.join(" | "));
    let mut out = line(COLUMNS.iter().map(|name| (*name).to_owned()).collect()) + &line(vec!["---".into(); COLUMNS.len()]);
    out.extend(rows.iter().map(|row| line(row.iter().map(|field| cell(field)).collect())));
    out
}

fn tabs(rows: &[Vec<String>]) -> String {
    let line = |fields: Vec<String>| fields.join("\t") + "\n";
    let mut out = line(COLUMNS.iter().map(|name| (*name).to_owned()).collect());
    out.extend(rows.iter().map(|row| line(row.iter().map(|field| harmless(field).replace(['\t', '\n', '\r'], " ")).collect())));
    out
}

pub fn table(rows: &[Vec<String>], ending: &str) -> String {
    match ending {
        ".md" => markdown(rows),
        ".txt" => tabs(rows),
        _ => csv(rows),
    }
}

/// "-1234.50": digits only, for spreadsheets.
pub fn number(cents: i64) -> String {
    money::write(cents, &money::Style { group: String::new(), ..money::Style::plain(2, "") })
}

/// Saves a text in Downloads. `base` names what is in it.
pub async fn save(screen: &mut Value, base: &str, ending: &str, content: String, noun: &str) -> Result<After, Fault> {
    let words: Vec<String> = base.split(|sign: char| !sign.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
    let title: String = format!("mercury-{}", words.join("-")).chars().take(60).collect();
    let path = files::save(&format!("{title}-{}", Local::now().format("%Y%m%d%H%M")), ending, content.into_bytes()).await?;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    kit::set(screen, "saved", json!(path.to_string_lossy()));
    Ok(After::Said(format!("Saved {noun}"), format!("{name} is in Downloads")))
}

/// Shows the file saved last.
pub fn reveal(screen: &Value, view: &mut View) -> Option<String> {
    let path = text(screen, "saved");
    (!path.is_empty()).then(|| view.action("Show Saved File", "reveal", path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_are_harmless_and_numbers_stay() {
        assert_eq!(["=1+1", "-6.75", "+1", "@x", "-", "-a", "Мост", "", "1,5"].map(harmless), ["'=1+1", "-6.75", "'+1", "'@x", "'-", "'-a", "Мост", "", "1,5"]);
        assert_eq!([quoted("a,b"), quoted("a\"b"), quoted("=\"x\"")], ["\"a,b\"", "\"a\"\"b\"", "\"'=\"\"x\"\"\""]);
        assert_eq!([number(-675), number(123_456_789), number(5)], ["-6.75", "1234567.89", "0.05"]);
    }

    #[test]
    fn tables_have_one_line_per_row() {
        let row = vec!["a|b\nc".to_owned(), "x\ty".into()];
        assert_eq!(table(std::slice::from_ref(&row), ".md").lines().count(), 3);
        assert!(table(std::slice::from_ref(&row), ".md").contains("a\\|b c"));
        assert_eq!(table(std::slice::from_ref(&row), ".txt").lines().last(), Some("a|b c\tx y"));
        assert!(table(&[row], ".csv").ends_with("\"a|b\nc\",x\ty\n"));
    }
}
