//! Turns what the user did to a row into statements. A row is found by the key of its table and by
//! nothing else; without a key there is no statement.
use super::address::Kind;
use super::catalog::Info;
use super::db::{Cell, Check, Statement};
use super::sql::{self, Column, Family, Text};
use serde::{Deserialize, Serialize};

/// A row as the list holds it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// Columns whose value is longer than what is kept here.
    #[serde(default)]
    pub cut: Vec<usize>,
    #[serde(default)]
    pub mark: bool,
}

impl Row {
    pub fn new(cells: Vec<Cell>, limit: usize) -> Self {
        let mut row = Self { cells, ..Self::default() };
        for (index, text) in row.cells.iter_mut().enumerate() {
            if let Some((at, _)) = text.as_deref().and_then(|text| text.char_indices().nth(limit)) {
                if let Some(text) = text {
                    text.truncate(at);
                }
                row.cut.push(index);
            }
        }
        row
    }

    pub fn cell(&self, index: usize) -> Option<&str> {
        self.cells.get(index)?.as_deref()
    }
}

pub struct Target<'a> {
    pub kind: Kind,
    pub info: &'a Info,
    pub row: &'a Row,
}

fn shown(value: &Cell) -> String {
    let mut text = Text::default();
    text.value(value.as_deref().map_or(serde_json::Value::Null, Into::into));
    text.shown()
}

/// Statements work only where they can be taken back when one of them fails.
fn editable(info: &Info, schema: &str, table: &str) -> Result<(), String> {
    if info.loose.contains(&format!("{schema}.{table}")) {
        return Err(format!("“{schema}.{table}” is stored in a format without transactions, so a failed change could not be taken back. Tezbar does not change such tables."));
    }
    Ok(())
}

