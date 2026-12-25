//! What the database says about itself: tables, columns, keys, links between tables, and the
//! columns of a query.
use super::address::{Address, Kind};
use super::db::{self, Cell, Origin, Reader};
use super::sql::{self, Column, Family, Text};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Relation {
    /// The other table refers to this one.
    pub inbound: bool,
    pub name: String,
    pub schema: String,
    pub table: String,
    pub columns: Vec<String>,
    pub foreign: Vec<String>,
}

/// Columns that tell the rows of a table apart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub schema: String,
    pub table: String,
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub columns: Vec<Column>,
    pub relations: Vec<Relation>,
    pub keys: Vec<Key>,
    /// Tables whose storage knows no transactions.
    pub loose: Vec<String>,
}

impl Info {
    pub fn key(&self, schema: &str, table: &str) -> Option<&Key> {
        self.keys.iter().find(|key| key.schema == schema && key.table == table)
    }

    /// The tables that the columns come from, in the order of the columns.
    pub fn tables(&self) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = vec![];
        for column in self.columns.iter().filter(|c| !c.table.is_empty()) {
            let table = (column.schema.clone(), column.table.clone());
            if !all.contains(&table) {
                all.push(table);
            }
        }
        all
    }

    /// The description in the form that Spiceblow's service expects.
    pub fn wire(&self) -> Value {
        let columns: Vec<Value> = self
            .columns
            .iter()
            .map(|c| {
                json!({
                    "columnName": c.name, "schemaName": c.schema, "tableName": c.table, "originalColumnName": c.origin,
                    "type": c.kind, "typeId": c.type_id, "isNullable": c.nullable, "defaultValue": c.default,
                    "isPrimaryKey": c.primary, "enumValues": if c.choices.is_empty() { Value::Null } else { json!(c.choices) },
                })
            })
            .collect();
        let relations: Vec<Value> = self
            .relations
            .iter()
            .map(|r| {
                json!({
                    "direction": if r.inbound { "inbound" } else { "outbound" }, "constraintName": r.name,
                    "foreignSchema": r.schema, "foreignTable": r.table, "columnNames": r.columns, "foreignColumnNames": r.foreign,
                })
            })
            .collect();
        json!({"columns": columns, "relations": relations})
    }
}

fn at(row: &[Cell], index: usize) -> String {
    row.get(index).cloned().flatten().unwrap_or_default()
}

fn yes(row: &[Cell], index: usize) -> bool {
    matches!(at(row, index).as_str(), "true" | "t" | "1" | "YES")
}

/// A statement whose question marks stand for these values.
fn ask(sql: &str, values: &[&str]) -> Text {
    let mut text = Text::default();
    let mut values = values.iter();
    for (index, piece) in sql.split('?').enumerate() {
        if index > 0 {
            text.value(values.next().map_or(Value::Null, |value| json!(value)));
        }
        text.sql(piece);
    }
    text
}

// --- Tables -----------------------------------------------------------------------------------

const TABLES_POSTGRES: &str = "
WITH names AS (
  SELECT table_schema, table_name, string_agg(column_name::text, ' ' ORDER BY ordinal_position) AS columns
  FROM information_schema.columns GROUP BY table_schema, table_name
)
SELECT t.table_schema::text, t.table_name::text, left(n.columns, 2000)
FROM information_schema.tables t
LEFT JOIN names n ON n.table_schema = t.table_schema AND n.table_name = t.table_name
LEFT JOIN pg_catalog.pg_stat_user_tables s ON s.schemaname = t.table_schema AND s.relname = t.table_name
WHERE t.table_schema NOT IN ('pg_catalog', 'information_schema')
ORDER BY CASE WHEN t.table_schema = 'public' THEN 0 ELSE 1 END, t.table_schema,
  GREATEST(s.last_vacuum, s.last_autovacuum, s.last_analyze, s.last_autoanalyze) DESC NULLS LAST, t.table_name
LIMIT 5000";

const TABLES_MYSQL: &str = "
SELECT table_schema, table_name, ''
FROM information_schema.tables
WHERE table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys', '_vt')
ORDER BY table_schema, update_time DESC, table_name
LIMIT 5000";

