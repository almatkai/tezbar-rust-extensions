//! The rows of a table or of a saved query: pages, searching, choosing, counting and exporting.
use super::{address::Address, address::Kind, catalog, changes, db, info, kind, questions, queue_act, queue_actions, row_at, service, store};
use super::{edits::Row, edits::Target, sql, sql::Column, sql::Text};
use crate::kit::{self, array, given, index, text, After, Fault, Page, View};
use serde_json::{json, Value};
use std::{io::Write, path::PathBuf, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const PAGE: usize = 20;
/// A list keeps this many rows; a search finds the others.
const MOST: usize = 200;

const NATURAL: &str = "natural";
const ALL: &str = "all";

/// `link` holds the columns and values that a relation asks for.
pub fn table(schema: &str, name: &str, link: Vec<(String, String)>) -> Value {
    kit::screen("rows", json!({"server": true, "source": format!("table/{schema}.{name}"), "schema": schema, "table": name, "title": name, "link": link}))
}

pub fn query(saved: &Value) -> Value {
    kit::screen("rows", json!({"server": true, "source": format!("query/{}", text(saved, "id")), "id": saved["id"], "title": saved["prompt"]}))
}

fn searchable(column: &Column) -> bool {
    use sql::Family::*;
    matches!(column.family, Text | Int | Number | Shown)
}

/// What the rows come from, for the database.
fn source(kind: Kind, screen: &Value, columns: &[Column]) -> String {
    if text(screen, "sql").is_empty() {
        let names: Vec<String> = columns.iter().map(|c| sql::quoted(kind, &c.name)).collect();
        return format!("SELECT {} FROM {}", names.join(", "), sql::table(kind, text(screen, "schema"), text(screen, "table")));
    }
    sql::subquery(text(screen, "sql"))
}

/// How much of a value is kept, so that wide tables do not fill the memory.
fn limit(columns: usize) -> usize {
    (60_000 / columns.max(1)).clamp(200, sql::CELL)
}

async fn describe(ctx: &ExtensionContext, address: &Address, screen: &mut Value) -> Result<(), Fault> {
    const TITLE: &str = "Could Not Read the Table";
    let info = if screen["id"].is_string() {
        let saved = store::query(ctx, screen, text(screen, "id")).await?;
        let failed = |error| Fault::titled("The Query Failed", error).with_screen("Update Query", questions::form("list", Some(&saved)));
        let info = catalog::query(address, text(&saved, "query")).await.map_err(failed)?;
        (screen["sql"], screen["best"], screen["title"]) = (saved["query"].clone(), saved["best"].clone(), saved["prompt"].clone());
        info
    } else {
        catalog::table(address, text(screen, "schema"), text(screen, "table")).await.map_err(|error| Fault::titled(TITLE, error))?
    };
    screen["info"] = json!(info);
    Ok(())
}

struct Request<'a> {
    address: &'a Address,
    columns: &'a [Column],
    source: String,
    order: String,
}

impl Request<'_> {
    /// `own`: the condition was made by the service and may have an order of its own. All others get
    /// one here, because pages without an order can repeat rows or leave them out.
    async fn page(&self, clause: &Text, own: bool, offset: usize) -> Result<(Vec<Row>, bool), String> {
        let kind = self.address.kind;
        let mut wanted = Text::of(self.source.clone());
        wanted.sql("\n").add(clause);
        if !own || clause.0.is_empty() {
            wanted.sql(format!("\n{}", self.order));
        }
        wanted.sql(format!("\nLIMIT {} OFFSET {offset}", PAGE + 1));
        let limit = limit(self.columns.len());
        let mut reader = db::quick(self.address).await?;
        let mut found = reader.rows(&sql::as_texts(kind, &wanted, self.columns, Some(limit))).await?;
        reader.finish().await;
        let more = found.len() > PAGE;
        found.truncate(PAGE);
        Ok((found.into_iter().map(|cells| Row::new(cells, limit)).collect(), more))
    }
}

