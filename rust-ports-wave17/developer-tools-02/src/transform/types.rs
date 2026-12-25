//! Declarations that describe a JSON example: TypeScript, Kotlin, Go, GraphQL, BigQuery, JSDoc and
//! JSON Schema. The rows of a list are read together, so a key that some rows lack is optional.
use super::json::{self, quoted, Val};
use crate::shared::rx;

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    /// Nothing but `null` or an empty list was seen.
    Unknown,
    Bool,
    Int,
    /// A whole number that needs more than 32 bits.
    Long,
    Float,
    Time,
    Text,
    List(Box<Item>),
    Map(Vec<Field>),
    /// Values of different kinds.
    Mixed,
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    shape: Shape,
    null: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Field {
    key: String,
    item: Item,
    /// Some rows do not have the key.
    optional: bool,
}

fn read(value: &Val) -> Item {
    let shape = match value {
        Val::Null => return Item { shape: Shape::Unknown, null: true },
        Val::Bool(_) => Shape::Bool,
        Val::Num(number) if number.contains(['.', 'e', 'E']) => Shape::Float,
        Val::Num(number) => match number.parse::<i64>() {
            Ok(n) if i32::try_from(n).is_ok() => Shape::Int,
            Ok(_) => Shape::Long,
            Err(_) => Shape::Float,
        },
        Val::Str(text) if rx!(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$").is_match(text) => Shape::Time,
        Val::Str(_) => Shape::Text,
        Val::List(rows) => {
            let rows = rows.iter().map(read).reduce(merge);
            Shape::List(Box::new(rows.unwrap_or(Item { shape: Shape::Unknown, null: false })))
        }
        Val::Map(rows) => Shape::Map(rows.iter().map(|(key, value)| Field { key: key.clone(), item: read(value), optional: false }).collect()),
    };
    Item { shape, null: false }
}

fn merge(a: Item, b: Item) -> Item {
    use Shape::{Float, Int, List, Long, Map, Mixed, Text, Time, Unknown};
    let null = a.null || b.null;
    let shape = match (a.shape, b.shape) {
        (a, b) if a == b => a,
        (Unknown, known) | (known, Unknown) => known,
        (Int, Long) | (Long, Int) => Long,
        (Int | Long, Float) | (Float, Int | Long) => Float,
        (Text, Time) | (Time, Text) => Text,
        (List(a), List(b)) => List(Box::new(merge(*a, *b))),
        (Map(mut a), Map(b)) => {
            for field in &mut a {
                field.optional |= !b.iter().any(|other| other.key == field.key);
            }
            for field in b {
                match a.iter_mut().find(|known| known.key == field.key) {
                    Some(known) => {
                        let old = std::mem::replace(&mut known.item, Item { shape: Unknown, null: false });
                        known.item = merge(old, field.item);
                        known.optional |= field.optional;
                    }
                    None => a.push(Field { optional: true, ..field }),
                }
            }
            Map(a)
        }
        _ => Mixed,
    };
    Item { shape, null }
}

/// A named object type, found while walking from the outside in.
struct Named {
    name: String,
    fields: Vec<(Field, String)>,
}

type Spell<'a> = &'a dyn Fn(&Shape, &str) -> String;

struct Names<'a> {
    known: Vec<String>,
    found: Vec<Named>,
    /// Writes a type. The text is the name of an object, or the finished type of a list's items.
    spell: Spell<'a>,
}

fn pascal(key: &str) -> String {
    let mut out = String::new();
    for word in key.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()) {
        let mut chars = word.chars();
        out.extend(chars.next().into_iter().flat_map(char::to_uppercase));
        out.push_str(chars.as_str());
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_numeric()) { format!("Field{out}") } else { out }
}

/// The name of one row of a list that is called `name`.
fn singular(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("ies").filter(|stem| stem.len() > 1) {
        return format!("{stem}y");
    }
    match name.strip_suffix('s').filter(|stem| stem.len() > 2 && !stem.ends_with(['s', 'u', 'i'])) {
        Some(stem) => stem.to_owned(),
        None => name.to_owned(),
    }
}

