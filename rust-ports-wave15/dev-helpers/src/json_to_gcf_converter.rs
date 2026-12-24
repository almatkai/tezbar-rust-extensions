//! JSON to GCF Converter: writes JSON as GCF (Graph Compact Format, generic profile), a text
//! format that takes fewer tokens. The rules follow the public GCF specification; section
//! numbers in comments refer to it.
use crate::shared;
use serde_json::{Map, Number, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

type Object = Map<String, Value>;

const MOST_INPUT: usize = 8 * 1024 * 1024;

// ---------------------------------------------------------------- Scalars

fn is_json_number(text: &str) -> bool {
    fn digits(text: &str) -> (usize, &str) {
        let end = text.bytes().take_while(u8::is_ascii_digit).count();
        (end, &text[end..])
    }
    let text = text.strip_prefix('-').unwrap_or(text);
    let (whole, mut rest) = digits(text);
    if whole == 0 || (whole > 1 && text.starts_with('0')) {
        return false;
    }
    if let Some(fraction) = rest.strip_prefix('.') {
        let (count, after) = digits(fraction);
        if count == 0 {
            return false;
        }
        rest = after;
    }
    if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
        let (count, after) = digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent));
        return count > 0 && after.is_empty();
    }
    rest.is_empty()
}

/// `+1`, `-.5`, `.5` and `007` are not JSON numbers, but look like numbers (2.4).
fn looks_numeric(text: &str) -> bool {
    let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
    let signed = text.strip_prefix(['+', '-']).is_some_and(|rest| digit(rest.strip_prefix('.').unwrap_or(rest)));
    signed || text.strip_prefix(['.', '0']).is_some_and(digit)
}

/// `[…]:` anywhere in the text would read as an array.
fn looks_like_array(text: &str) -> bool {
    let mut open = false;
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match c {
            '[' => open = true,
            ']' if open => {
                if rest.as_str().trim_start().starts_with(':') {
                    return true;
                }
                open = false;
            }
            _ => {}
        }
    }
    false
}

fn needs_quotes(text: &str) -> bool {
    let special = |c: char| {
        matches!(c, '"' | '\\' | '|' | ',' | '\0'..='\u{1f}' | '\u{80}'..='\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
    };
    matches!(text, "" | "-" | "~" | "^" | "true" | "false")
        || (text.starts_with("^{") && text.ends_with('}'))
        || text.starts_with(['#', '@', '.', ' '])
        || text.ends_with(' ')
        || text.contains(special)
        || is_json_number(text)
        || looks_numeric(text)
        || looks_like_array(text)
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

fn number(value: &Number) -> String {
    if let Some(whole) = value.as_i64() {
        return whole.to_string();
    }
    let value = value.as_f64().unwrap_or_default();
    if value == 0.0 {
        return "0".into();
    }
    // From 2^53 on a plain number would pass for an exact integer (2.3.1).
    if (1e-6..9_007_199_254_740_992.0).contains(&value.abs()) {
        return value.to_string();
    }
    let text = format!("{value:e}");
    if text.contains("e-") { text } else { text.replace('e', "e+") }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::Number(n) => number(n),
        Value::Bool(b) => b.to_string(),
        Value::String(s) if needs_quotes(s) => quoted(s),
        Value::String(s) => s.clone(),
        _ => "-".into(),
    }
}

fn key(name: &str) -> String {
    let bare = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if bare { name.to_owned() } else { quoted(name) }
}

fn nested(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

fn joined<'a>(values: impl Iterator<Item = &'a Value>, separator: &str) -> String {
    values.map(scalar).collect::<Vec<_>>().join(separator)
}

// ---------------------------------------------------------------- Shapes

/// All field names of a list of objects in the order they first appear. `None` when an entry is
/// not an object or there are no fields.
fn fields_of<'a>(rows: impl Iterator<Item = &'a Value>) -> Option<Vec<String>> {
    let mut fields: Object = Map::new();
    for row in rows {
        for name in row.as_object()?.keys() {
            fields.entry(name).or_insert(Value::Null);
        }
    }
    (!fields.is_empty()).then(|| fields.into_iter().map(|(name, _)| name).collect())
}

/// An object whose members all are objects becomes a table with a key column (7.2a).
fn keyed(object: &Object) -> Option<(Vec<Value>, Vec<String>)> {
    if object.len() < 2 {
        return None;
    }
    let fields = fields_of(object.values())?;
    if fields.iter().all(|f| f.contains('>')) {
        return None;
    }
    let mut label = "key".to_owned();
    while fields.contains(&label) {
        label.insert(0, '_');
    }
    let row = |(name, value): (&String, &Value)| {
        let mut row = Map::new();
        row.insert(label.clone(), Value::from(name.as_str()));
        row.extend(value.as_object().cloned().unwrap_or_default());
        Value::Object(row)
    };
    let rows = object.iter().map(row).collect();
    Some((rows, std::iter::once(label.clone()).chain(fields).collect()))
}

