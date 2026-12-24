//! Reading and writing tables. Every format goes through a list of rows of text cells.
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{json, value::RawValue, Map, Value};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Markdown,
    Csv,
    Json,
    Html,
    Tabs,
    Smart,
}

impl Format {
    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "markdown" => Self::Markdown,
            "csv" => Self::Csv,
            "json" => Self::Json,
            "html" => Self::Html,
            "xls" => Self::Tabs,
            "smart" => Self::Smart,
            _ => return None,
        })
    }

    pub fn detect(text: &str) -> Self {
        let trimmed = text.trim();
        let wrapped = |open, close| trimmed.starts_with(open) && trimmed.ends_with(close);
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.starts_with('|') || trimmed.lines().nth(1).is_some_and(divider) {
            Self::Markdown
        } else if wrapped('[', ']') || wrapped('{', '}') {
            Self::Json
        } else if lower.contains("<table") || lower.contains("<td") || lower.contains("<tr") {
            Self::Html
        } else if text.contains('\t') {
            Self::Tabs
        } else if text.contains(',') || trimmed.lines().next().is_some_and(|line| line.contains(';')) {
            Self::Csv
        } else {
            Self::Smart
        }
    }
}

/// The first row holds the column names; it is all empty when the source has none.
#[derive(Debug, PartialEq)]
pub struct Table(pub Vec<Vec<String>>);

impl Table {
    fn width(&self) -> usize {
        self.0.iter().map(Vec::len).max().unwrap_or(0)
    }

    fn named(&self) -> bool {
        self.0.first().is_some_and(|head| head.iter().any(|cell| !cell.is_empty()))
    }

    /// The rows without the missing header.
    fn filled(&self) -> &[Vec<String>] {
        if self.named() { &self.0 } else { self.0.get(1..).unwrap_or_default() }
    }
}

/// A Markdown line such as `|---|:-:|`.
fn divider(line: &str) -> bool {
    let line = line.trim();
    line.contains('|') && line.contains('-') && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn markdown_cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let (mut cells, mut cell, mut escaped) = (vec![], String::new(), false);
    for c in line.chars() {
        match c {
            '|' if escaped => {
                cell.pop();
                cell.push('|');
            }
            '|' => cells.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
        escaped = c == '\\' && !escaped;
    }
    if !cell.trim().is_empty() {
        cells.push(cell);
    }
    cells
}

fn read_markdown(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![];
    let mut open = false;
    for line in text.lines() {
        if !line.contains('|') {
            open = false;
        } else if !divider(line) {
            if !open {
                tables.push(Table(vec![]));
                open = true;
            }
            if let Some(table) = tables.last_mut() {
                table.0.push(markdown_cells(line));
            }
        }
    }
    tables
}

/// Quoted fields may hold the separator, line breaks and doubled quotes.
fn read_delimited(text: &str, separator: char) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (vec![], vec![], String::new());
    let mut chars = text.chars().peekable();
    let (mut quoted, mut start) = (false, true);
    while let Some(c) = chars.next() {
        if quoted {
            if c != '"' {
                cell.push(c);
            } else if chars.next_if_eq(&'"').is_some() {
                cell.push('"');
            } else {
                quoted = false;
            }
        } else if c == '"' && start {
            quoted = true;
            cell.clear();
            start = false;
        } else if c == separator || c == '\n' {
            row.push(std::mem::take(&mut cell));
            start = true;
            if c == '\n' {
                rows.push(std::mem::take(&mut row));
            }
        } else if c != '\r' {
            start = start && c == ' ';
            cell.push(c);
        }
    }
    if !cell.is_empty() || !row.is_empty() || !start {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    rows
}

/// A JSON object in its own order, with numbers as they were written.
struct Fields(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        struct InOrder;
        impl<'de> Visitor<'de> for InOrder {
            type Value = Fields;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = vec![];
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        source.deserialize_map(InOrder)
    }
}

fn json_cell(raw: &RawValue) -> String {
    let raw = raw.get();
    match raw.as_bytes().first() {
        Some(b'"') => serde_json::from_str(raw).unwrap_or_default(),
        Some(b'n') => String::new(),
        Some(b'{' | b'[') => serde_json::from_str::<Value>(raw).map(|value| value.to_string()).unwrap_or_default(),
        _ => raw.to_owned(),
    }
}

fn read_json(text: &str, header: bool) -> Result<Vec<Table>, String> {
    let one = |text: &str| serde_json::from_str::<Fields>(text).map(|fields| vec![fields]);
    if let Ok(objects) = serde_json::from_str::<Vec<Fields>>(text).or_else(|_| one(text)) {
        let mut names: Vec<String> = vec![];
        let mut places = std::collections::HashMap::new();
        let mut rows = vec![];
        for Fields(fields) in objects {
            let mut row = vec![];
            for (name, value) in fields {
                let place = *places.entry(name).or_insert_with_key(|name| {
                    names.push(name.clone());
                    names.len() - 1
                });
                if row.len() <= place {
                    row.resize(place + 1, String::new());
                }
                row[place] = json_cell(&value);
            }
            rows.push(row);
        }
        if names.is_empty() {
            return Err("This JSON has no fields".into());
        }
        rows.insert(0, names);
        return Ok(vec![Table(rows)]);
    }
    if let Ok(rows) = serde_json::from_str::<Vec<Vec<Box<RawValue>>>>(text) {
        let rows = rows.iter().map(|row| row.iter().map(|cell| json_cell(cell)).collect()).collect();
        return Ok(vec![with_header(rows, header)]);
    }
    Err(match serde_json::from_str::<&RawValue>(text) {
        Ok(_) => "The JSON must be a list of objects or a list of lists".into(),
        Err(error) => format!("This is not valid JSON (line {}, column {})", error.line(), error.column()),
    })
}

/// The character that an entity such as `&amp;` stands for.
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "copy" => '©',
        "euro" => '€',
        _ => {
            let number = name.strip_prefix('#')?;
            let hex = number.strip_prefix(['x', 'X']);
            let code = hex.map_or_else(|| number.parse(), |digits| u32::from_str_radix(digits, 16)).ok()?;
            char::from_u32(code)?
        }
    })
}