impl Names<'_> {
    fn spelled(&mut self, shape: &Shape, wanted: &str) -> String {
        match shape {
            Shape::List(item) => {
                let inner = self.spelled(&item.shape, &singular(wanted));
                (self.spell)(shape, &inner)
            }
            Shape::Map(fields) => {
                let mut name = wanted.to_owned();
                let mut count = 2;
                while self.known.contains(&name) {
                    name = format!("{wanted}{count}");
                    count += 1;
                }
                self.known.push(name.clone());
                let at = self.found.len();
                self.found.push(Named { name: name.clone(), fields: vec![] });
                let fields = fields.iter().map(|field| (field.clone(), self.spelled(&field.item.shape, &pascal(&field.key)))).collect();
                if let Some(slot) = self.found.get_mut(at) {
                    slot.fields = fields;
                }
                (self.spell)(shape, &name)
            }
            _ => (self.spell)(shape, ""),
        }
    }
}

/// The object types in a text, and the type of the whole.
fn named(input: &str, root: &str, spell: Spell) -> Result<(Vec<Named>, String), String> {
    let shape = read(&json::parse(input)?).shape;
    let mut names = Names { known: vec![], found: vec![], spell };
    let whole = names.spelled(&shape, if matches!(shape, Shape::List(_)) { "RootItem" } else { root });
    Ok((names.found, whole))
}

/// Names of one object that come out equal get a number.
fn unique(name: String, used: &mut Vec<String>) -> String {
    let mut free = name.clone();
    let mut count = 2;
    while used.contains(&free) {
        free = format!("{name}{count}");
        count += 1;
    }
    used.push(free.clone());
    free
}