impl Target<'_> {
    fn columns<'b>(&'b self, schema: &'b str, table: &'b str) -> impl Iterator<Item = (usize, &'b Column)> + 'b {
        self.info.columns.iter().enumerate().filter(move |(_, c)| !c.table.is_empty() && c.schema == schema && c.table == table)
    }

    /// The condition that finds this row in one table.
    fn condition(&self, schema: &str, table: &str) -> Result<Text, String> {
        let key = self.info.key(schema, table).ok_or_else(|| {
            format!("“{schema}.{table}” has no primary key and no other unique columns that are always filled in, so this row cannot be told apart from the others. Tezbar does not change such tables.")
        })?;
        let mut text = Text::of("WHERE ");
        for (index, name) in key.columns.iter().enumerate() {
            let mut found = self.columns(schema, table).filter(|(_, c)| c.origin == *name);
            let (Some((at, column)), None) = (found.next(), found.next()) else {
                return Err(format!("The query has to return the column “{name}” of “{schema}.{table}” exactly once. Without it the row cannot be told apart from the others."));
            };
            let value = self.row.cell(at).filter(|value| !self.row.cut.contains(&at) && !(column.family == Family::Binary && *value == "bytes"));
            let value = value.ok_or_else(|| format!("The key column “{name}” of “{schema}.{table}” has no usable value in this row, so it cannot be changed."))?;
            if index > 0 {
                text.sql("\n  AND ");
            }
            text.sql(format!("{} = ", sql::quoted(self.kind, name))).value(column.bind(self.kind, Some(value)));
        }
        Ok(text)
    }

    /// The row as it was shown, to be compared before anything is changed.
    fn check(&self, schema: &str, table: &str, condition: &Text) -> Check {
        let (mut columns, mut expect) = (vec![], vec![]);
        for (at, column) in self.columns(schema, table) {
            let value = self.row.cell(at);
            if !self.row.cut.contains(&at) && !(column.family == Family::Binary && value == Some("bytes")) {
                columns.push(column.clone());
                expect.push(value.map(str::to_owned));
            }
        }
        let names: Vec<String> = columns.iter().map(|c| sql::quoted(self.kind, &c.origin)).collect();
        let mut source = Text::of(format!("SELECT {} FROM {} ", names.join(", "), sql::table(self.kind, schema, table)));
        source.add(condition);
        Check { select: sql::as_texts(self.kind, &source, &columns, None), expect }
    }

    pub fn delete(&self, schema: &str, table: &str) -> Result<Statement, String> {
        editable(self.info, schema, table)?;
        let condition = self.condition(schema, table)?;
        let mut text = Text::of(format!("DELETE FROM {}\n", sql::table(self.kind, schema, table)));
        text.add(&condition);
        let about: Vec<String> = self.columns(schema, table).map(|(at, c)| format!("{}: {}", c.origin, shown(&self.row.cells.get(at).cloned().flatten()))).collect();
        Ok(Statement { text, check: Some(self.check(schema, table, &condition)), about: about.join("\n") })
    }

    /// Deletes the row from every table it comes from.
    pub fn delete_all(&self) -> Result<Vec<Statement>, String> {
        let mut all = vec![];
        for (schema, table) in self.info.tables() {
            // A joined table without a match has nothing to delete.
            if self.columns(&schema, &table).any(|(at, _)| self.row.cell(at).is_some()) {
                all.push(self.delete(&schema, &table)?);
            }
        }
        if all.is_empty() {
            return Err("These values are calculated and belong to no row that could be deleted.".into());
        }
        Ok(all)
    }

    /// One statement for every table that a changed column belongs to.
    pub fn update(&self, changes: &[(usize, Cell)]) -> Result<Vec<Statement>, String> {
        let mut all = vec![];
        for (schema, table) in self.info.tables() {
            let mine: Vec<(usize, &Column, &Cell)> = self
                .columns(&schema, &table)
                .filter_map(|(at, column)| Some((at, column, &changes.iter().find(|(index, _)| *index == at)?.1)))
                .collect();
            if mine.is_empty() {
                continue;
            }
            editable(self.info, &schema, &table)?;
            let condition = self.condition(&schema, &table)?;
            let mut text = Text::of(format!("UPDATE {}\nSET ", sql::table(self.kind, &schema, &table)));
            let mut about = vec![];
            for (index, (at, column, value)) in mine.iter().enumerate() {
                if index > 0 {
                    text.sql(",\n    ");
                }
                text.sql(format!("{} = ", sql::quoted(self.kind, &column.origin))).value(column.bind(self.kind, value.as_deref()));
                about.push(format!("{}: {} → {}", column.origin, shown(&self.row.cells.get(*at).cloned().flatten()), shown(value)));
            }
            text.sql("\n").add(&condition);
            all.push(Statement { text, check: Some(self.check(&schema, &table, &condition)), about: about.join("\n") });
        }
        Ok(all)
    }

    /// The whole value of a column that was cut for the list, when the row can be found again.
    pub fn whole(&self, index: usize, limit: usize) -> Option<Text> {
        let column = self.info.columns.get(index).filter(|c| !c.table.is_empty())?;
        let condition = self.condition(&column.schema, &column.table).ok()?;
        let mut source = Text::of(format!("SELECT {} FROM {} ", sql::quoted(self.kind, &column.origin), sql::table(self.kind, &column.schema, &column.table)));
        source.add(&condition);
        Some(sql::as_texts(self.kind, &source, std::slice::from_ref(column), Some(limit)))
    }
}