fn decode(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        match end.and_then(|end| Some((entity(&rest[1..end])?, end))) {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// The end of a tag that starts at the beginning of `text`; `>` inside quotes does not count.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    text.char_indices().find_map(|(at, c)| {
        match quote {
            Some(open) => quote = Some(open).filter(|open| *open != c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(at),
            None => {}
        }
        None
    })
}

/// A table inside a cell becomes a table of its own.
fn read_html(text: &str) -> Vec<Table> {
    let mut done: Vec<Table> = vec![];
    // Open tables: finished rows, and the text of the open cell.
    let mut open: Vec<(Vec<Vec<String>>, Option<String>)> = vec![];
    let mut rest = text;
    let write = |open: &mut Vec<(Vec<Vec<String>>, Option<String>)>, text: &str| {
        if let Some((_, Some(cell))) = open.last_mut() {
            cell.push_str(text);
        }
    };
    let close = |open: &mut Vec<(Vec<Vec<String>>, Option<String>)>| {
        if let Some((rows, cell)) = open.last_mut() {
            if let Some(cell) = cell.take() {
                let cell = cell.split('\n').map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>();
                rows.last_mut().map(|row| row.push(cell.join("\n").trim().to_owned())).unwrap_or_default();
            }
        }
    };
    while let Some(at) = rest.find('<') {
        write(&mut open, &decode(&rest[..at].replace('\n', " ")));
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let real = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let Some(end) = tag_end(rest).filter(|_| real) else {
            write(&mut open, "<");
            rest = &rest[1..];
            continue;
        };
        let inside = &rest[1..end];
        rest = &rest[end + 1..];
        let length = inside.find(|c: char| c.is_whitespace() || (c == '/' && !inside.starts_with('/'))).unwrap_or(inside.len());
        let tag = inside[..length].to_ascii_lowercase();
        match tag.as_str() {
            "script" | "style" => {
                let lower = rest.to_ascii_lowercase();
                rest = lower.find(&format!("</{tag}")).map_or("", |end| &rest[end..]);
            }
            "table" => open.push((vec![], None)),
            "/table" => {
                close(&mut open);
                if let Some((rows, _)) = open.pop() {
                    done.push(Table(rows));
                }
            }
            "tr" | "td" | "th" => {
                close(&mut open);
                if open.is_empty() {
                    open.push((vec![], None)); // rows copied without their table
                }
                if let Some((rows, cell)) = open.last_mut() {
                    if tag == "tr" || rows.is_empty() {
                        rows.push(vec![]);
                    }
                    *cell = (tag != "tr").then(String::new);
                }
            }
            "/tr" | "/td" | "/th" => close(&mut open),
            "br" => write(&mut open, "\n"),
            "/p" | "/div" | "/li" => write(&mut open, " "),
            _ => {}
        }
    }
    write(&mut open, &decode(&rest.replace('\n', " ")));
    while !open.is_empty() {
        close(&mut open);
        done.extend(open.pop().map(|(rows, _)| Table(rows)));
    }
    for table in &mut done {
        table.0.retain(|row| row.iter().any(|cell| !cell.is_empty()));
    }
    done.retain(|table| !table.0.is_empty());
    done
}