fn identifier(key: &str) -> bool {
    key.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$') && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

// ---------------------------------------------------------------- TypeScript

pub fn typescript(input: &str, interface: bool) -> Result<String, String> {
    let spell = |shape: &Shape, inner: &str| match shape {
        Shape::Unknown | Shape::Mixed => "any".to_owned(),
        Shape::Bool => "boolean".into(),
        Shape::Int | Shape::Long | Shape::Float => "number".into(),
        Shape::Time | Shape::Text => "string".into(),
        Shape::List(item) if item.null && item.shape != Shape::Unknown && item.shape != Shape::Mixed => format!("({inner} | null)[]"),
        Shape::List(_) => format!("{inner}[]"),
        Shape::Map(_) => inner.to_owned(),
    };
    let (found, whole) = named(input, "Root", &spell)?;
    let mut blocks = vec![];
    if found.first().is_none_or(|first| first.name != "Root") {
        blocks.push(format!("export type Root = {whole};"));
    }
    for object in found {
        let (open, close) = if interface { (format!("export interface {} {{", object.name), "}") } else { (format!("export type {} = {{", object.name), "};") };
        let lines = object.fields.iter().map(|(field, spelled)| {
            let key = if identifier(&field.key) { field.key.clone() } else { quoted(&field.key) };
            let null = if field.item.null && spelled != "any" { " | null" } else { "" };
            format!("  {key}{}: {spelled}{null};\n", if field.optional { "?" } else { "" })
        });
        blocks.push(format!("{open}\n{}{close}", lines.collect::<String>()));
    }
    Ok(blocks.join("\n\n"))
}

// ---------------------------------------------------------------- Kotlin

pub fn kotlin(input: &str) -> Result<String, String> {
    const RESERVED: &[&str] = &[
        "as", "break", "class", "continue", "do", "else", "false", "for", "fun", "if", "in", "interface", "is", "null", "object", "package",
        "return", "super", "this", "throw", "true", "try", "typealias", "typeof", "val", "var", "when", "while",
    ];
    let spell = |shape: &Shape, inner: &str| match shape {
        Shape::Unknown | Shape::Mixed => "Any".to_owned(),
        Shape::Bool => "Boolean".into(),
        Shape::Int => "Int".into(),
        Shape::Long => "Long".into(),
        Shape::Float => "Double".into(),
        Shape::Time | Shape::Text => "String".into(),
        Shape::List(item) => format!("List<{inner}{}>", if item.null { "?" } else { "" }),
        Shape::Map(_) => inner.to_owned(),
    };
    let (found, whole) = named(input, "Root", &spell)?;
    let mut blocks = vec![];
    if found.first().is_none_or(|first| first.name != "Root") {
        blocks.push(format!("typealias Root = {whole}"));
    }
    let mut renamed = false;
    for object in found {
        let mut used = vec![];
        let mut lines = String::new();
        for (field, spelled) in &object.fields {
            let camel = pascal(&field.key);
            let camel = if identifier(&field.key) && !field.key.contains('$') { field.key.clone() } else { camel[..1.min(camel.len())].to_lowercase() + camel.get(1..).unwrap_or_default() };
            let name = unique(camel, &mut used);
            if name != field.key {
                renamed = true;
                lines.push_str(&format!("    @JsonProperty({})\n", quoted(&field.key).replace('$', "\\$")));
            }
            let name = if RESERVED.contains(&name.as_str()) { format!("`{name}`") } else { name };
            let empty = field.optional || field.item.null;
            lines.push_str(&format!("    val {name}: {spelled}{},\n", if empty { "? = null" } else { "" }));
        }
        // A data class needs at least one property.
        blocks.push(if lines.is_empty() { format!("class {}", object.name) } else { format!("data class {}(\n{lines})", object.name) });
    }
    if renamed {
        blocks.insert(0, "import com.fasterxml.jackson.annotation.JsonProperty".into());
    }
    Ok(blocks.join("\n\n"))
}

// ---------------------------------------------------------------- Go

fn go_name(key: &str) -> String {
    const SHORT: &[&str] = &[
        "Acl", "Api", "Ascii", "Cpu", "Css", "Dns", "Guid", "Html", "Http", "Https", "Id", "Ip", "Json", "Ram", "Sql", "Ssh", "Tcp", "Ttl",
        "Udp", "Ui", "Uid", "Uri", "Url", "Utf8", "Uuid", "Vm", "Xml",
    ];
    // Words begin at a capital letter as well: imageUrl is ImageURL.
    let name = rx!(r"[\p{Lu}]?[\p{Ll}\p{N}]+|[\p{Lu}]+|[^\p{Lu}\p{Ll}\p{N}]+")
        .replace_all(&pascal(key), |found: &regex::Captures| if SHORT.contains(&&found[0]) { found[0].to_uppercase() } else { found[0].to_owned() })
        .into_owned();
    // Only a name with a capital is visible outside of its package; scripts without capitals need help.
    if name.starts_with(char::is_uppercase) { name } else { format!("X{name}") }
}

pub fn go_struct(input: &str) -> Result<String, String> {
    let spell = |shape: &Shape, inner: &str| match shape {
        Shape::Unknown | Shape::Mixed => "any".to_owned(),
        Shape::Bool => "bool".into(),
        Shape::Int => "int".into(),
        Shape::Long => "int64".into(),
        Shape::Float => "float64".into(),
        Shape::Time => "time.Time".into(),
        Shape::Text => "string".into(),
        Shape::List(_) => format!("[]{inner}"),
        Shape::Map(_) => inner.to_owned(),
    };
    let (found, whole) = named(input, "AutoGenerated", &spell)?;
    let mut blocks = vec![];
    if found.first().is_none_or(|first| first.name != "AutoGenerated") {
        blocks.push(format!("type AutoGenerated {whole}"));
    }
    for object in found {
        let mut used = vec![];
        let mut rows = vec![];
        for (field, spelled) in &object.fields {
            let nullable = field.item.null && !spelled.starts_with("[]") && spelled != "any";
            let spelled = if nullable { format!("*{spelled}") } else { spelled.clone() };
            // Neither a quote nor a comma can be written in a tag.
            if field.key.contains(['`', '"', '\\', ',', '\n']) {
                return Err(format!("Go cannot name the key {} in a tag", quoted(&field.key)));
            }
            let tag = format!("`json:\"{}{}\"`", field.key, if field.optional { ",omitempty" } else { "" });
            rows.push((unique(go_name(&field.key), &mut used), spelled, tag));
        }
        if rows.is_empty() {
            blocks.push(format!("type {} struct {{\n}}", object.name));
            continue;
        }
        // gofmt lines the columns up.
        let width = |size: fn(&(String, String, String)) -> usize| rows.iter().map(size).max().unwrap_or_default();
        let (first, second) = (width(|row| row.0.chars().count()), width(|row| row.1.chars().count()));
        let lines: String = rows.iter().map(|(name, kind, tag)| format!("\t{name:first$} {kind:second$} {tag}\n")).collect();
        blocks.push(format!("type {} struct {{\n{lines}}}", object.name));
    }
    Ok(blocks.join("\n\n"))
}

pub fn go_bson(input: &str) -> Result<String, String> {
    fn write(value: &Val, depth: usize, out: &mut String) {
        let pad = "\t".repeat(depth + 1);
        match value {
            Val::Null => out.push_str("nil"),
            Val::Bool(flag) => out.push_str(&flag.to_string()),
            Val::Num(number) => out.push_str(number),
            // Go knows the escapes of JSON, except for the ones of half an emoji, which cannot occur.
            Val::Str(text) => out.push_str(&quoted(text)),
            Val::List(rows) if rows.is_empty() => out.push_str("bson.A{}"),
            Val::Map(rows) if rows.is_empty() => out.push_str("bson.M{}"),
            Val::List(rows) => {
                out.push_str("bson.A{\n");
                for row in rows {
                    out.push_str(&pad);
                    write(row, depth + 1, out);
                    out.push_str(",\n");
                }
                out.push_str(&format!("{}}}", "\t".repeat(depth)));
            }
            Val::Map(rows) => {
                out.push_str("bson.M{\n");
                for (key, row) in rows {
                    out.push_str(&format!("{pad}{}: ", quoted(key)));
                    write(row, depth + 1, out);
                    out.push_str(",\n");
                }
                out.push_str(&format!("{}}}", "\t".repeat(depth)));
            }
        }
    }
    let mut out = String::new();
    write(&json::parse(input)?, 0, &mut out);
    Ok(out)
}

// ---------------------------------------------------------------- GraphQL and JSDoc

pub fn graphql(input: &str) -> Result<String, String> {
    let spell = |shape: &Shape, inner: &str| match shape {
        Shape::Bool => "Boolean".to_owned(),
        Shape::Int => "Int".into(),
        // Int has 32 bits in GraphQL.
        Shape::Long | Shape::Float => "Float".into(),
        Shape::Unknown | Shape::Mixed | Shape::Time | Shape::Text => "String".into(),
        Shape::List(_) => format!("[{inner}]"),
        Shape::Map(_) => inner.to_owned(),
    };
    let (found, _) = named(input, "Root", &spell)?;
    if found.is_empty() {
        return Err("A GraphQL type needs an object with fields".into());
    }
    let plain = |name: &str| {
        let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
    };
    let names = rx!(r"[^\[\]]+");
    let mut blocks = vec![];
    for object in found {
        if object.fields.is_empty() {
            return Err(format!("GraphQL has no empty types, but {} is an empty object", object.name));
        }
        let mut used = vec![];
        let lines = object.fields.iter().map(|(field, spelled)| {
            let spelled = names.replace(spelled, |found: &regex::Captures| plain(&found[0])).into_owned();
            format!("  {}: {spelled}\n", unique(plain(&field.key), &mut used))
        });
        let lines: String = lines.collect();
        blocks.push(format!("type {} {{\n{lines}}}", plain(&object.name)));
    }
    Ok(blocks.join("\n\n"))
}

pub fn jsdoc(input: &str) -> Result<String, String> {
    let spell = |shape: &Shape, inner: &str| match shape {
        Shape::Unknown | Shape::Mixed => "*".to_owned(),
        Shape::Bool => "boolean".into(),
        Shape::Int | Shape::Long | Shape::Float => "number".into(),
        Shape::Time | Shape::Text => "string".into(),
        Shape::List(_) => format!("Array<{inner}>"),
        Shape::Map(_) => inner.to_owned(),
    };
    let (found, whole) = named(input, "Root", &spell)?;
    let mut blocks = vec![];
    if found.first().is_none_or(|first| first.name != "Root") {
        blocks.push(format!("/**\n * @typedef {{{whole}}} Root\n */"));
    }
    for object in found {
        let lines = object.fields.iter().map(|(field, spelled)| {
            let key = crate::shared::glimpse(&field.key.replace("*/", "* /"), 200);
            let key = if field.optional { format!("[{key}]") } else { key };
            format!(" * @property {{{}{spelled}}} {key}\n", if field.item.null && spelled != "*" { "?" } else { "" })
        });
        blocks.push(format!("/**\n * @typedef {{Object}} {}\n{} */", object.name, lines.collect::<String>()));
    }
    Ok(blocks.join("\n\n"))
}

// ---------------------------------------------------------------- BigQuery and JSON Schema

fn map(rows: Vec<(&str, Val)>) -> Val {
    Val::Map(rows.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}

fn text(value: &str) -> Val {
    Val::Str(value.to_owned())
}

pub fn bigquery(input: &str) -> Result<String, String> {
    fn columns(fields: &[Field]) -> Result<Val, String> {
        let mut used = vec![];
        let column = |field: &Field| {
            let (mode, shape) = match &field.item.shape {
                Shape::List(item) => ("REPEATED", &item.shape),
                shape => ("NULLABLE", shape),
            };
            // Letters of every language are allowed in a column name.
            let name: String = field.key.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
            let name = if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name };
            let kind = match shape {
                Shape::Bool => "BOOLEAN",
                Shape::Int | Shape::Long => "INTEGER",
                Shape::Float => "FLOAT",
                Shape::Time => "TIMESTAMP",
                Shape::Unknown | Shape::Mixed | Shape::Text => "STRING",
                Shape::Map(_) => "RECORD",
                Shape::List(_) => return Err(format!("BigQuery cannot keep a list of lists, as in {}", quoted(&field.key))),
            };
            // `Id` and `id` are the same column to BigQuery.
            let lower = name.to_lowercase();
            let free = unique(lower.clone(), &mut used);
            let name = name + free.strip_prefix(&lower).unwrap_or_default();
            let mut rows = vec![("name", text(&name)), ("type", text(kind)), ("mode", text(mode))];
            if let Shape::Map(fields) = shape {
                rows.push(("fields", columns(fields)?));
            }
            Ok(map(rows))
        };
        fields.iter().map(column).collect::<Result<_, String>>().map(Val::List)
    }
    let shape = match read(&json::parse(input)?).shape {
        Shape::List(item) => item.shape,
        shape => shape,
    };
    match shape {
        Shape::Map(fields) => columns(&fields).map(|schema| json::to_json(&schema)),
        _ => Err("A table needs an object, or a list of objects".into()),
    }
}

pub fn json_schema(input: &str) -> Result<String, String> {
    fn schema(item: &Item) -> Vec<(&'static str, Val)> {
        let kind = match &item.shape {
            // Anything is allowed where nothing or different kinds were seen.
            Shape::Unknown | Shape::Mixed => return vec![],
            Shape::Bool => "boolean",
            Shape::Int | Shape::Long => "integer",
            Shape::Float => "number",
            Shape::Time | Shape::Text => "string",
            Shape::List(_) => "array",
            Shape::Map(_) => "object",
        };
        let kind = if item.null { Val::List(vec![text(kind), text("null")]) } else { text(kind) };
        let mut rows = vec![("type", kind)];
        match &item.shape {
            Shape::Time => rows.push(("format", text("date-time"))),
            Shape::List(item) => rows.push(("items", map(schema(item)))),
            Shape::Map(fields) => {
                let properties = fields.iter().map(|field| (field.key.clone(), map(schema(&field.item)))).collect();
                let required: Vec<Val> = fields.iter().filter(|field| !field.optional).map(|field| text(&field.key)).collect();
                rows.push(("properties", Val::Map(properties)));
                if !required.is_empty() {
                    rows.push(("required", Val::List(required)));
                }
            }
            _ => {}
        }
        rows
    }
    let mut rows = vec![("$schema", text("http://json-schema.org/draft-07/schema#")), ("title", text("Root"))];
    rows.extend(schema(&read(&json::parse(input)?)));
    Ok(json::to_json(&map(rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: &str = r#"[{"id":1,"tags":["a",null],"at":"2020-01-01T00:00:00Z"},{"id":5000000000,"tags":[],"user-name":null},{"id":1.5,"tags":[],"at":"x","user-name":"й"}]"#;

    #[test]
    fn rows_of_a_list_are_read_together() {
        assert_eq!(
            typescript(ROWS, true).unwrap(),
            "export type Root = RootItem[];\n\nexport interface RootItem {\n  id: number;\n  tags: (string | null)[];\n  at?: string;\n  \"user-name\"?: string | null;\n}"
        );
        assert_eq!(
            kotlin(ROWS).unwrap(),
            "import com.fasterxml.jackson.annotation.JsonProperty\n\ntypealias Root = List<RootItem>\n\ndata class RootItem(\n    val id: Double,\n    val tags: List<String?>,\n    val at: String? = null,\n    @JsonProperty(\"user-name\")\n    val userName: String? = null,\n)"
        );
        assert_eq!(
            go_struct(ROWS).unwrap(),
            "type AutoGenerated []RootItem\n\ntype RootItem struct {\n\tID       float64  `json:\"id\"`\n\tTags     []string `json:\"tags\"`\n\tAt       string   `json:\"at,omitempty\"`\n\tUserName *string  `json:\"user-name,omitempty\"`\n}"
        );
    }

    #[test]
    fn names_never_repeat() {
        let text = r#"{"a":{"item":{"x":1}},"b":{"item":{"y":true}},"a-b":1,"a_b":2,"категория":[{"в":1}],"1":0}"#;
        let ts = typescript(text, false).unwrap();
        assert!(ts.contains("item: Item;") && ts.contains("item: Item2;") && ts.contains("export type Категория = {"), "{ts}");
        let go = go_struct(text).unwrap();
        assert!(go.contains("AB ") && go.contains("AB2 ") && go.contains("Field1 "), "{go}");
        let graph = graphql(text).unwrap();
        assert!(graph.contains("  a_b: Int\n  a_b2: Int\n") && graph.contains("  _1: Int"), "{graph}");
        assert_eq!((go_name("imageUrl"), go_name("user_id"), go_name("html"), go_name("名")), ("ImageURL".into(), "UserID".into(), "HTML".into(), "X名".into()));
        assert_eq!(["Categories", "Users", "Status", "Class", "Is", "News"].map(singular), ["Category", "User", "Status", "Class", "Is", "New"]);
    }

    #[test]
    fn what_cannot_be_described_is_refused() {
        let columns: serde_json::Value = serde_json::from_str(&bigquery(r#"{"Id":1,"id":2,"a b":3,"имя":4,"1x":5}"#).unwrap()).unwrap();
        let names: Vec<&str> = columns.as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
        assert_eq!(names, ["Id", "id2", "a_b", "имя", "_1x"]);
        assert!(bigquery("[1]").is_err() && bigquery(r#"{"a":[[1]]}"#).is_err() && graphql("[1]").is_err() && graphql(r#"{"a":{}}"#).is_err());
        assert!(go_struct("{\"a`\":1}").is_err());
        for work in [kotlin, go_struct, go_bson, graphql, jsdoc, bigquery, json_schema] {
            assert!(work("{").is_err() && work("").is_err());
        }
    }

    #[test]
    fn simple_values_have_a_type_too() {
        assert_eq!(typescript("5", true).unwrap(), "export type Root = number;");
        assert_eq!(kotlin("[null]").unwrap(), "typealias Root = List<Any?>");
        assert_eq!(jsdoc("[]").unwrap(), "/**\n * @typedef {Array<*>} Root\n */");
        assert_eq!(kotlin("{}").unwrap(), "class Root");
    }
}