/// Follows a path of keys. A missing step is `None`; an empty first step ends the search.
fn lookup<'a>(row: &'a Value, path: &[String]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    let start = row.get(first)?;
    if start.is_null() {
        return Some(start);
    }
    rest.iter().try_fold(start, |at, step| at.as_object()?.get(step))
}

/// The leaf paths of a field that holds an object of one shape in every row (7.4.6), or `None`
/// when it cannot be spread over columns.
fn leaves(rows: &[&Value], field: &str, parent: &[String]) -> Option<Vec<Vec<String>>> {
    let plain = |name: &str| !name.is_empty() && !name.contains('>');
    if !plain(field) {
        return None;
    }
    // Name, and whether it holds an object.
    let mut shape: Option<Vec<(&str, bool)>> = None;
    for value in rows.iter().filter_map(|row| row.get(field)) {
        if value.is_null() {
            if parent.is_empty() {
                continue;
            }
            // Deeper down an empty object could not be told from a missing one.
            return None;
        }
        let object = value.as_object()?;
        match &shape {
            None => {
                let safe = |name: &str| plain(name) && !matches!(name, "__proto__" | "constructor" | "prototype");
                if object.iter().any(|(name, value)| !safe(name) || value.is_array()) {
                    return None;
                }
                shape = Some(object.iter().map(|(name, value)| (name.as_str(), value.is_object())).collect());
            }
            Some(shape) => {
                let same = |(name, deep): &(&str, bool)| {
                    object.get(*name).is_some_and(|v| if *deep { v.is_object() || v.is_null() } else { !nested(v) })
                };
                if object.len() != shape.len() || !shape.iter().all(same) {
                    return None;
                }
            }
        }
    }
    let path: Vec<String> = parent.iter().map(String::as_str).chain([field]).map(str::to_owned).collect();
    let mut found = vec![];
    for (name, deep) in shape? {
        if deep {
            let inner: Vec<&Value> = rows.iter().filter_map(|row| row.get(field)).filter(|v| !v.is_null()).collect();
            let below = leaves(&inner, name, &path)?;
            if below.is_empty() {
                return None;
            }
            found.extend(below);
        } else {
            found.push(path.iter().cloned().chain([name.to_owned()]).collect());
        }
    }
    // An object with nothing but nulls would come back as null.
    let hollow = |row: &&Value| {
        let present = row.get(field).is_some_and(|v| !v.is_null());
        present && !found.is_empty() && found.iter().all(|leaf| lookup(row, leaf).is_some_and(Value::is_null))
    };
    if rows.iter().any(hollow) { None } else { Some(found) }
}

/// The values a field has where it is present. `None` when the first row lacks it.
fn present<'a>(rows: &'a [Value], field: &str) -> Option<Vec<&'a Value>> {
    rows.first()?.get(field).filter(|v| !v.is_null())?;
    Some(rows.iter().filter_map(|row| row.get(field)).filter(|v| !v.is_null()).collect())
}

/// Three or more scalar keys, the same in every row: written once, as `^{a,b,c}`.
fn inline_schema(rows: &[Value], field: &str) -> Option<Vec<String>> {
    let mut schema: Option<Vec<&String>> = None;
    for value in present(rows, field)? {
        let object = value.as_object().filter(|o| !o.values().any(nested))?;
        let keys: Vec<&String> = object.keys().collect();
        if *schema.get_or_insert_with(|| keys.clone()) != keys {
            return None;
        }
    }
    schema.filter(|keys| keys.len() >= 3).map(|keys| keys.into_iter().cloned().collect())
}

/// Lists of flat objects with the same fields in every row: the fields are written once.
fn shared_schema(rows: &[Value], field: &str) -> Option<Vec<String>> {
    let mut schema: Option<Vec<String>> = None;
    for value in present(rows, field)? {
        let list = value.as_array()?;
        let fields = fields_of(list.iter())?;
        let flat = list.iter().filter_map(Value::as_object).all(|o| !o.values().any(nested));
        if !flat || *schema.get_or_insert_with(|| fields.clone()) != fields {
            return None;
        }
    }
    schema
}

struct Column {
    name: String,
    path: Vec<String>,
}

fn columns(rows: &[Value], fields: &[String]) -> Vec<Column> {
    let all: Vec<&Value> = rows.iter().collect();
    let mut columns = vec![];
    for field in fields {
        match leaves(&all, field, &[]).filter(|found| !found.is_empty()) {
            Some(found) => columns.extend(found.into_iter().map(|path| Column { name: key(&path.join(">")), path })),
            None if field.contains('>') => {}
            None => columns.push(Column { name: key(field), path: vec![field.clone()] }),
        }
    }
    columns
}