pub fn insert(kind: Kind, info: &Info, values: &[(usize, Cell)]) -> Result<Vec<Statement>, String> {
    let mut all = vec![];
    for (schema, table) in info.tables() {
        let mine: Vec<(&Column, &Cell)> = values
            .iter()
            .filter_map(|(at, value)| Some((info.columns.get(*at).filter(|c| c.schema == schema && c.table == table)?, value)))
            .collect();
        if mine.is_empty() {
            continue;
        }
        editable(info, &schema, &table)?;
        let names: Vec<String> = mine.iter().map(|(c, _)| sql::quoted(kind, &c.origin)).collect();
        let mut text = Text::of(format!("INSERT INTO {} ({})\nVALUES (", sql::table(kind, &schema, &table), names.join(", ")));
        for (index, (column, value)) in mine.iter().enumerate() {
            if index > 0 {
                text.sql(", ");
            }
            text.value(column.bind(kind, value.as_deref()));
        }
        text.sql(")");
        all.push(Statement { text, check: None, about: String::new() });
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spiceblow_database::catalog::Key;

    fn people() -> Info {
        let mut id = sql::column("id", Family::Int);
        (id.primary, id.nullable) = (true, false);
        Info {
            columns: vec![id, sql::column("name", Family::Text), sql::column("photo", Family::Binary)],
            keys: vec![Key { schema: "public".into(), table: "people".into(), columns: vec!["id".into()] }],
            ..Info::default()
        }
    }

    fn row(cells: &[Option<&str>]) -> Row {
        Row { cells: cells.iter().map(|cell| cell.map(str::to_owned)).collect(), ..Row::default() }
    }

    #[test]
    fn a_change_names_the_row_by_its_key_and_compares_what_was_shown() {
        let (info, row) = (people(), row(&[Some("7"), Some("Аня"), Some("bytes")]));
        let target = Target { kind: Kind::Postgres, info: &info, row: &row };
        let update = target.update(&[(1, Some("O'Neil".into()))]).unwrap();
        assert_eq!(update.len(), 1);
        assert_eq!(update[0].text.shown(), "UPDATE \"public\".\"people\"\nSET \"name\" = 'O''Neil'\nWHERE \"id\" = '7'");
        assert_eq!(update[0].about, "name: 'Аня' → 'O''Neil'");
        let check = update[0].check.as_ref().unwrap();
        assert_eq!(check.expect, [Some("7".to_owned()), Some("Аня".to_owned())]);
        assert!(check.select.shown().contains("SELECT \"id\", \"name\" FROM \"public\".\"people\" WHERE \"id\" = '7'"));
        let delete = target.delete_all().unwrap();
        assert_eq!(delete[0].text.shown(), "DELETE FROM \"public\".\"people\"\nWHERE \"id\" = '7'");
        assert!(target.update(&[(1, None)]).unwrap()[0].text.shown().contains("SET \"name\" = NULL"));
        let mysql = Target { kind: Kind::Mysql, info: &info, row: &row };
        assert_eq!(mysql.delete("public", "people").unwrap().text.bound(Kind::Mysql), ("DELETE FROM `public`.`people`\nWHERE `id` = ?".into(), vec![serde_json::json!(7)]));
    }

    #[test]
    fn without_a_key_nothing_is_changed() {
        let full = row(&[Some("7"), Some("x"), None]);
        let refuse = |info: &Info, row: &Row| {
            let target = Target { kind: Kind::Postgres, info, row };
            assert_eq!(target.update(&[(1, None)]).is_err(), target.delete_all().is_err());
            target.delete_all().unwrap_err()
        };
        let mut info = people();
        info.keys.clear();
        assert!(refuse(&info, &full).contains("no primary key"));
        assert!(refuse(&people(), &row(&[None, Some("x"), None])).contains("no usable value"));
        assert!(refuse(&people(), &Row { cut: vec![0], ..full.clone() }).contains("no usable value"));
        // The key is missing from the query, or a table is joined with itself.
        let mut info = people();
        info.columns[0].origin = "other".into();
        assert!(refuse(&info, &full).contains("exactly once"));
        let mut info = people();
        info.columns[2] = info.columns[0].clone();
        assert!(refuse(&info, &full).contains("exactly once"));
        let mut info = people();
        info.loose.push("public.people".into());
        assert!(refuse(&info, &full).contains("without transactions"));
        let mut info = people();
        info.columns.iter_mut().for_each(|c| c.table.clear());
        assert!(Target { kind: Kind::Postgres, info: &info, row: &full }.delete_all().is_err());
    }

    #[test]
    fn a_joined_row_changes_only_the_tables_it_has() {
        let mut info = people();
        let mut order = sql::column("number", Family::Int);
        (order.table, order.origin) = ("orders".into(), "id".into());
        info.columns.push(order);
        info.keys.push(Key { schema: "public".into(), table: "orders".into(), columns: vec!["id".into()] });
        let both = row(&[Some("7"), Some("x"), None, Some("70")]);
        let one = row(&[Some("7"), Some("x"), None, None]);
        let count = |row: &Row| Target { kind: Kind::Mysql, info: &info, row }.delete_all().unwrap().len();
        assert_eq!((count(&both), count(&one)), (2, 1));
        let made = insert(Kind::Mysql, &info, &[(1, Some("Б".into())), (3, None)]).unwrap();
        assert_eq!(made.iter().map(|s| s.text.shown()).collect::<Vec<_>>(), ["INSERT INTO `public`.`people` (`name`)\nVALUES ('Б')", "INSERT INTO `public`.`orders` (`id`)\nVALUES (NULL)"]);
    }

    #[test]
    fn long_values_are_cut_between_characters() {
        let long = Row::new(vec![Some("Привет".into()), None, Some("abc".into())], 3);
        assert_eq!((long.cells[0].as_deref(), long.cut), (Some("При"), vec![0]));
        let (info, row) = (people(), row(&[Some("7"), Some("x"), None]));
        let target = Target { kind: Kind::Postgres, info: &info, row: &row };
        assert!(target.whole(1, 9).unwrap().shown().contains("left(c0::text, 10)"));
        assert!(target.whole(99, 9).is_none());
    }
}