pub async fn load(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let address = store::address(ctx, screen).await?;
    let appending = screen["appending"] == true;
    if (!appending && screen["searching"] != true) || screen["info"].is_null() {
        describe(ctx, &address, screen).await?;
    }
    if screen["field"].is_null() {
        let last = if array(&screen["link"]).is_empty() { store::last_search(ctx, screen).await } else { Value::Null };
        screen["field"] = json!(if text(&last, "field").is_empty() { NATURAL } else { text(&last, "field") });
        if text(screen, "query").is_empty() {
            screen["query"] = json!(text(&last, "text"));
        }
    } else if !appending && array(&screen["link"]).is_empty() {
        // Only a convenience: a full disk must not stop the search.
        let _ = store::remember_search(ctx, screen).await;
    }
    let info = info(screen);
    let kind = address.kind;
    let typed = text(screen, "query").to_owned();
    let mut order = String::new();
    if text(screen, "sql").is_empty() {
        let key = info.key(text(screen, "schema"), text(screen, "table")).map(|key| key.columns.clone()).unwrap_or_default();
        order = sql::order(kind, &info.columns, &key);
    }
    let request = Request { address: &address, columns: &info.columns, source: source(kind, screen, &info.columns), order };
    let failed = |error| Fault::titled("Could Not Read Rows", error);

    if appending {
        let clause: Text = serde_json::from_value(screen["clause"].clone()).unwrap_or_default();
        let offset = array(&screen["rows"]).len();
        let (rows, more) = request.page(&clause, screen["own"] == true, offset).await.map_err(failed)?;
        if let Some(all) = screen["rows"].as_array_mut() {
            all.extend(rows.into_iter().map(|row| json!(row)));
            screen["more"] = json!(more && offset + PAGE < MOST);
        }
        return Ok(());
    }
    (screen["rows"], screen["more"], screen["clause"], screen["note"]) = (json!([]), json!(false), Value::Null, Value::Null);
    screen["own"] = json!(false);
    if !typed.is_empty() {
        screen["link"] = json!([]);
    }
    let link: Vec<(String, String)> = serde_json::from_value(screen["link"].clone()).unwrap_or_default();
    let clause = if !link.is_empty() {
        sql::equal(kind, &info.columns, &link).ok_or_else(|| Fault::from("The related table does not have the columns of this link."))?
    } else if typed.is_empty() {
        Text::default()
    } else if screen["field"] == NATURAL {
        if screen["searching"] == true {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        return match natural(&request, screen, &typed).await {
            Ok((clause, rows, more)) => {
                (screen["rows"], screen["more"], screen["clause"], screen["own"]) = (json!(rows), json!(more), json!(clause), json!(true));
                Ok(())
            }
            // The list stays, so that another field can be chosen.
            Err(fault) => {
                screen["note"] = json!({"title": fault.title, "message": fault.message, "link": fault.link});
                Ok(())
            }
        };
    } else {
        let field = text(screen, "field").strip_prefix("column/").map(str::to_owned);
        let Some(clause) = sql::condition(kind, &info.columns, field.as_deref(), &typed) else {
            screen["note"] = json!({"title": "Nothing to Search", "message": "No column can hold this text."});
            return Ok(());
        };
        clause
    };
    let (rows, more) = request.page(&clause, false, 0).await.map_err(failed)?;
    (screen["rows"], screen["more"], screen["clause"]) = (json!(rows), json!(more), json!(clause));
    Ok(())
}

/// Asks Spiceblow for a condition and tries it. The service hears what was wrong with it.
async fn natural(request: &Request<'_>, screen: &Value, typed: &str) -> Result<(Text, Vec<Row>, bool), Fault> {
    let (began, mut previous, mut last) = (Instant::now(), vec![], String::new());
    let info = info(screen);
    let schemas: Vec<String> = if text(screen, "sql").is_empty() {
        vec![text(screen, "schema").to_owned()]
    } else {
        info.tables().into_iter().map(|(schema, _)| schema).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    };
    let tables: Vec<String> = info.tables().into_iter().map(|(_, table)| table).collect();
    let schema = catalog::definition(request.address, &schemas, &tables).await?;
    let own = !text(screen, "sql").is_empty();
    let source = if own { request.source.clone() } else { format!("SELECT * FROM {}", sql::table(request.address.kind, text(screen, "schema"), text(screen, "table"))) };
    while previous.len() < 4 && began.elapsed() < Duration::from_secs(120) {
        let body = json!({
            "schema": schema, "tableInfo": info.wire(), "searchText": typed, "databaseType": request.address.kind.word(),
            "query": source, "namespace": if own { "subquery" } else { "" }, "previousOutputs": previous,
        });
        let (clause, answer) = service::filter(&body).await?;
        let clause = if clause.is_empty() { Text::default() } else { Text::of(clause) };
        match request.page(&clause, true, 0).await {
            Ok((rows, more)) => return Ok((clause, rows, more)),
            Err(error) => {
                previous.push(json!({"output": answer, "error": error}));
                last = error;
            }
        }
    }
    Err(Fault::titled("The Search Failed", format!("The database did not accept the condition that Spiceblow made: {last}")))
}

// --- Drawing ----------------------------------------------------------------------------------

/// What names a row: its key, or the column that says most.
fn title(row: &Row, columns: &[Column], best: Option<usize>) -> String {
    let keys: Vec<&str> = match best {
        Some(best) => row.cell(best).into_iter().collect(),
        None => columns.iter().enumerate().filter(|(_, c)| c.primary).filter_map(|(at, _)| row.cell(at)).collect(),
    };
    let title = keys.join(", ");
    if title.trim().is_empty() { row.cell(catalog::best(columns)).unwrap_or_default().to_owned() } else { title }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let info = info(screen);
    let (custom, columns) = (!text(screen, "sql").is_empty(), &info.columns);
    let rows: Vec<Row> = array(&screen["rows"]).iter().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect();
    let marked = rows.iter().filter(|row| row.mark).count();
    let best = columns.iter().position(|c| custom && c.name == text(screen, "best"));

    let insert = view.action("Insert New Row", "edit", json!({"mode": "insert"}));
    kit::key(view, "n");
    let mut common = vec![view.action("Count Rows", "count", Value::Null), view.action("Export as CSV File", "csv", Value::Null)];
    common.extend(queue_actions(view, screen));
    if custom {
        common.push(view.action("Update Query", "update-query", Value::Null));
        kit::key(view, "u");
    }
    common.push(kit::refresh(view));
    let tables: Vec<(String, String)> = if custom { info.tables() } else { vec![] };
    let mut chosen = vec![];
    if marked > 0 {
        for (schema, table) in &tables {
            chosen.push(kit::danger(view, &format!("Delete {marked} in “{table}”"), "delete-chosen", json!([schema, table])));
        }
        let all = if custom { " in All Tables" } else { "" };
        let noun = if marked == 1 { "Row" } else { "Rows" };
        let title = if custom { format!("Delete {marked} {noun}{all}") } else { format!("Delete {marked} Selected {noun}") };
        chosen.push(kit::danger(view, &title, "delete-chosen", Value::Null));
        chosen.push(view.action("Deselect All Rows", "deselect", Value::Null));
    }

    let cells = (rows.len() * (columns.len() + info.relations.len())).max(1);
    let width = (700_000 / cells).clamp(40, 1000);
    let most = 15_000 / rows.len().max(1);
    let mut items = vec![];
    for (at, row) in rows.iter().enumerate() {
        let mut actions = vec![];
        if marked > 0 {
            actions.push(view.action(if row.mark { "Deselect Row" } else { "Select Row" }, "toggle", at));
            actions.extend(chosen.iter().cloned());
        }
        actions.push(view.action("Update Row", "edit", json!({"mode": "update", "at": at})));
        actions.push(view.action("View Details", "details", at));
        actions.push(kit::danger(view, "Delete Row", "delete", json!({"at": at})));
        actions.push(insert.clone());
        actions.push(view.action("Duplicate Row", "edit", json!({"mode": "duplicate", "at": at})));
        kit::key(view, "d");
        if marked == 0 {
            actions.push(view.action("Select Row", "toggle", at));
        }
        for (link, relation) in info.relations.iter().enumerate().take(12) {
            actions.push(view.action(&format!("Open “{}”", relation.table), "follow", json!([link, at])));
        }
        for table in &tables {
            actions.push(kit::danger(view, &format!("Delete Row in “{}”", table.1), "delete", json!({"at": at, "table": table})));
        }
        actions.extend(common.iter().cloned());
        let (id, title) = (format!("row-{at}"), title(row, columns, best));
        let icon = match (marked, row.mark) {
            (0, _) => Value::Null,
            (_, true) => json!("raycast-checkmark"),
            _ => json!("raycast-circle"),
        };
        let mut item = kit::Row { id: &id, title: &title, icon, actions, ..kit::Row::default() }.build();
        kit::aside(&mut item, "", facts(row, &info, width, most));
        items.push(item);
    }
    if items.is_empty() {
        let mut ids = vec![insert];
        ids.extend(common.iter().cloned());
        let note = &screen["note"];
        items.push(if note.is_object() {
            if let (Some(label), Some(url)) = (note["link"][0].as_str(), note["link"][1].as_str()) {
                ids.insert(0, view.action(label, "open", url));
            }
            // Refresh comes first: it is what helps here.
            ids.rotate_right(1);
            ui::empty("List.EmptyView", text(note, "title"), text(note, "message"), &ids)
        } else {
            kit::nothing(screen, "No Rows", "There is nothing here yet.", &ids)
        });
    } else if let Ok(clause) = serde_json::from_value::<Text>(screen["clause"].clone()) {
        if !clause.0.is_empty() {
            items = vec![ui::section(&ui::clean_line(&clause.shown(), 300), items)];
        }
    }
    let hint = if screen["field"] == NATURAL { "name contains anna..." } else { "Search rows..." };
    let mut root = kit::searchable(screen, hint, false, items);
    root["props"]["isShowingDetail"] = json!(true);
    let values: Vec<(String, String)> = columns.iter().filter(|c| searchable(c)).map(|c| (format!("column/{}", c.name), format!("Search “{}”", c.name))).collect();
    let options = [(NATURAL, "Natural Language Search"), (ALL, "Search All Fields")].into_iter().chain(values.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    root["props"]["searchBarAccessory"] = view.dropdown("Field", text(screen, "field"), "field", options);
    Page::new(ui::clean_line(text(screen, "title"), 200), root)
}

fn facts(row: &Row, info: &catalog::Info, width: usize, most: usize) -> Vec<Value> {
    let mut all: Vec<Value> = info
        .columns
        .iter()
        .enumerate()
        .map(|(at, column)| match row.cell(at) {
            None => kit::fact(&column.name, "null", width),
            Some(value) => match web::safe_link(value).filter(|_| value.starts_with("http") && !row.cut.contains(&at)) {
                Some(link) => kit::fact_link(&column.name, value, &link),
                None => kit::fact(&column.name, value, width),
            },
        })
        .collect();
    all.extend(info.relations.iter().map(|relation| {
        let pairs: Vec<String> = relation.columns.iter().zip(&relation.foreign).map(|(own, other)| format!("{own} → {}.{other}", relation.table)).collect();
        kit::fact(&format!("Related: {}", relation.table), &pairs.join(", "), width)
    }));
    let hidden = all.len().saturating_sub(most);
    if hidden > 0 {
        all.truncate(most);
        all.push(kit::fact("", &format!("{hidden} more in View Details"), 100));
    }
    all
}

// --- Actions ----------------------------------------------------------------------------------

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "field" => {
            screen["field"] = json!(given(payload, "value"));
            Ok(After::Reload)
        }
        "toggle" => {
            let mut row = row_at(screen, data)?;
            row.mark = !row.mark;
            if let Some(place) = index(data).and_then(|at| screen["rows"].get_mut(at)) {
                *place = json!(row);
            }
            Ok(After::Redraw)
        }
        "deselect" => {
            for row in screen["rows"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
                row.insert("mark".into(), json!(false));
            }
            Ok(After::Redraw)
        }
        "edit" => {
            let row = if data["at"].is_null() { Row::default() } else { row_at(screen, &data["at"])? };
            Ok(After::Push(kit::screen("edit", json!({"mode": data["mode"], "info": screen["info"], "row": row}))))
        }
        "details" => Ok(After::Push(kit::listing("details", json!({"info": screen["info"], "row": row_at(screen, data)?})))),
        "delete" => {
            let row = row_at(screen, &data["at"])?;
            Ok(After::Push(deletion(screen, &[row], &data["table"])?))
        }
        "delete-chosen" => {
            let rows = array(&screen["rows"]).iter().filter_map(|row| serde_json::from_value(row.clone()).ok());
            let rows: Vec<Row> = rows.filter(|row: &Row| row.mark).collect();
            Ok(After::Push(deletion(screen, &rows, data)?))
        }
        "follow" => follow(screen, data),
        "count" => count(ctx, screen).await,
        "csv" => export(ctx, screen).await,
        "update-query" => {
            let saved = store::query(ctx, screen, text(screen, "id")).await?;
            let mut form = questions::form("list", Some(&saved));
            form["return"] = json!(true);
            Ok(After::Push(form))
        }
        _ => queue_act(ctx, verb, screen).await,
    }
}

