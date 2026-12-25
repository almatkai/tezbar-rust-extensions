//! Statements. Names are quoted, values travel beside the text and never inside it.
use super::address::Kind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A piece of a statement. A value is null, a text, or a whole number for MySQL, which would
/// compare a text with a number as floating-point numbers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Sql(String),
    Value(Value),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Text(pub Vec<Part>);

impl Text {
    pub fn of(sql: impl Into<String>) -> Self {
        Self(vec![Part::Sql(sql.into())])
    }

    pub fn sql(&mut self, sql: impl AsRef<str>) -> &mut Self {
        if let Some(Part::Sql(last)) = self.0.last_mut() {
            last.push_str(sql.as_ref());
        } else {
            self.0.push(Part::Sql(sql.as_ref().to_owned()));
        }
        self
    }

    pub fn value(&mut self, value: Value) -> &mut Self {
        self.0.push(Part::Value(value));
        self
    }

    pub fn add(&mut self, other: &Text) -> &mut Self {
        for part in &other.0 {
            match part {
                Part::Sql(sql) => self.sql(sql),
                Part::Value(value) => self.value(value.clone()),
            };
        }
        self
    }

    /// The statement with placeholders, and the values for them.
    pub fn bound(&self, kind: Kind) -> (String, Vec<Value>) {
        let (mut sql, mut values) = (String::new(), vec![]);
        for part in &self.0 {
            match part {
                Part::Sql(text) => sql.push_str(text),
                Part::Value(value) => {
                    values.push(value.clone());
                    match kind {
                        Kind::Postgres => sql.push_str(&format!("${}", values.len())),
                        Kind::Mysql => sql.push('?'),
                    }
                }
            }
        }
        (sql, values)
    }

    /// The statement for people: every value is written where it belongs.
    pub fn shown(&self) -> String {
        self.0
            .iter()
            .map(|part| match part {
                Part::Sql(sql) => sql.clone(),
                Part::Value(Value::Null) => "NULL".into(),
                Part::Value(Value::String(text)) => format!("'{}'", shortened(text, 2000).replace('\'', "''")),
                Part::Value(other) => other.to_string(),
            })
            .collect()
    }
}

/// Text up to a length, and how much is missing.
pub fn shortened(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}… ({} characters in all)", &text[..at], text.chars().count()),
        None => text.to_owned(),
    }
}

pub fn quoted(kind: Kind, name: &str) -> String {
    match kind {
        Kind::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
        Kind::Mysql => format!("`{}`", name.replace('`', "``")),
    }
}

pub fn table(kind: Kind, schema: &str, name: &str) -> String {
    format!("{}.{}", quoted(kind, schema), quoted(kind, name))
}

/// Makes the wildcards of LIKE ordinary characters.
fn literal(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// What kind of values a column holds, as far as searching and editing care.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Text,
    /// Whole numbers.
    Int,
    Number,
    /// Searched by the text the database shows for it: dates, times, ids, yes/no.
    Shown,
    Json,
    Binary,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// The name in the result.
    pub name: String,
    /// Where the value comes from. Empty for a calculated value.
    pub schema: String,
    pub table: String,
    pub origin: String,
    pub kind: String,
    pub type_id: u32,
    pub family: Family,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary: bool,
    /// The database fills it in; it cannot be written.
    pub fixed: bool,
    pub choices: Vec<String>,
}

impl Column {
    pub fn required(&self) -> bool {
        !self.nullable && self.default.is_none()
    }

    /// A value of this column as it is sent to the database.
    pub fn bind(&self, kind: Kind, value: Option<&str>) -> Value {
        let Some(value) = value else { return Value::Null };
        if kind == Kind::Mysql {
            if self.family == Family::Int {
                if let Ok(number) = value.parse::<i64>().map(Value::from).or_else(|_| value.parse::<u64>().map(Value::from)) {
                    return number;
                }
            }
            if self.family == Family::Binary {
                return json!({"hex": value.trim_start_matches("0x")});
            }
        }
        json!(value)
    }
}