fn cut_at(line: &str, columns: &[(usize, usize)]) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let part = |(from, to): &(usize, usize)| chars.iter().take(*to).skip(*from).collect::<String>().trim().to_owned();
    columns.iter().map(part).collect()
}

/// Columns between gaps that are blank in every line, as programs print them.
fn aligned(lines: &[&str], gap: usize) -> Vec<(usize, usize)> {
    let width = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0);
    let mut used = vec![false; width];
    for line in lines {
        for (at, c) in line.chars().enumerate() {
            used[at] |= !c.is_whitespace();
        }
    }
    let mut columns: Vec<(usize, usize)> = vec![];
    for at in (0..width).filter(|at| used[*at]) {
        match columns.last_mut() {
            Some((_, end)) if at - *end < gap => *end = at + 1,
            _ => columns.push((at, at + 1)),
        }
    }
    columns
}

/// Text that is a table only for the eye.
fn read_smart(text: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let equal = |rows: &Vec<Vec<String>>| {
        let width = rows.first().map_or(0, Vec::len);
        width > 1 && rows.iter().all(|row| row.len() == width)
    };
    let wide = |line: &&str| -> Vec<String> {
        line.split("  ").map(str::trim).filter(|cell| !cell.is_empty()).map(str::to_owned).collect()
    };
    let rows: Vec<_> = lines.iter().map(wide).collect();
    if equal(&rows) {
        return rows;
    }
    let slice = |columns: Vec<(usize, usize)>| lines.iter().map(|line| cut_at(line, &columns)).collect::<Vec<_>>();
    if lines.len() > 1 {
        let columns = aligned(&lines, 2);
        if columns.len() > 1 {
            return slice(columns);
        }
    }
    let words = |line: &&str| -> Vec<String> { line.split_whitespace().map(str::to_owned).collect() };
    let rows: Vec<_> = lines.iter().map(words).collect();
    if equal(&rows) || rows.len() < 2 {
        return rows;
    }
    let width = rows[0].len().max(1);
    let columns = aligned(&lines, 1);
    if columns.len() > 1 && columns.len() == width {
        return slice(columns);
    }
    // The last column takes what is left over.
    let fold = |mut row: Vec<String>| {
        if row.len() > width {
            let last = row.split_off(width - 1).join(" ");
            row.push(last);
        }
        row
    };
    rows.into_iter().map(fold).collect()
}

fn with_header(mut rows: Vec<Vec<String>>, header: bool) -> Table {
    if !header {
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        rows.insert(0, vec![String::new(); width]);
    }
    Table(rows)
}

pub fn read(text: &str, format: Format, header: bool, trim: bool) -> Result<Vec<Table>, String> {
    let first = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let semicolons = !first.contains(',') && first.contains(';');
    let wrap = |rows: Vec<Vec<String>>| if rows.is_empty() { vec![] } else { vec![with_header(rows, header)] };
    let mut tables = match format {
        Format::Markdown => read_markdown(text),
        Format::Json => read_json(text.trim(), header)?,
        Format::Html => read_html(text).into_iter().map(|table| with_header(table.0, header)).collect(),
        Format::Csv => wrap(read_delimited(text, if semicolons { ';' } else { ',' })),
        Format::Tabs => wrap(read_delimited(text, '\t')),
        Format::Smart => wrap(read_smart(text)),
    };
    tables.retain(|table| table.width() > 0);
    if tables.is_empty() {
        return Err("No table was found in this text".into());
    }
    for cell in tables.iter_mut().flat_map(|table| table.0.iter_mut().flatten()) {
        // Markdown cells always have blanks around them.
        if trim || format == Format::Markdown {
            *cell = cell.trim().to_owned();
        }
    }
    Ok(tables)
}

fn html_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\n', "<br>")
}