// ---------------------------------------------------------------- Writer

fn indent(depth: usize) -> String {
    "  ".repeat(depth)
}

struct Writer(String);

impl Writer {
    fn line(&mut self, text: String) {
        self.0.push_str(&text);
        self.0.push('\n');
    }

    fn root(&mut self, value: &Value) {
        match value {
            Value::Array(items) => self.array("## ", items, 0),
            Value::Object(object) => match keyed(object) {
                Some((rows, fields)) => self.table("## ", &rows, &fields, 0, true),
                None => self.object(object, 0),
            },
            other => self.line(format!("={}", scalar(other))),
        }
    }

    fn object(&mut self, object: &Object, depth: usize) {
        let space = indent(depth);
        for (name, value) in object {
            let name = key(name);
            match value {
                Value::Array(items) if !items.is_empty() && !items.iter().any(nested) => {
                    self.line(format!("{space}{name}[{}]: {}", items.len(), joined(items.iter(), ",")));
                }
                Value::Array(items) => self.array(&format!("{space}## {name} "), items, depth),
                Value::Object(inner) => match keyed(inner) {
                    Some((rows, fields)) => self.table(&format!("{space}## {name} "), &rows, &fields, depth, true),
                    None => {
                        self.line(format!("{space}## {name}"));
                        self.object(inner, depth + 1);
                    }
                },
                other => self.line(format!("{space}{name}={}", scalar(other))),
            }
        }
    }

    fn array(&mut self, header: &str, items: &[Value], depth: usize) {
        if items.is_empty() {
            self.line(format!("{header}[0]"));
        } else if !items.iter().any(nested) {
            self.line(format!("{header}[{}]: {}", items.len(), joined(items.iter(), ",")));
        } else if let Some(fields) = fields_of(items.iter()) {
            self.table(header, items, &fields, depth, false);
        } else {
            self.expanded(header, items, depth);
        }
    }

    fn table(&mut self, header: &str, rows: &[Value], fields: &[String], depth: usize, keyed: bool) {
        let columns = columns(rows, fields);
        if columns.is_empty() {
            return self.expanded(header, rows, depth);
        }
        let space = indent(depth);
        let whole = |field: &&String| columns.iter().any(|c| c.path.len() == 1 && c.path[0] == **field);
        let inline: Vec<(&String, Vec<String>)> =
            fields.iter().filter(whole).filter_map(|f| Some((f, inline_schema(rows, f)?))).collect();
        let lists: Vec<(&String, Vec<String>)> =
            fields.iter().filter(|f| whole(f) || f.contains('>')).filter_map(|f| Some((f, shared_schema(rows, f)?))).collect();
        let of = |known: &[(&String, Vec<String>)], field: &str| known.iter().find(|(f, _)| *f == field).map(|(_, s)| s.clone());

        let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
        self.line(format!("{header}[{}{}]{{{}}}", rows.len(), if keyed { ":" } else { "" }, names.join(",")));
        for (index, row) in rows.iter().enumerate() {
            let mut attached: Vec<(&str, &Value)> = vec![];
            let mut cells = vec![];
            for column in &columns {
                cells.push(match lookup(row, &column.path) {
                    None => "~".to_owned(),
                    Some(value) if nested(value) => {
                        let field = column.path[0].as_str();
                        attached.push((field, value));
                        match of(&inline, field).filter(|_| index == 0) {
                            Some(schema) => format!("^{{{}}}", schema.iter().map(|k| key(k)).collect::<Vec<_>>().join(",")),
                            None => "^".into(),
                        }
                    }
                    Some(value) => scalar(value),
                });
            }
            // A name with `>` would read as a path, so it cannot be a column.
            for field in fields.iter().filter(|f| f.contains('>')) {
                attached.extend(row.get(field).map(|value| (field.as_str(), value)));
            }
            let mark = if attached.is_empty() { String::new() } else { format!("@{index} ") };
            self.line(format!("{space}{mark}{}", cells.join("|")));
            for (field, value) in attached {
                if let (Value::Object(object), Some(_)) = (value, of(&inline, field)) {
                    self.line(format!("{space}{}", joined(object.values(), "|")));
                } else {
                    self.attachment(&format!("{space}.{} ", key(field)), value, of(&lists, field).filter(|_| index > 0), depth + 2);
                }
            }
        }
    }