/// Every table: schema, name and the names of its columns.
pub async fn tables(address: &Address) -> Result<Vec<[String; 3]>, String> {
    let sql = if address.kind == Kind::Postgres { TABLES_POSTGRES } else { TABLES_MYSQL };
    let mut reader = db::quick(address).await?;
    let rows = reader.rows(&Text::of(sql)).await?;
    reader.finish().await;
    Ok(rows.iter().map(|row| [at(row, 0), at(row, 1), at(row, 2)]).collect())
}

// --- One table --------------------------------------------------------------------------------

// `to_jsonb` reads columns of the catalog that older servers do not have.
const COLUMNS_POSTGRES: &str = "
SELECT a.attname::text,
  pg_catalog.format_type(a.atttypid, a.atttypmod),
  (CASE WHEN t.typtype = 'd' THEN t.typbasetype ELSE a.atttypid END)::text,
  a.attnotnull::text,
  pg_catalog.pg_get_expr(d.adbin, d.adrelid),
  COALESCE(to_jsonb(a) ->> 'attgenerated', '') || COALESCE(to_jsonb(a) ->> 'attidentity', ''),
  (SELECT json_agg(e.enumlabel ORDER BY e.enumsortorder)::text FROM pg_catalog.pg_enum e WHERE e.enumtypid = a.atttypid)
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE n.nspname = ? AND c.relname = ? AND a.attnum > 0 AND NOT a.attisdropped
ORDER BY a.attnum";

const KEYS_POSTGRES: &str = "
SELECT i.indexrelid::text, i.indisprimary::text, a.attname::text, a.attnotnull::text
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class c ON c.oid = i.indrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(number, place)
JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.number
WHERE i.indisunique AND i.indisvalid AND i.indpred IS NULL AND i.indexprs IS NULL
  AND k.place <= COALESCE((to_jsonb(i) ->> 'indnkeyatts')::int, i.indnatts)
  AND n.nspname = ? AND c.relname = ?
ORDER BY i.indisprimary DESC, i.indexrelid, k.place";

const RELATIONS_POSTGRES: &str = "
SELECT side.inbound::text, r.oid::text, r.conname::text, n.nspname::text, other.relname::text, mine.attname::text, theirs.attname::text
FROM pg_catalog.pg_constraint r
CROSS JOIN (VALUES (false), (true)) AS side(inbound)
JOIN pg_catalog.pg_class me ON me.oid = CASE WHEN side.inbound THEN r.confrelid ELSE r.conrelid END
JOIN pg_catalog.pg_namespace home ON home.oid = me.relnamespace
JOIN pg_catalog.pg_class other ON other.oid = CASE WHEN side.inbound THEN r.conrelid ELSE r.confrelid END
JOIN pg_catalog.pg_namespace n ON n.oid = other.relnamespace
CROSS JOIN LATERAL unnest(r.conkey, r.confkey) WITH ORDINALITY AS k(own, referred, place)
JOIN pg_catalog.pg_attribute mine ON mine.attrelid = me.oid AND mine.attnum = CASE WHEN side.inbound THEN k.referred ELSE k.own END
JOIN pg_catalog.pg_attribute theirs ON theirs.attrelid = other.oid AND theirs.attnum = CASE WHEN side.inbound THEN k.own ELSE k.referred END
WHERE r.contype = 'f' AND home.nspname = ? AND me.relname = ?
ORDER BY side.inbound, r.oid, k.place";

const COLUMNS_MYSQL: &str = "
SELECT column_name, column_type, data_type, is_nullable, column_default, extra, column_key
FROM information_schema.columns
WHERE table_schema = ? AND table_name = ?
ORDER BY ordinal_position";

const KEYS_MYSQL: &str = "
SELECT index_name, CASE WHEN index_name = 'PRIMARY' THEN 1 ELSE 0 END, column_name, CASE WHEN nullable = 'YES' OR sub_part IS NOT NULL OR column_name IS NULL THEN 0 ELSE 1 END
FROM information_schema.statistics
WHERE non_unique = 0 AND table_schema = ? AND table_name = ?
ORDER BY CASE WHEN index_name = 'PRIMARY' THEN 0 ELSE 1 END, index_name, seq_in_index";