/// The screen that shows what deleting these rows means. `table` limits it to one table of a query.
fn deletion(screen: &Value, rows: &[Row], table: &Value) -> Result<Value, Fault> {
    let info = info(screen);
    let mut all = vec![];
    for row in rows {
        let target = Target { kind: kind(screen), info: &info, row };
        let made = match (table[0].as_str(), table[1].as_str()) {
            (Some(schema), Some(name)) => target.delete(schema, name).map(|one| vec![one]),
            _ => target.delete_all(),
        };
        for one in made.map_err(|error| Fault::titled("Cannot Delete This", error))? {
            // Rows of a query can share a row of a joined table.
            if !all.contains(&one) {
                all.push(one);
            }
        }
    }
    if all.is_empty() {
        return Err(Fault::titled("Nothing Selected", "Select a row first."));
    }
    Ok(changes::preview("Delete Rows?", "Delete", &all, false))
}

fn follow(screen: &Value, data: &Value) -> Result<After, Fault> {
    let (info, row) = (info(screen), row_at(screen, &data[1])?);
    let relation = index(&data[0]).and_then(|at| info.relations.get(at)).ok_or("This link is gone. Refresh the list.")?;
    let mut link = vec![];
    for (own, other) in relation.columns.iter().zip(&relation.foreign) {
        let at = info.columns.iter().position(|c| c.origin == *own);
        let value = at.filter(|at| !row.cut.contains(at)).and_then(|at| row.cell(at));
        let value = value.ok_or_else(|| Fault::titled("No Related Rows", format!("“{own}” is empty in this row.")))?;
        link.push((other.clone(), value.to_owned()));
    }
    Ok(After::Push(table(&relation.schema, &relation.table, link)))
}

