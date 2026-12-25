//! Markdown Table to Excel: turns a Markdown table into tab-separated cells on the clipboard.
use crate::shared::{self, entered, field, form, step, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The cells of one line, or nothing when the line has no `|` that separates cells.
fn cells(line: &str) -> Option<Vec<String>> {
    let (mut cells, mut cell, mut borders) = (vec![], String::new(), 0);
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // "\|" is a bar inside a cell.
            '\\' if chars.peek() == Some(&'|') => cell.extend(chars.next()),
            '|' => {
                borders += 1;
                cells.push(std::mem::take(&mut cell).trim().to_owned());
            }
            _ => cell.push(c),
        }
    }
    cells.push(cell.trim().to_owned());
    if borders == 0 {
        return None;
    }
    // The bars at both ends of a line are a frame, not empty cells.
    if line.trim_start().starts_with('|') {
        cells.remove(0);
    }
    if cells.len() > 1 && cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    Some(cells)
}

/// The line of dashes under the header, such as `|:---|---:|`.
fn is_ruler(cells: &[String]) -> bool {
    !cells.is_empty() && cells.iter().all(|cell| {
        let dashes = cell.trim_start_matches(':').trim_end_matches(':');
        !dashes.is_empty() && dashes.chars().all(|c| c == '-')
    })
}

/// How a spreadsheet expects a cell: quoted when it holds a line break, a tab or starts with a quote.
fn pasted(cell: &str) -> String {
    let cell = ["<br>", "<br/>", "<br />"].iter().fold(cell.to_owned(), |cell, tag| cell.replace(tag, "\n"));
    if cell.contains(['\n', '\t']) || cell.starts_with('"') {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell
    }
}

/// The table as lines of cells with tabs between them, and its number of rows.
fn convert(markdown: &str) -> Option<(String, usize)> {
    let (mut rows, mut ruled) = (vec![], false);
    for cells in markdown.lines().filter_map(cells) {
        // Only the line right below the header is the ruler. Later dashes are contents.
        if rows.len() == 1 && !ruled && is_ruler(&cells) {
            ruled = true;
            continue;
        }
        rows.push(cells.iter().map(|cell| pasted(cell)).collect::<Vec<_>>().join("\t"));
    }
    (!rows.is_empty()).then(|| (rows.join("\n"), rows.len()))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match step(ctx, op, payload, state, json!({"screen": "form"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, _) if verb == "convert" => {
            let (table, rows) = convert(&entered(payload, "input"))
                .ok_or("There is no Markdown table in the text. Cells are separated by the | character.")?;
            ui::checked(sdk::copy(ctx, &table).await?, "Tezbar could not write to the clipboard")?;
            return Ok(ui::hud(&format!("Copied {}. Paste them into your spreadsheet.", shared::count(rows, "row"))));
        }
        _ => {}
    }
    let mut view = ui::View::default();
    let actions = [view.submit("Convert and Copy", "convert", Value::Null)];
    let input = field("TextArea", "input", "Markdown Table", "", "| Name | Age |\n| --- | --- |\n| Aru | 7 |");
    Ok(shared::finish(state, view, "Markdown Table to Excel", form(&actions, vec![input])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(markdown: &str) -> String {
        convert(markdown).map(|(text, _)| text).unwrap_or_default()
    }

    #[test]
    fn tables_become_tab_separated() {
        let framed = "Prices:\n\n| Товар | Цена 💰 |\n|:---|---:|\n| Чай | 5 |\n| Нан |  |\n";
        assert_eq!(convert(framed), Some(("Товар\tЦена 💰\nЧай\t5\nНан\t".into(), 3)));
        assert_eq!(table("a | b\n--- | ---\n1 | 2"), "a\tb\n1\t2");
        assert_eq!(table("  | a |\n  | - |\n  | 1 |"), "a\n1");
    }

    #[test]
    fn unusual_cells_keep_their_place() {
        assert_eq!(table(r"| a \| b | c |"), "a | b\tc");
        assert_eq!(table("| | x |"), "\tx");
        assert_eq!(table("| a |\n|---|\n| --- |"), "a\n---");
        assert_eq!(table("| one<br>two | \"q\" |"), "\"one\ntwo\"\t\"\"\"q\"\"\"");
        assert_eq!(table("|"), "");
    }

    #[test]
    fn text_without_a_table_is_refused() {
        assert_eq!(convert(""), None);
        assert_eq!(convert("Просто текст\n---\n"), None);
        assert_eq!(convert(&"| ж | 🙂 |\n".repeat(5000)).unwrap().1, 5000);
    }
}