const RELATIONS_MYSQL: &str = "
SELECT 0 AS inbound, constraint_name AS id, constraint_name, referenced_table_schema, referenced_table_name, column_name, referenced_column_name, ordinal_position
FROM information_schema.key_column_usage
WHERE table_schema = ? AND table_name = ? AND referenced_table_name IS NOT NULL
UNION ALL
SELECT 1, CONCAT(table_schema, '.', table_name, '.', constraint_name), constraint_name, table_schema, table_name, referenced_column_name, column_name, ordinal_position
FROM information_schema.key_column_usage
WHERE referenced_table_schema = ? AND referenced_table_name = ?
ORDER BY 1, 2, 8";

const STORAGE_MYSQL: &str = "
SELECT e.transactions
FROM information_schema.tables t JOIN information_schema.engines e ON e.engine = t.engine
WHERE t.table_schema = ? AND t.table_name = ?";

fn postgres_family(type_id: u32, choices: bool) -> Family {
    match type_id {
        // text, varchar, char(n), name
        25 | 1043 | 1042 | 19 => Family::Text,
        _ if choices => Family::Text,
        // int8, int2, int4
        20 | 21 | 23 => Family::Int,
        // float4, float8, numeric
        700 | 701 | 1700 => Family::Number,
        // bool, "char", date, time, timestamp, timestamptz, interval, timetz, uuid
        16 | 18 | 1082 | 1083 | 1114 | 1184 | 1186 | 1266 | 2950 => Family::Shown,
        114 | 3802 => Family::Json,
        17 => Family::Binary,
        _ => Family::Other,
    }
}

fn mysql_family(type_id: u32, binary: bool) -> Family {
    match type_id {
        _ if binary => Family::Binary,
        // tinyint, smallint, int, bigint, mediumint, year
        1 | 2 | 3 | 8 | 9 | 13 => Family::Int,
        // decimal, float, double
        0 | 4 | 5 | 246 => Family::Number,
        // timestamp, date, time, datetime
        7 | 10 | 11 | 12 | 14 => Family::Shown,
        245 => Family::Json,
        // varchar, enum, set, text, varchar, char
        15 | 247 | 248 | 249..=254 => Family::Text,
        // bit, vector, geometry
        16 | 242 | 255 => Family::Binary,
        _ => Family::Other,
    }
}

/// The number of a MySQL type, from its name.
fn mysql_type(name: &str) -> (u32, bool) {
    let id = match name {
        "tinyint" => 1,
        "smallint" => 2,
        "int" | "integer" => 3,
        "float" => 4,
        "double" => 5,
        "timestamp" => 7,
        "bigint" => 8,
        "mediumint" => 9,
        "date" => 10,
        "time" => 11,
        "datetime" => 12,
        "year" => 13,
        "varchar" | "varbinary" => 15,
        "bit" => 16,
        "vector" => 242,
        "json" => 245,
        "decimal" | "numeric" => 246,
        "enum" => 247,
        "set" => 248,
        "tinytext" | "tinyblob" => 249,
        "mediumtext" | "mediumblob" => 250,
        "longtext" | "longblob" => 251,
        "text" | "blob" => 252,
        "char" | "binary" => 254,
        _ => 255,
    };
    (id, name.contains("blob") || name.contains("binary") || matches!(id, 16 | 242 | 255))
}

/// The name of a type that a MySQL query returns.
fn mysql_name(type_id: u32, binary: bool) -> &'static str {
    match type_id {
        1 => "tinyint",
        2 => "smallint",
        3 => "int",
        4 => "float",
        5 => "double",
        7 => "timestamp",
        8 => "bigint",
        9 => "mediumint",
        10 | 14 => "date",
        11 => "time",
        12 => "datetime",
        13 => "year",
        0 | 246 => "decimal",
        245 => "json",
        247 => "enum",
        248 => "set",
        249..=252 if binary => "blob",
        249..=252 => "text",
        15 | 253 if binary => "varbinary",
        15 | 253 => "varchar",
        254 if binary => "binary",
        254 => "char",
        _ => "value",
    }
}

/// The choices in `enum('a','it''s')`.
fn choices(kind: &str) -> Vec<String> {
    let Some(inside) = kind.strip_prefix("enum(").and_then(|rest| rest.strip_suffix(')')) else { return vec![] };
    let (mut all, mut word, mut open) = (vec![], String::new(), false);
    let mut chars = inside.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if open && chars.peek() == Some(&'\'') => {
                chars.next();
                word.push('\'');
            }
            '\'' if open => {
                open = false;
                all.push(std::mem::take(&mut word));
            }
            '\'' => open = true,
            c if open => word.push(c),
            _ => {}
        }
    }
    all
}