async fn count(ctx: &ExtensionContext, screen: &Value) -> Result<After, Fault> {
    let address = store::address(ctx, screen).await?;
    let failed = |error| Fault::titled("Could Not Count the Rows", error);
    let from = if text(screen, "sql").is_empty() {
        sql::table(address.kind, text(screen, "schema"), text(screen, "table"))
    } else {
        format!("(\n{}\n) AS subquery", sql::bare(text(screen, "sql")))
    };
    let number = if address.kind == Kind::Postgres { "count(*)::text" } else { "COUNT(*)" };
    let mut reader = db::reader(&address, db::LONG).await.map_err(failed)?;
    let rows = reader.rows(&Text::of(format!("SELECT {number} FROM {from}"))).await.map_err(failed)?;
    reader.finish().await;
    let count = rows.first().and_then(|row| row.first()?.clone()).unwrap_or_default();
    kit::said(format!("Row Count: {count}"), "")
}

fn csv(cell: &str) -> String {
    if cell.contains(['"', ',', '\n', '\r']) || cell.starts_with(' ') || cell.ends_with(' ') {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_owned()
    }
}

/// Letters and digits of a name, for a file name.
fn slug(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    plain.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").chars().take(60).collect()
}

/// A new file for something that goes to the clipboard. Only the last few are kept.
pub fn exported(ctx: &ExtensionContext, name: &str, ending: &str) -> Result<PathBuf, String> {
    let folder = ctx.paths.data_dir.join("export");
    std::fs::create_dir_all(&folder).map_err(|_| "Tezbar could not make a folder for the file")?;
    let files = std::fs::read_dir(&folder).map_err(|_| "Tezbar could not read its export folder")?;
    let mut old: Vec<_> = files.flatten().filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path()))).collect();
    old.sort();
    for (_, path) in old.iter().rev().skip(4) {
        let _ = std::fs::remove_file(path);
    }
    let now = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let stem: Vec<String> = [slug(name), now.to_string(), store::new_id()?.chars().take(4).collect()].into_iter().filter(|part| !part.is_empty()).collect();
    Ok(folder.join(format!("{}.{ending}", stem.join("-"))))
}

