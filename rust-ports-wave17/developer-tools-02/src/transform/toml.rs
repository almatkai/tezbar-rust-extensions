//! TOML reader and writer. The syntax is read by the `toml` crate.
use super::json::{quoted, Val};
use toml::Value;

pub fn parse(input: &str) -> Result<Val, String> {
    if input.trim().is_empty() {
        return Err("There is no TOML to read".into());
    }
    let table: toml::Table = input.trim_start_matches('\u{feff}').parse().map_err(|error: toml::de::Error| {
        let line = error.span().and_then(|span| input.get(..span.start)).map(|before| 1 + before.matches('\n').count());
        format!("Invalid TOML{}: {}", line.map(|line| format!(", line {line}")).unwrap_or_default(), error.message().trim())
    })?;
    value(Value::Table(table))
}

fn value(from: Value) -> Result<Val, String> {
    Ok(match from {
        Value::String(text) => Val::Str(text),
        Value::Integer(number) => Val::Num(number.to_string()),
        Value::Float(number) if !number.is_finite() => return Err("This TOML holds inf or nan, which JSON has no number for".into()),
        Value::Float(number) => Val::Num(format!("{number:?}")),
        Value::Boolean(flag) => Val::Bool(flag),
        Value::Datetime(time) => Val::Str(time.to_string()),
        Value::Array(rows) => Val::List(rows.into_iter().map(value).collect::<Result<_, _>>()?),
        Value::Table(rows) => Val::Map(rows.into_iter().map(|(key, row)| Ok((key, value(row)?))).collect::<Result<_, String>>()?),
    })
}

/// JSON strings are TOML strings too, except that TOML escapes one character more.
fn string(text: &str) -> String {
    quoted(text).replace('\u{7f}', "\\u007F")
}

fn key(name: &str) -> String {
    let bare = !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if bare { name.to_owned() } else { string(name) }
}

/// A value on one line.
fn inline(value: &Val) -> Result<String, String> {
    Ok(match value {
        Val::Null => return Err("TOML has no null, but there is one in a list".into()),
        Val::Bool(flag) => flag.to_string(),
        // Whole numbers have 64 bits in TOML.
        Val::Num(number) if !number.contains(['.', 'e', 'E']) && number.parse::<i64>().is_err() => format!("{number}.0"),
        Val::Num(number) => number.clone(),
        Val::Str(text) => string(text),
        Val::List(rows) => format!("[{}]", rows.iter().map(inline).collect::<Result<Vec<_>, _>>()?.join(", ")),
        Val::Map(rows) => {
            let rows = rows.iter().filter(|(_, value)| *value != Val::Null).map(|(name, value)| Ok(format!("{} = {}", key(name), inline(value)?)));
            let rows = rows.collect::<Result<Vec<_>, String>>()?.join(", ");
            if rows.is_empty() { "{}".into() } else { format!("{{ {rows} }}") }
        }
    })
}

/// Whether a value gets a heading of its own.
fn apart(value: &Val) -> bool {
    match value {
        Val::Map(_) => true,
        Val::List(rows) => !rows.is_empty() && rows.iter().all(|row| matches!(row, Val::Map(_))),
        _ => false,
    }
}

fn table(path: &str, heading: Option<String>, rows: &[(String, Val)], out: &mut String) -> Result<(), String> {
    let plain: Vec<_> = rows.iter().filter(|(_, value)| *value != Val::Null && !apart(value)).collect();
    let only_tables = plain.is_empty() && rows.iter().any(|(_, value)| apart(value));
    // The heading of a table that holds nothing but tables goes without saying; one of a list does not.
    if let Some(heading) = heading.filter(|heading| !only_tables || heading.starts_with("[[")) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&heading);
        out.push('\n');
    }
    for (name, value) in plain {
        out.push_str(&format!("{} = {}\n", key(name), inline(value)?));
    }
    for (name, value) in rows {
        let path = if path.is_empty() { key(name) } else { format!("{path}.{}", key(name)) };
        match value {
            Val::Map(rows) => table(&path, Some(format!("[{path}]")), rows, out)?,
            Val::List(list) if apart(value) => {
                for row in list {
                    if let Val::Map(rows) = row {
                        table(&path, Some(format!("[[{path}]]")), rows, out)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn to_toml(value: &Val) -> Result<String, String> {
    let Val::Map(rows) = value else {
        return Err("A TOML file needs an object with keys at the top".into());
    };
    let mut out = String::new();
    table("", None, rows, &mut out)?;
    Ok(out.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::json;

    #[test]
    fn values_survive_both_ways() {
        let text = r#"{"b":1,"t":{"x y":{"z":[1,[2.5,"é\u007f\n"]]},"n":{"m":{}}},"a":[{"k":true,"in":{"q":1}},{}],"mix":[1,{"a":2}],"e":[],"й":-3}"#;
        let value = json::parse(text).unwrap();
        let written = to_toml(&value).unwrap();
        // TOML writes plain values before tables, so only the order may differ.
        let sorted = |value: &Val| serde_json::from_str::<serde_json::Value>(&json::to_json(value)).unwrap();
        assert_eq!(sorted(&parse(&written).unwrap()), sorted(&value), "{written}");
    }

    #[test]
    fn what_toml_cannot_hold_is_named() {
        assert_eq!(to_toml(&json::parse(r#"{"a":null,"b":99999999999999999999}"#).unwrap()).as_deref(), Ok("b = 99999999999999999999.0"));
        assert!(to_toml(&json::parse("[1]").unwrap()).is_err() && to_toml(&json::parse(r#"{"a":[null]}"#).unwrap()).is_err());
        assert!(parse("a = 1\nb = [").unwrap_err().contains("line"));
        assert!(parse("a = inf").is_err() && parse(" ").is_err());
        assert_eq!(json::to_json(&parse("d = 2020-01-02T03:04:05Z\nf = 1.0").unwrap()), "{\n  \"d\": \"2020-01-02T03:04:05Z\",\n  \"f\": 1.0\n}");
    }
}