/// Rows of one index or link follow each other. The first usable key wins; the primary key is first.
fn first_key(rows: &[Vec<Cell>]) -> (Vec<String>, Vec<String>) {
    let (mut primary, mut best) = (vec![], vec![]);
    for group in rows.chunk_by(|a, b| a.first() == b.first()) {
        let names: Vec<String> = group.iter().map(|row| at(row, 2)).collect();
        if group.iter().all(|row| yes(row, 1)) {
            primary.clone_from(&names);
        }
        if best.is_empty() && group.iter().all(|row| yes(row, 3)) {
            best = names;
        }
    }
    (primary, best)
}

fn relations(rows: &[Vec<Cell>]) -> Vec<Relation> {
    rows.chunk_by(|a, b| a.get(..2) == b.get(..2))
        .filter_map(|group| {
            let row = group.first()?;
            Some(Relation {
                inbound: yes(row, 0),
                name: at(row, 2),
                schema: at(row, 3),
                table: at(row, 4),
                columns: group.iter().map(|row| at(row, 5)).collect(),
                foreign: group.iter().map(|row| at(row, 6)).collect(),
            })
        })
        .collect()
}

async fn describe(reader: &mut Reader<'_>, kind: Kind, schema: &str, table: &str) -> Result<Info, String> {
    let named = [schema, table];
    let mut info = Info::default();
    let rows = match kind {
        Kind::Postgres => reader.rows(&ask(COLUMNS_POSTGRES, &named)).await?,
        Kind::Mysql => reader.rows(&ask(COLUMNS_MYSQL, &named)).await?,
    };
    let keys = reader.rows(&ask(if kind == Kind::Postgres { KEYS_POSTGRES } else { KEYS_MYSQL }, &named)).await?;
    let (primary, key) = first_key(&keys);
    for row in &rows {
        let name = at(row, 0);
        let mut column = Column {
            name: name.clone(),
            schema: schema.to_owned(),
            table: table.to_owned(),
            origin: name.clone(),
            kind: at(row, 1),
            type_id: 0,
            family: Family::Other,
            nullable: true,
            default: row.get(4).cloned().flatten(),
            primary: primary.contains(&name),
            fixed: false,
            choices: vec![],
        };
        if kind == Kind::Postgres {
            column.choices = row.get(6).cloned().flatten().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
            column.type_id = at(row, 2).parse().unwrap_or(0);
            column.family = postgres_family(column.type_id, !column.choices.is_empty());
            column.nullable = !yes(row, 3);
            // s and v: calculated. a: numbered by the server only, d: numbered unless given.
            let made = at(row, 5);
            column.fixed = made.contains(['s', 'v', 'a']);
            if made.contains(['a', 'd']) && column.default.is_none() {
                column.default = Some("next number".into());
            }
        } else {
            let (type_id, binary) = mysql_type(&at(row, 2).to_lowercase());
            (column.type_id, column.family) = (type_id, mysql_family(type_id, binary));
            column.nullable = yes(row, 3);
            column.choices = choices(&column.kind);
            let extra = at(row, 5).to_uppercase();
            column.fixed = extra.contains("VIRTUAL GENERATED") || extra.contains("STORED GENERATED");
            if extra.contains("AUTO_INCREMENT") {
                column.default = Some("next number".into());
            }
        }
        info.columns.push(column);
    }
    if info.columns.is_empty() {
        return Err(format!("“{schema}.{table}” does not exist, has no columns, or this user may not see it."));
    }
    if !key.is_empty() {
        info.keys.push(Key { schema: schema.to_owned(), table: table.to_owned(), columns: key });
    }
    let found = match kind {
        Kind::Postgres => reader.rows(&ask(RELATIONS_POSTGRES, &named)).await?,
        Kind::Mysql => reader.rows(&ask(RELATIONS_MYSQL, &[schema, table, schema, table])).await?,
    };
    info.relations = relations(&found);
    if kind == Kind::Mysql {
        let storage = reader.rows(&ask(STORAGE_MYSQL, &named)).await?;
        if storage.first().is_some_and(|row| at(row, 0) == "NO") {
            info.loose.push(format!("{schema}.{table}"));
        }
    }
    Ok(info)
}