async fn export(ctx: &ExtensionContext, screen: &Value) -> Result<After, Fault> {
    let address = store::address(ctx, screen).await?;
    let info = info(screen);
    let failed = |error: String| Fault::titled("Could Not Export the Rows", error);
    let unwritten = |_| "The file could not be written. Is the disk full?".to_owned();
    let path = exported(ctx, &format!("{} {}", text(&screen["shared"], "name"), text(screen, "title")), "csv")?;
    let work = async {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).map_err(unwritten)?);
        let names: Vec<String> = info.columns.iter().map(|c| csv(&c.name)).collect();
        writeln!(file, "{}", names.join(",")).map_err(unwritten)?;
        let source = Text::of(source(address.kind, screen, &info.columns));
        let mut count = 0_usize;
        let mut reader = db::reader(&address, db::LONG).await?;
        reader
            .each(&sql::as_texts(address.kind, &source, &info.columns, None), |row| {
                count += 1;
                let cells: Vec<String> = row.iter().map(|cell| cell.as_deref().map(csv).unwrap_or_default()).collect();
                writeln!(file, "{}", cells.join(",")).map_err(unwritten)
            })
            .await?;
        reader.finish().await;
        file.flush().map_err(unwritten)?;
        Ok(count)
    };
    let count = match work.await {
        Ok(count) => count,
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            return Err(failed(error));
        }
    };
    let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [path.to_string_lossy()]})).await?;
    ui::checked(reply, "Tezbar could not copy the file")?;
    kit::said("CSV File Copied", format!("{}, ready to paste", kit::plural(count, "row")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spiceblow_database::sql::{column, Family};

    #[test]
    fn a_row_is_named_by_its_key_or_its_best_column() {
        let mut columns = [column("a", Family::Json), column("id", Family::Int), column("name", Family::Text)];
        let row = Row::new(vec![Some("{}".into()), Some("7".into()), Some("Аня".into())], 99);
        assert_eq!((title(&row, &columns, None), title(&row, &columns, Some(2))), ("7".into(), "Аня".into()));
        (columns[1].primary, columns[2].primary) = (true, true);
        assert_eq!(title(&row, &columns, None), "7, Аня");
        assert_eq!(title(&Row::default(), &columns, None), "");
    }

    #[test]
    fn files_are_plain() {
        assert_eq!((csv("a,\"b\""), csv("Ж"), csv("x\ny"), csv("")), ("\"a,\"\"b\"\"\"".into(), "Ж".into(), "\"x\ny\"".into(), String::new()));
        assert_eq!((slug("../Мой shop\\x: a"), slug("///")), ("Мой-shop-x-a".into(), String::new()));
        assert_eq!((limit(0), limit(100), limit(5000)), (4000, 600, 200));
    }

    #[test]
    fn a_link_needs_a_value() {
        let info = catalog::Info {
            columns: vec![column("id", Family::Int), column("team", Family::Int)],
            relations: vec![catalog::Relation { inbound: false, name: "fk".into(), schema: "public".into(), table: "teams".into(), columns: vec!["team".into()], foreign: vec!["id".into()] }],
            ..Default::default()
        };
        let screen = json!({"info": info, "rows": [{"cells": ["1", "5"]}, {"cells": ["2", null]}]});
        let Ok(After::Push(next)) = follow(&screen, &json!([0, 0])) else { panic!("no screen") };
        assert_eq!((next["table"].as_str(), &next["link"]), (Some("teams"), &json!([["id", "5"]])));
        assert!(follow(&screen, &json!([0, 1])).is_err() && follow(&screen, &json!([9, 0])).is_err() && follow(&screen, &json!([])).is_err());
    }
}