/// The condition for a typed text: over one column, or over all that can be searched.
pub fn condition(kind: Kind, columns: &[Column], field: Option<&str>, typed: &str) -> Option<Text> {
    let number = typed.trim().parse::<f64>().is_ok_and(f64::is_finite).then(|| typed.trim());
    let pattern = json!(format!("%{}%", literal(typed)));
    let mut all = Text::default();
    for column in columns.iter().filter(|c| field.is_none_or(|name| c.name == name)) {
        let name = quoted(kind, &column.name);
        let mut one = Text::default();
        match (column.family, kind) {
            (Family::Int | Family::Number, Kind::Postgres) if number.is_some() => {
                // As a numeric, so that 1.5 can be compared with a column of whole numbers.
                one.sql(format!("{name}::numeric = ")).value(json!(number)).sql("::numeric");
            }
            (Family::Int | Family::Number, Kind::Mysql) if number.is_some() => {
                let whole = column.bind(kind, number);
                if whole.is_number() {
                    one.sql(format!("{name} = ")).value(whole);
                } else {
                    one.sql(format!("{name} = CAST(")).value(whole).sql(" AS DECIMAL(65,30))");
                }
            }
            (Family::Text, Kind::Postgres) if column.choices.is_empty() => {
                one.sql(format!("{name} ILIKE ")).value(pattern.clone());
            }
            (Family::Text | Family::Shown, Kind::Postgres) => {
                one.sql(format!("{name}::text ILIKE ")).value(pattern.clone());
            }
            (Family::Text, Kind::Mysql) => {
                one.sql(format!("{name} LIKE ")).value(pattern.clone());
            }
            (Family::Shown, Kind::Mysql) => {
                one.sql(format!("CAST({name} AS CHAR) LIKE ")).value(pattern.clone());
            }
            _ => continue,
        }
        all.sql(if all.0.is_empty() { "WHERE " } else { " OR " }).add(&one);
    }
    (!all.0.is_empty()).then_some(all)
}

/// The condition that columns hold given values, as used by a link to a related table.
pub fn equal(kind: Kind, columns: &[Column], wanted: &[(String, String)]) -> Option<Text> {
    let mut all = Text::default();
    for (name, value) in wanted {
        let column = columns.iter().find(|c| c.name == *name)?;
        all.sql(if all.0.is_empty() { "WHERE " } else { " AND " });
        all.sql(format!("{} = ", quoted(kind, name))).value(column.bind(kind, Some(value)));
    }
    (!all.0.is_empty()).then_some(all)
}

const DATED: [&str; 12] = [
    "created_at", "createdat", "creation_date", "creationdate", "date_created", "datecreated", "timestamp",
    "updated_at", "updatedat", "modified_at", "modifiedat", "modification_date",
];

/// Newest first when the table says when its rows were made; the key keeps the pages apart.
pub fn order(kind: Kind, columns: &[Column], key: &[String]) -> String {
    let dated = columns
        .iter()
        .find(|c| DATED.contains(&c.name.to_lowercase().as_str()) && matches!(c.family, Family::Shown | Family::Int | Family::Number))
        .map(|c| format!("{} DESC", quoted(kind, &c.name)));
    let all: Vec<String> = dated.into_iter().chain(key.iter().map(|name| quoted(kind, name))).collect();
    if all.is_empty() { String::new() } else { format!("ORDER BY {}", all.join(", ")) }
}

/// The text of a query without the semicolon at its end.
pub fn bare(query: &str) -> &str {
    query.trim().trim_end_matches(|c: char| c == ';' || c.is_whitespace())
}

/// A query of the user or of Spiceblow as a source of rows. Inside the brackets only something that
/// returns rows is accepted by the database; the line breaks end a comment.
pub fn subquery(query: &str) -> String {
    format!("SELECT * FROM (\n{}\n) AS subquery", bare(query))
}

/// The most characters of a value that a list keeps.
pub const CELL: usize = 4000;
/// Binary values up to this many bytes are shown, so that they can be used as a key.
pub const BYTES: usize = 64;

/// Turns the rows of `source` into texts. PostgreSQL does that itself, because its driver
/// receives values in a binary form that differs for every type.
pub fn as_texts(kind: Kind, source: &Text, columns: &[Column], limit: Option<usize>) -> Text {
    if kind == Kind::Mysql {
        return source.clone();
    }
    let names: Vec<String> = (0..columns.len()).map(|n| format!("c{n}")).collect();
    let shown: Vec<String> = columns
        .iter()
        .zip(&names)
        .map(|(column, name)| match (column.family, limit) {
            (Family::Binary, _) => format!("CASE WHEN {name} IS NULL THEN NULL WHEN octet_length({name}) <= {BYTES} THEN {name}::text ELSE 'bytes' END"),
            (_, Some(limit)) => format!("left({name}::text, {})", limit + 1),
            _ => format!("{name}::text"),
        })
        .collect();
    let mut all = Text::of(format!("SELECT {} FROM (\n", shown.join(", ")));
    all.add(source).sql(format!("\n) AS page({})", names.join(", ")));
    all
}