pub async fn table(address: &Address, schema: &str, table: &str) -> Result<Info, String> {
    let mut reader = db::quick(address).await?;
    let info = describe(&mut reader, address.kind, schema, table).await?;
    reader.finish().await;
    Ok(info)
}

// --- Queries ----------------------------------------------------------------------------------

const ORIGINS_POSTGRES: &str = "
SELECT c.oid::text, a.attnum::text, n.nspname::text, c.relname::text, a.attname::text
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE a.attrelid = ANY (?::oid[]) AND a.attnum > 0";

fn from_query(kind: Kind, origin: &Origin) -> Column {
    let family = match kind {
        Kind::Postgres => postgres_family(origin.type_id, false),
        Kind::Mysql => mysql_family(origin.type_id, origin.binary),
    };
    let word = if kind == Kind::Postgres { origin.type_name.as_str() } else { mysql_name(origin.type_id, origin.binary) };
    Column {
        name: origin.name.clone(),
        schema: String::new(),
        table: String::new(),
        origin: String::new(),
        kind: word.to_owned(),
        type_id: origin.type_id,
        family,
        nullable: true,
        default: None,
        primary: false,
        fixed: false,
        choices: vec![],
    }
}

/// Tries a query for real, read-only and for a few rows, and finds out what its columns are.
pub async fn query(address: &Address, query: &str) -> Result<Info, String> {
    let kind = address.kind;
    if sql::bare(query).is_empty() {
        return Err("The query is empty.".into());
    }
    let mut reader = db::quick(address).await?;
    // MySQL forgets where a column comes from inside brackets.
    let origins = reader.columns(&if kind == Kind::Postgres { sql::subquery(query) } else { sql::bare(query).to_owned() }).await?;
    if origins.is_empty() {
        return Err("The query returns no columns. Only queries that read rows are accepted.".into());
    }
    let mut info = Info { columns: origins.iter().map(|origin| from_query(kind, origin)).collect(), ..Info::default() };
    reader.rows(&sql::as_texts(kind, &Text::of(format!("{}\nLIMIT 5", sql::subquery(query))), &info.columns, Some(sql::CELL))).await?;

    let mut names: Vec<Option<(String, String, String)>> = origins.iter().map(|origin| origin.names.clone()).collect();
    if kind == Kind::Postgres {
        let mut tables: Vec<String> = origins.iter().filter_map(|origin| Some(origin.numbers?.0.to_string())).collect();
        tables.sort();
        tables.dedup();
        if !tables.is_empty() {
            let known = reader.rows(&ask(ORIGINS_POSTGRES, &[&format!("{{{}}}", tables.join(","))])).await?;
            for (origin, name) in origins.iter().zip(&mut names) {
                let Some((table, column)) = origin.numbers else { continue };
                let row = known.iter().find(|row| at(row, 0) == table.to_string() && at(row, 1) == column.to_string());
                *name = row.map(|row| (at(row, 2), at(row, 3), at(row, 4)));
            }
        }
    }
    for (column, name) in info.columns.iter_mut().zip(names) {
        if let Some((schema, table, origin)) = name {
            (column.schema, column.table, column.origin) = (schema, table, origin);
        }
    }
    // What is known about the tables themselves makes editing safe: keys, choices, defaults.
    for (schema, table) in info.tables().into_iter().take(20) {
        let Ok(known) = describe(&mut reader, kind, &schema, &table).await else {
            // MySQL also names a view or a temporary table here. Its values cannot be changed.
            for column in info.columns.iter_mut().filter(|c| c.schema == schema && c.table == table) {
                (column.schema, column.table, column.origin) = Default::default();
            }
            continue;
        };
        for column in info.columns.iter_mut().filter(|c| c.schema == schema && c.table == table) {
            if let Some(real) = known.columns.iter().find(|real| real.origin == column.origin) {
                *column = Column { name: column.name.clone(), ..real.clone() };
            }
        }
        info.keys.extend(known.keys);
        info.loose.extend(known.loose);
    }
    reader.finish().await;
    Ok(info)
}

/// The column that names a row best: the first that is a key, a text or a whole number.
pub fn best(columns: &[Column]) -> usize {
    columns.iter().position(|c| c.primary || matches!(c.family, Family::Text | Family::Int) || c.kind == "uuid").unwrap_or(0)
}