    fn attachment(&mut self, header: &str, value: &Value, schema: Option<Vec<String>>, depth: usize) {
        match value {
            Value::Array(items) => match schema {
                Some(fields) => {
                    self.line(format!("{header}[{}]", items.len()));
                    for item in items {
                        let cell = |f: &String| item.get(f).map_or_else(|| "~".into(), scalar);
                        self.line(format!("{}{}", indent(depth), fields.iter().map(cell).collect::<Vec<String>>().join("|")));
                    }
                }
                None => self.array(header, items, depth),
            },
            Value::Object(object) => match keyed(object) {
                Some((rows, fields)) => self.table(header, &rows, &fields, depth, true),
                None => {
                    self.line(format!("{header}{{}}"));
                    self.object(object, depth);
                }
            },
            other => self.line(format!("{header}={}", scalar(other))),
        }
    }

    fn expanded(&mut self, header: &str, items: &[Value], depth: usize) {
        self.line(format!("{header}[{}]", items.len()));
        for (index, item) in items.iter().enumerate() {
            self.attachment(&format!("{}@{index} ", indent(depth)), item, None, depth + 1);
        }
    }
}

fn encode(value: &Value) -> String {
    let mut writer = Writer("GCF profile=generic\n".into());
    writer.root(value);
    writer.0
}

fn convert(text: &str) -> Result<String, String> {
    if text.len() > MOST_INPUT {
        return Err("The JSON is too large to convert".into());
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    let value: Value = serde_json::from_str(text)
        .map_err(|e| format!("This is not valid JSON (line {}, column {})", e.line(), e.column()))?;
    Ok(encode(&value))
}

// ---------------------------------------------------------------- Command

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    let mut text = None;
    if ui::text(preferences, "inputSource") != "clipboard" {
        shared::hide_window(ctx).await;
        text = shared::selected_text(ctx).await;
    }
    if text.is_none() {
        text = shared::clipboard_text(ctx).await;
    }
    let text = text.ok_or("No JSON found. Copy or select some JSON first.")?;
    let converted = shared::compute(move || convert(&text)).await??;
    if ui::text(preferences, "defaultAction") == "paste" {
        shared::paste(ctx, &converted).await?;
        return Ok(sdk::no_view("Pasted as GCF"));
    }
    ui::copy_text(ctx, &converted, "").await?;
    Ok(sdk::no_view("Copied as GCF"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(json: &str) -> String {
        convert(json).unwrap().strip_prefix("GCF profile=generic\n").unwrap().to_owned()
    }

    #[test]
    fn values_and_sections() {
        assert_eq!(body("null"), "=-\n");
        assert_eq!(body("\"привет 🙂\""), "=привет 🙂\n");
        assert_eq!(body("[1,true,null,\"a,b\"]"), "## [4]: 1,true,-,\"a,b\"\n");
        assert_eq!(body("{}"), "");
        assert_eq!(
            body(r#"{"name":"Ada","a-b":{"x":1},"empty":[],"tags":["a","b"]}"#),
            "name=Ada\n## \"a-b\"\n  x=1\n## empty [0]\ntags[2]: a,b\n"
        );
    }

    #[test]
    fn tables_mark_what_is_missing() {
        assert_eq!(
            body(r#"[{"id":1,"n":"x"},{"id":2,"n":null},{"id":3}]"#),
            "## [3]{id,n}\n1|x\n2|-\n3|~\n"
        );
        assert_eq!(
            body(r#"{"a":{"v":1},"b":{"v":2}}"#),
            "## [2:]{key,v}\na|1\nb|2\n"
        );
        assert_eq!(
            body(r#"[{"p":{"x":1,"y":{"z":2}}},{"p":null}]"#),
            "## [2]{\"p>x\",\"p>y>z\"}\n1|2\n-|-\n"
        );
    }

    #[test]
    fn text_that_looks_like_something_else_is_quoted() {
        for text in ["", "-", "true", "12", "-1.5e3", "007", ".5", "+1", " a", "a ", "#a", "@a", "a|b", "a,b", "a\"b", "x[1]: y", "^{a}", "a\u{a0}b"] {
            assert_eq!(scalar(&Value::from(text)), quoted(text), "{text}");
        }
        for text in ["a b", "1a", "v1.2", "[x]", "it's", "日本語", "null", "http://a.b/c?d=e"] {
            assert_eq!(scalar(&Value::from(text)), text);
        }
    }

    #[test]
    fn numbers_keep_their_value() {
        for (json, wanted) in [
            ("1.0", "1"), ("-0.0", "0"), ("0.1", "0.1"), ("1e-7", "1e-7"), ("1.5e300", "1.5e+300"),
            ("9223372036854775807", "9223372036854775807"), ("0.000001", "0.000001"), ("123456.75", "123456.75"),
        ] {
            assert_eq!(body(json), format!("={wanted}\n"));
        }
    }

    #[test]
    fn broken_input_is_an_error() {
        for bad in ["", "{", "{a:1}", "[1,]", "текст", &"[".repeat(5000)] {
            assert!(convert(bad).is_err());
        }
    }
}