fn write_markdown(table: &Table) -> String {
    let width = table.width();
    let line = |row: &Vec<String>| {
        let cell = |at: usize| row.get(at).map(|cell| cell.replace('|', "\\|").replace('\n', "<br>")).unwrap_or_default();
        format!("| {} |", (0..width).map(cell).collect::<Vec<_>>().join(" | "))
    };
    let mut lines: Vec<String> = table.0.iter().map(line).collect();
    lines.insert(1, format!("| {} |", vec!["---"; width].join(" | ")));
    lines.join("\n")
}

fn write_delimited(table: &Table, separator: char) -> String {
    let width = table.width();
    let cell = |text: &str| {
        if text.contains([separator, '"', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() }
    };
    let line = |row: &Vec<String>| {
        let cells = (0..width).map(|at| row.get(at).map(|text| cell(text)).unwrap_or_default());
        cells.collect::<Vec<_>>().join(&separator.to_string())
    };
    table.filled().iter().map(line).collect::<Vec<_>>().join("\n")
}

fn json_rows(table: &Table) -> Value {
    let mut names: Vec<String> = vec![];
    for at in 0..table.width() {
        let own = table.0.first().and_then(|head| head.get(at)).filter(|name| !name.is_empty());
        let mut name = own.cloned().unwrap_or_else(|| format!("Column {}", at + 1));
        // Two columns with one name would lose a value.
        let mut number = 2;
        while names.contains(&name) {
            name = format!("{} {number}", own.map_or("Column", String::as_str));
            number += 1;
        }
        names.push(name);
    }
    let object = |row: &Vec<String>| {
        let field = |(at, name): (usize, &String)| (name.clone(), json!(row.get(at).map(String::as_str).unwrap_or_default()));
        Value::Object(names.iter().enumerate().map(field).collect::<Map<_, _>>())
    };
    table.0.iter().skip(1).map(object).collect()
}

fn write_html(table: &Table) -> String {
    let width = table.width();
    let row = |row: &Vec<String>, tag: &str| {
        let cell = |at: usize| format!("      <{tag}>{}</{tag}>\n", html_text(row.get(at).map(String::as_str).unwrap_or_default()));
        format!("    <tr>\n{}    </tr>\n", (0..width).map(cell).collect::<String>())
    };
    let mut out = "<table>\n".to_owned();
    if table.named() {
        out.push_str(&format!("  <thead>\n{}  </thead>\n", row(&table.0[0], "th")));
    }
    let body: String = table.0.iter().skip(1).map(|cells| row(cells, "td")).collect();
    out + &format!("  <tbody>\n{body}  </tbody>\n</table>")
}

pub fn write(tables: &[Table], format: Format) -> String {
    let join = |one: &dyn Fn(&Table) -> String| tables.iter().map(one).collect::<Vec<_>>().join("\n\n");
    match format {
        Format::Markdown | Format::Smart => join(&write_markdown),
        Format::Csv => join(&|table| write_delimited(table, ',')),
        Format::Tabs => join(&|table| write_delimited(table, '\t')),
        Format::Html => join(&write_html),
        Format::Json => {
            let mut all: Vec<Value> = tables.iter().map(json_rows).collect();
            let value = if all.len() == 1 { all.remove(0) } else { Value::Array(all) };
            serde_json::to_string_pretty(&value).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, to: Format) -> String {
        write(&read(text, Format::detect(text), true, true).unwrap(), to)
    }

    #[test]
    fn formats_are_recognized() {
        for (text, format) in [
            ("| a |", Format::Markdown),
            ("a | b\n--- | ---\n1 | 2", Format::Markdown),
            (" [{\"a\": 1}] ", Format::Json),
            ("{\"a\": \"x\ty\"}", Format::Json),
            ("<TABLE><tr>", Format::Html),
            ("a\tb,c", Format::Tabs),
            ("a,b", Format::Csv),
            ("a;b\n1;2", Format::Csv),
            ("a  b", Format::Smart),
            ("", Format::Smart),
        ] {
            assert_eq!(Format::detect(text), format, "{text}");
        }
    }

    #[test]
    fn csv_keeps_quoted_text() {
        let text = "name,note\r\n\"Smith, J\",\"say \"\"hi\"\"\"\nПётр,\"two\nlines 👋 | x\"\n\n";
        assert_eq!(run(text, Format::Markdown), "| name | note |\n| --- | --- |\n| Smith, J | say \"hi\" |\n| Пётр | two<br>lines 👋 \\| x |");
        assert_eq!(run(text, Format::Csv), "name,note\n\"Smith, J\",\"say \"\"hi\"\"\"\nПётр,\"two\nlines 👋 | x\"");
        assert_eq!(run("a;b\n1,5;2", Format::Tabs), "a\tb\n1,5\t2");
        assert_eq!(run("a,b\n1", Format::Csv), "a,b\n1,");
        assert_eq!(run("a,b\n\"open", Format::Csv), "a,b\nopen,");
    }

    #[test]
    fn markdown_is_read_with_escaped_pipes() {
        let text = "Intro\n\n| a | b |\n|:--|--:|\n| x \\| y | |\n| 1 | 2 |\n\n| c |\n|---|\n| 3 |";
        let tables = read(text, Format::Markdown, true, true).unwrap();
        assert_eq!(tables.len(), 2);
        assert_eq!(write(&tables, Format::Csv), "a,b\nx | y,\n1,2\n\nc\n3");
        assert_eq!(run("a | b\n--- | ---\n1 | 2", Format::Json), "[\n  {\n    \"a\": \"1\",\n    \"b\": \"2\"\n  }\n]");
    }

    #[test]
    fn json_keeps_its_order_and_its_numbers() {
        let text = r#"[{"z": 12345678901234567890123, "a": "x", "n": null}, {"a": {"k": [1]}, "extra": 1.50, "z": true}]"#;
        assert_eq!(run(text, Format::Csv), "z,a,n,extra\n12345678901234567890123,x,,\ntrue,\"{\"\"k\"\":[1]}\",,1.50");
        assert_eq!(run("{\"a\": 1}", Format::Csv), "a\n1");
        assert_eq!(run("[[\"a\", \"b\"], [1, 2]]", Format::Csv), "a,b\n1,2");
        for (text, reason) in [("[1, 2]", "list of objects"), ("[{\"a\": ]", "not valid JSON (line 1"), ("[{}]", "no fields"), ("[]", "no fields")] {
            let error = read(text, Format::Json, true, true).unwrap_err();
            assert!(error.contains(reason), "{text}: {error}");
        }
    }

    #[test]
    fn html_tables_are_found_in_a_page() {
        let text = "<p>x</p><style>td{}</style><table class='a>b'><tr><th>A &amp; B<th>C</tr>\n<TR><td>1<br/>2 <b>bold</b></td><td><!-- <td> -->&lt;x&#33; &bad;</td></tr></table>";
        assert_eq!(run(text, Format::Csv), "A & B,C\n\"1\n2 bold\",<x! &bad;");
        assert_eq!(run("<tr><td>1</td><td>é</td></tr>", Format::Tabs), "1\té");
        assert!(read("<p>none</p> < 3", Format::Html, true, true).is_err());
        let html = run("a,b\n<1>,\"x\ny\"", Format::Html);
        assert!(html.contains("<th>a</th>") && html.contains("<td>&lt;1&gt;</td>") && html.contains("x<br>y"));
    }

    #[test]
    fn plain_text_is_cut_into_columns() {
        let text = "CONTAINER ID   IMAGE        PORTS\na1b2c3d4e5f6   nginx one    80\nb1b2c3d4e5f6   redis\n";
        assert_eq!(run(text, Format::Csv), "CONTAINER ID,IMAGE,PORTS\na1b2c3d4e5f6,nginx one,80\nb1b2c3d4e5f6,redis,");
        assert_eq!(run("Name Age\nАлиса 30\nBob 25", Format::Csv), "Name,Age\nАлиса,30\nBob,25");
        assert_eq!(run("k v\naaa long text here", Format::Csv), "k,v\naaa,long text here");
        assert_eq!(run("one", Format::Csv), "one");
    }

    #[test]
    fn a_table_without_a_header_stays_whole() {
        let read = |text| read(text, Format::detect(text), false, false).unwrap();
        assert_eq!(write(&read("1, 2\n3,4"), Format::Markdown), "|  |  |\n| --- | --- |\n| 1 |  2 |\n| 3 | 4 |");
        assert_eq!(write(&read("1,2"), Format::Csv), "1,2");
        assert!(write(&read("1,2"), Format::Json).contains("\"Column 2\": \"2\""));
        assert!(!write(&read("1,2"), Format::Html).contains("thead"));
        assert!(run("a,a\n1,2", Format::Json).contains("\"a 2\": \"2\""));
        assert_eq!(run("|  |  |\n|--|--|\n| 1 | 2 |", Format::Csv), "1,2");
    }
}