// --- Definitions for the service --------------------------------------------------------------

const DEFINITIONS_POSTGRES: &str = "
SELECT c.table_schema::text, c.table_name::text, c.column_name::text, c.data_type::text, c.character_maximum_length::text, c.is_nullable::text, c.column_default::text
FROM information_schema.columns c
JOIN information_schema.tables t ON t.table_schema = c.table_schema AND t.table_name = c.table_name
WHERE t.table_type = 'BASE TABLE' AND c.table_schema = ?
ORDER BY c.table_name, c.ordinal_position";

const DEFINITIONS_MYSQL: &str = "
SELECT c.table_schema,c.table_name, c.column_name, c.data_type, c.character_maximum_length, c.is_nullable, c.column_default
FROM information_schema.columns c
JOIN information_schema.tables t ON t.table_schema = c.table_schema AND t.table_name = c.table_name
WHERE t.table_type = 'BASE TABLE' AND c.table_schema = ?
ORDER BY c.table_name, c.ordinal_position";

const REFERENCES_POSTGRES: &str = "
SELECT n.nspname::text, me.relname::text, mine.attname::text, home.nspname::text, other.relname::text, theirs.attname::text
FROM pg_catalog.pg_constraint r
JOIN pg_catalog.pg_class me ON me.oid = r.conrelid
JOIN pg_catalog.pg_namespace n ON n.oid = me.relnamespace
JOIN pg_catalog.pg_class other ON other.oid = r.confrelid
JOIN pg_catalog.pg_namespace home ON home.oid = other.relnamespace
CROSS JOIN LATERAL unnest(r.conkey, r.confkey) WITH ORDINALITY AS k(own, referred, place)
JOIN pg_catalog.pg_attribute mine ON mine.attrelid = me.oid AND mine.attnum = k.own
JOIN pg_catalog.pg_attribute theirs ON theirs.attrelid = other.oid AND theirs.attnum = k.referred
WHERE r.contype = 'f' AND n.nspname = ?
ORDER BY me.relname, r.oid, k.place";

const REFERENCES_MYSQL: &str = "
SELECT table_schema, table_name, column_name, referenced_table_schema, referenced_table_name, referenced_column_name
FROM information_schema.key_column_usage
WHERE referenced_table_name IS NOT NULL AND table_schema = ?
ORDER BY table_name, constraint_name, ordinal_position";

/// The most text that is sent to the service. Whole tables are left out beyond it.
const DEFINITIONS_LIMIT: usize = 300_000;

fn definitions(kind: Kind, columns: &[Vec<Cell>], links: &[Vec<Cell>]) -> String {
    let quoted = |name: String| sql::quoted(kind, &name);
    let mut all = String::new();
    for group in columns.chunk_by(|a, b| a.get(..2) == b.get(..2)) {
        let Some(first) = group.first() else { continue };
        let mut lines: Vec<String> = group
            .iter()
            .map(|row| {
                let mut line = format!("  {} {}", quoted(at(row, 2)), at(row, 3));
                if let Some(Some(length)) = row.get(4) {
                    line += &format!("({length})");
                }
                if at(row, 5) == "NO" {
                    line += " NOT NULL";
                }
                if let Some(Some(default)) = row.get(6) {
                    line += &format!(" DEFAULT {default}");
                }
                line
            })
            .collect();
        lines.extend(links.iter().filter(|link| link.get(..2) == first.get(..2)).map(|link| {
            format!("  FOREIGN KEY ({}) REFERENCES {}.{}({})", quoted(at(link, 2)), quoted(at(link, 3)), quoted(at(link, 4)), quoted(at(link, 5)))
        }));
        let one = format!("CREATE TABLE {}.{} (\n{}\n);", quoted(at(first, 0)), quoted(at(first, 1)), lines.join(",\n"));
        if all.len() + one.len() > DEFINITIONS_LIMIT {
            break;
        }
        if !all.is_empty() {
            all.push_str("\n\n");
        }
        all.push_str(&one);
    }
    all
}