#[cfg(test)]
pub fn column(name: &str, family: Family) -> Column {
    Column {
        name: name.into(), schema: "public".into(), table: "people".into(), origin: name.into(), kind: "text".into(), type_id: 25,
        family, nullable: true, default: None, primary: false, fixed: false, choices: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_quoted_and_values_stay_outside() {
        let mut text = Text::of(format!("DELETE FROM {} WHERE ", table(Kind::Postgres, "a\"b", "c.d")));
        text.sql("x = ").value(json!("1'; DROP TABLE x; --")).sql(" AND y = ").value(json!("Ж$1"));
        let (sql, values) = text.bound(Kind::Postgres);
        assert_eq!(sql, "DELETE FROM \"a\"\"b\".\"c.d\" WHERE x = $1 AND y = $2");
        assert_eq!(values, [json!("1'; DROP TABLE x; --"), json!("Ж$1")]);
        assert_eq!(text.bound(Kind::Mysql).0.matches('?').count(), 2);
        assert!(text.shown().ends_with("x = '1''; DROP TABLE x; --' AND y = 'Ж$1'"));
        assert_eq!(quoted(Kind::Mysql, "a`b"), "`a``b`");
        let back: Text = serde_json::from_value(serde_json::to_value(&text).unwrap()).unwrap();
        assert_eq!(back, text);
        assert_eq!(shortened("Привет", 3), "При… (6 characters in all)");
    }

    #[test]
    fn a_search_covers_the_columns_that_fit_the_text() {
        let columns = [column("name", Family::Text), column("age", Family::Int), column("at", Family::Shown), column("data", Family::Json)];
        let (sql, values) = condition(Kind::Postgres, &columns, None, "50%_\\'").unwrap().bound(Kind::Postgres);
        assert_eq!(sql, "WHERE \"name\" ILIKE $1 OR \"at\"::text ILIKE $2");
        assert_eq!(values[0], "%50\\%\\_\\\\'%");
        let (sql, values) = condition(Kind::Postgres, &columns, Some("age"), "42").unwrap().bound(Kind::Postgres);
        assert_eq!((sql.as_str(), values), ("WHERE \"age\"::numeric = $1::numeric", vec![json!("42")]));
        assert!(condition(Kind::Postgres, &columns, Some("age"), "сорок").is_none());
        assert!(condition(Kind::Postgres, &columns, Some("age"), "inf").is_none());
        assert!(condition(Kind::Postgres, &columns, Some("data"), "x").is_none());
        let (sql, values) = condition(Kind::Mysql, &columns, None, "42").unwrap().bound(Kind::Mysql);
        assert_eq!(sql, "WHERE `name` LIKE ? OR `age` = ? OR CAST(`at` AS CHAR) LIKE ?");
        assert_eq!(values[1], json!(42));
        let (sql, _) = condition(Kind::Mysql, &columns, Some("age"), "1.5").unwrap().bound(Kind::Mysql);
        assert_eq!(sql, "WHERE `age` = CAST(? AS DECIMAL(65,30))");
    }

    #[test]
    fn links_and_order() {
        let columns = [column("id", Family::Int), column("Created_At", Family::Shown)];
        let wanted = [("id".to_owned(), "9007199254740993".to_owned())];
        assert_eq!(equal(Kind::Mysql, &columns, &wanted).unwrap().bound(Kind::Mysql).1, [json!(9007199254740993_i64)]);
        assert!(equal(Kind::Mysql, &columns, &[("gone".into(), "1".into())]).is_none());
        assert_eq!(order(Kind::Postgres, &columns, &["id".into()]), "ORDER BY \"Created_At\" DESC, \"id\"");
        assert_eq!(order(Kind::Mysql, &[column("created_at", Family::Text)], &[]), "");
    }

    #[test]
    fn a_query_is_only_a_source_of_rows() {
        assert_eq!(subquery("SELECT 1 -- x ; \n;; "), "SELECT * FROM (\nSELECT 1 -- x\n) AS subquery");
        let columns = [column("a", Family::Text), column("b", Family::Binary)];
        let text = as_texts(Kind::Postgres, &Text::of("SELECT * FROM t"), &columns, Some(10)).shown();
        assert!(text.starts_with("SELECT left(c0::text, 11), CASE WHEN c1 IS NULL") && text.ends_with("AS page(c0, c1)"), "{text}");
        assert_eq!(as_texts(Kind::Mysql, &Text::of("x"), &columns, None).shown(), "x");
    }
}