/// The tables of some schemas as CREATE TABLE statements, or only those named in `only`.
pub async fn definition(address: &Address, schemas: &[String], only: &[String]) -> Result<String, String> {
    let kind = address.kind;
    let mut reader = db::quick(address).await?;
    let (mut columns, mut links) = (vec![], vec![]);
    let (tables, references) = match kind {
        Kind::Postgres => (DEFINITIONS_POSTGRES, REFERENCES_POSTGRES),
        Kind::Mysql => (DEFINITIONS_MYSQL, REFERENCES_MYSQL),
    };
    for schema in schemas {
        columns.extend(reader.rows(&ask(tables, &[schema])).await?);
        links.extend(reader.rows(&ask(references, &[schema])).await?);
    }
    reader.finish().await;
    if !only.is_empty() {
        columns.retain(|row| only.contains(&at(row, 1)));
    }
    Ok(definitions(kind, &columns, &links))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<Cell> {
        cells.iter().map(|cell| (*cell != "-").then(|| (*cell).to_owned())).collect()
    }

    #[test]
    fn a_key_needs_columns_that_are_never_empty() {
        let rows = [row(&["7", "false", "email", "false"]), row(&["8", "false", "org", "true"]), row(&["8", "false", "nick", "true"])];
        assert_eq!(first_key(&rows), (vec![], vec!["org".to_owned(), "nick".to_owned()]));
        let rows = [row(&["1", "true", "a", "true"]), row(&["1", "true", "b", "true"]), row(&["2", "false", "c", "true"])];
        assert_eq!(first_key(&rows).1, ["a", "b"]);
        assert_eq!(first_key(&rows[..2]).0, ["a", "b"]);
        assert_eq!(first_key(&[row(&["7", "false", "email", "false"])]).1, Vec::<String>::new());
    }

    #[test]
    fn links_keep_their_columns_in_pairs() {
        let rows = [
            row(&["false", "1", "fk", "public", "orders", "org", "org"]),
            row(&["false", "1", "fk", "public", "orders", "number", "id"]),
            row(&["true", "1", "fk", "public", "lines", "id", "parent"]),
        ];
        let all = relations(&rows);
        assert_eq!((all.len(), all[0].columns.join(","), all[0].foreign.join(",")), (2, "org,number".into(), "org,id".into()));
        assert!(all[1].inbound && all[1].table == "lines");
    }

    #[test]
    fn types_and_choices() {
        assert_eq!(choices("enum('a','it''s','б,в)')"), ["a", "it's", "б,в)"]);
        assert!(choices("varchar(3)").is_empty() && choices("enum(").is_empty());
        for (name, family) in [("int", Family::Int), ("varchar", Family::Text), ("varbinary", Family::Binary), ("longtext", Family::Text), ("blob", Family::Binary), ("json", Family::Json), ("datetime", Family::Shown), ("decimal", Family::Number), ("geometry", Family::Binary)] {
            let (id, binary) = mysql_type(name);
            assert_eq!(mysql_family(id, binary), family, "{name}");
        }
        assert_eq!((postgres_family(23, false), postgres_family(99_999, true), postgres_family(1009, false)), (Family::Int, Family::Text, Family::Other));
        assert_eq!((mysql_name(253, false), mysql_name(254, true)), ("varchar", "binary"));
    }

    #[test]
    fn definitions_read_like_sql() {
        let columns = [
            row(&["public", "users", "id", "integer", "-", "NO", "nextval('s')"]),
            row(&["public", "users", "имя", "character varying", "20", "YES", "-"]),
            row(&["public", "teams", "id", "integer", "-", "NO", "-"]),
        ];
        let links = [row(&["public", "users", "team", "public", "teams", "id"])];
        let text = definitions(Kind::Postgres, &columns, &links);
        assert!(text.contains("CREATE TABLE \"public\".\"users\" (\n  \"id\" integer NOT NULL DEFAULT nextval('s'),\n  \"имя\" character varying(20),\n  FOREIGN KEY (\"team\") REFERENCES \"public\".\"teams\"(\"id\")\n);"), "{text}");
        assert_eq!(text.matches("CREATE TABLE").count(), 2);
        assert_eq!(definitions(Kind::Postgres, &[], &[]), "");
    }

    #[test]
    fn a_question_mark_becomes_a_value() {
        let (sql, values) = ask("a = ? AND b = ?", &["x", "y"]).bound(Kind::Postgres);
        assert_eq!((sql.as_str(), values), ("a = $1 AND b = $2", vec![json!("x"), json!("y")]));
    }
}
