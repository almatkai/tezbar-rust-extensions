//! Questions in plain words: Spiceblow turns them into a query, which is tried here, saved, and
//! shown as a list or as a graph.
use super::{address::Address, catalog, catalog::Info, color, db, info, kind, rows, service, sql, sql::Text, store};
use crate::kit::{self, array, chosen, given, text, After, Fault, Page, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{collections::HashMap, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const GRAPH: &str = "time-series";
/// What a graph shows at most.
const POINTS: usize = 1000;
const CATEGORIES: usize = 10;

/// The form for a new query, or for a saved one.
pub fn form(sort: &str, saved: Option<&Value>) -> Value {
    let sort = saved.map_or(sort, |saved| text(saved, "type"));
    kit::screen("question", match saved {
        Some(saved) => json!({"type": sort, "id": saved["id"], "prompt": saved["prompt"], "schemas": saved["schemas"], "sql": saved["query"], "best": saved["best"]}),
        None => json!({"type": sort}),
    })
}

/// The screen that shows a saved query.
pub fn opened(saved: &Value) -> Value {
    if saved["type"] == GRAPH { kit::screen("graph", json!({"id": saved["id"], "title": saved["prompt"]})) } else { rows::query(saved) }
}

pub async fn load(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let address = store::address(ctx, screen).await?;
    let failed = |error| Fault::titled("Database Not Available", error);
    let mut all: Vec<String> = catalog::tables(&address).await.map_err(failed)?.into_iter().map(|[schema, ..]| schema).collect();
    all.dedup();
    if screen["schemas"].is_null() {
        screen["schemas"] = json!(all.first().into_iter().collect::<Vec<_>>());
    }
    screen["known"] = json!(all);
    if !text(screen, "sql").is_empty() && screen["info"].is_null() {
        // A saved query that no longer works can still be changed.
        if let Ok(info) = catalog::query(&address, text(screen, "sql")).await {
            screen["info"] = json!(info);
        }
    }
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (sql, info) = (text(screen, "sql"), info(screen));
    let title = match (screen["id"].is_string(), screen["type"] == GRAPH) {
        (true, _) => "Update Query",
        (_, true) => "Add New Graph",
        _ => "Add New Query",
    };
    let about = format!("{} fields, using “{}” as primary field", info.columns.len(), text(screen, "best"));
    if screen["done"] == true {
        let actions = vec![view.action("Save Query", "save", Value::Null), view.action("Update Query", "edit", Value::Null), kit::copy(view, "Copy Query", sql, "Query copied")];
        return Page::new(title, kit::detail(&format!("{}\n\n{}", kit::fenced(sql, "sql"), ui::escape_markdown(&about)), actions));
    }
    let mut actions = vec![view.submit("Generate SQL Query", "generate", Value::Null)];
    let known: Vec<Value> = array(&screen["known"]).iter().map(|one| json!([one, one])).collect();
    let schemas = if kind(screen) == super::address::Kind::Mysql { "Databases Involved" } else { "Schemas Involved" };
    let mut fields = vec![
        kit::field("TextField", "prompt", "AI Prompt", screen, screen["prompt"].clone(), json!({"placeholder": "Describe the query you want to generate"})),
        kit::field("TagPicker", "schemas", schemas, screen, screen["schemas"].clone(), json!({"options": known})),
    ];
    if !sql.is_empty() {
        actions.push(view.submit("Save Query", "save", Value::Null));
        fields.push(kit::field("TextArea", "sql", "Generated SQL Query", screen, json!(sql), json!({})));
        if !info.columns.is_empty() {
            let options: Vec<Value> = info.columns.iter().map(|c| json!([c.name, format!("{} ({})", c.name, c.kind)])).collect();
            fields.push(kit::field("Dropdown", "best", "Select Primary Field", screen, screen["best"].clone(), json!({"options": options})));
            fields.push(kit::describe("", &about));
        }
    }
    fields.push(kit::describe(
        "What Is Sent",
        "spiceblow.com receives your text, the names and types of the tables in these schemas and, when a query fails, the error of the database. It never receives your address, your password or your rows. For a graph it also gets the labels and numbers that it draws.",
    ));
    Page::new(title, kit::form(fields, actions))
}

/// Tries a query and finds the column that names its rows.
async fn tried(address: &Address, query: &str, sort: &str) -> Result<(Info, String), String> {
    let info = catalog::query(address, query).await?;
    if sort == GRAPH {
        for name in ["time_bucket", "count"] {
            if !info.columns.iter().any(|c| c.name == name) {
                return Err(format!("A graph needs a column named “{name}”."));
            }
        }
    }
    let best = info.columns.get(catalog::best(&info.columns)).map(|c| c.name.clone()).unwrap_or_default();
    Ok((info, best))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "edit" => {
            screen["done"] = json!(false);
            Ok(After::Redraw)
        }
        "generate" => generate(ctx, payload, screen).await,
        "save" => save(ctx, payload, screen).await,
        _ => Ok(After::Redraw),
    }
}

/// The text and the schemas of the form, checked and kept.
fn asked(payload: &Value, screen: &mut Value) -> Result<(String, Vec<String>), Fault> {
    let (prompt, schemas) = (given(payload, "prompt").to_owned(), chosen(payload, "schemas"));
    let mut errors = vec![];
    if prompt.is_empty() {
        errors.push(("prompt".to_owned(), "Describe the query".to_owned()));
    }
    if schemas.is_empty() {
        errors.push(("schemas".to_owned(), "Choose at least one".to_owned()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    Ok((prompt, schemas))
}

async fn generate(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (prompt, schemas) = asked(payload, screen)?;
    let address = store::address(ctx, screen).await?;
    let definition = catalog::definition(&address, &schemas, &[]).await?;
    let before = payload["formValues"]["sql"].as_str().unwrap_or_default();
    let sort = text(screen, "type").to_owned();
    let (began, mut previous, mut last) = (Instant::now(), vec![], String::new());
    while previous.len() < 4 && began.elapsed() < Duration::from_secs(140) {
        let made = service::statement(&json!({
            "prompt": prompt, "schema": definition, "type": sort, "previousOutputs": previous,
            "previousQuery": before, "databaseType": address.kind.word(),
        }))
        .await?;
        match tried(&address, &made, &sort).await {
            Ok((info, best)) => {
                (screen["prompt"], screen["schemas"], screen["sql"]) = (json!(prompt), json!(schemas), json!(sql::bare(&made)));
                (screen["info"], screen["best"], screen["done"], screen["values"]) = (json!(info), json!(best), json!(true), Value::Null);
                return Ok(After::Redraw);
            }
            Err(error) => {
                previous.push(json!({"output": made, "error": error}));
                last = error;
            }
        }
    }
    Err(Fault::titled("No Working Query", format!("The database did not accept what Spiceblow made: {last}")))
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    if screen["done"] != true {
        let (prompt, schemas) = asked(payload, screen)?;
        let written = sql::bare(given(payload, "sql")).to_owned();
        if written != text(screen, "sql") || screen["info"].is_null() {
            let address = store::address(ctx, screen).await?;
            let sort = text(screen, "type").to_owned();
            let (info, best) = tried(&address, &written, &sort).await.map_err(|error| Fault::titled("The Query Failed", error))?;
            (screen["info"], screen["best"]) = (json!(info), json!(best));
        }
        let best = given(payload, "best");
        if info(screen).columns.iter().any(|c| c.name == best) {
            screen["best"] = json!(best);
        }
        (screen["prompt"], screen["schemas"], screen["sql"]) = (json!(prompt), json!(schemas), json!(written));
    }
    let id = screen["id"].as_str().map_or_else(store::new_id, |id| Ok(id.to_owned()))?;
    let saved = json!({
        "id": id, "db": screen["shared"]["db"], "type": screen["type"], "prompt": screen["prompt"],
        "schemas": screen["schemas"], "query": screen["sql"], "best": screen["best"],
    });
    let (next, title) = (opened(&saved), text(screen, "prompt").to_owned());
    store::save_query(ctx, saved).await?;
    store::used(ctx, screen, &id).await?;
    if screen["return"] == true {
        return kit::done("Query Saved", title);
    }
    Ok(After::Next(next, "Query Saved".into(), title))
}

// --- Graphs -----------------------------------------------------------------------------------

struct Point {
    time: String,
    category: String,
    count: f64,
}

/// Stacked bars: one for every moment, one colour for every category. The smallest categories
/// are drawn together.
fn bars(points: &[Point]) -> Value {
    let (mut times, mut totals): (Vec<&str>, Vec<(&str, f64)>) = (vec![], vec![]);
    let mut sums: HashMap<(&str, &str), f64> = HashMap::new();
    for point in points {
        if !times.contains(&point.time.as_str()) {
            times.push(&point.time);
        }
        match totals.iter_mut().find(|(name, _)| *name == point.category) {
            Some((_, total)) => *total += point.count,
            None => totals.push((&point.category, point.count)),
        }
    }
    totals.sort_by(|a, b| b.1.total_cmp(&a.1));
    let others = totals.split_off(totals.len().min(CATEGORIES));
    for point in points {
        let name = if others.iter().any(|(name, _)| *name == point.category) { "others" } else { point.category.as_str() };
        *sums.entry((name, &point.time)).or_default() += point.count;
    }
    let mut names: Vec<&str> = totals.iter().map(|(name, _)| *name).collect();
    if !others.is_empty() && !names.contains(&"others") {
        names.push("others");
    }
    let sets: Vec<Value> = names
        .iter()
        .map(|name| {
            let data: Vec<f64> = times.iter().map(|time| sums.get(&(*name, *time)).copied().unwrap_or(0.0)).collect();
            json!({"label": name, "data": data, "backgroundColor": color(name, 0.5)})
        })
        .collect();
    json!({"labels": times, "datasets": sets})
}

pub async fn load_graph(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let saved = store::query(ctx, screen, text(screen, "id")).await?;
    let address = store::address(ctx, screen).await?;
    let failed = |error| Fault::titled("The Query Failed", error).with_screen("Update Query", form(GRAPH, Some(&saved)));
    let query = text(&saved, "query");
    let (info, _) = tried(&address, query, GRAPH).await.map_err(failed)?;
    let wanted = Text::of(format!("{}\nLIMIT {POINTS}", sql::subquery(query)));
    let mut reader = db::quick(&address).await.map_err(failed)?;
    let rows = reader.rows(&sql::as_texts(address.kind, &wanted, &info.columns, Some(200))).await.map_err(failed)?;
    reader.finish().await;
    let find = |name: &str| info.columns.iter().position(|c| c.name == name);
    let cell = |row: &[db::Cell], at: Option<usize>| at.and_then(|at| row.get(at)?.clone()).unwrap_or_default();
    let (time, count, category) = (find("time_bucket"), find("count"), find("category"));
    let points: Vec<Point> = rows
        .iter()
        .map(|row| Point { time: cell(row, time), category: cell(row, category), count: cell(row, count).parse().ok().filter(|n: &f64| n.is_finite()).unwrap_or(0.0) })
        .collect();
    screen["title"] = saved["prompt"].clone();
    screen["picture"] = if points.is_empty() { Value::Null } else { json!(service::chart(&bars(&points)).await?) };
    Ok(())
}

pub fn draw_graph(screen: &Value, view: &mut View) -> Page {
    let (picture, title) = (text(screen, "picture"), ui::clean_line(text(screen, "title"), 200));
    let update = view.action("Update Query", "update-query", Value::Null);
    kit::key(view, "u");
    let mut actions = vec![update, kit::refresh(view)];
    if picture.is_empty() {
        return Page::new(title, kit::detail("# No Data\n\nThe query found no rows to draw.", actions));
    }
    actions.insert(0, view.action("Copy Image to Clipboard", "copy-image", Value::Null));
    Page::new(title, kit::detail(&format!("![Graph]({picture})"), actions))
}

/// The bytes of the picture and the ending of its file name.
async fn picture(url: &str) -> Result<(Vec<u8>, &'static str), String> {
    let bytes = if let Some((_, data)) = url.split_once(";base64,").filter(|_| url.starts_with("data:")) {
        STANDARD.decode(data.trim()).map_err(|_| "The picture is damaged")?
    } else {
        web::Request::get(url).limit(8 * 1024 * 1024).send().await?.success()?.body
    };
    let ending = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "jpg"
    } else {
        return Err("The picture has a format that cannot be copied".into());
    };
    Ok((bytes, ending))
}

pub async fn act_graph(ctx: &ExtensionContext, verb: &str, screen: &mut Value) -> Result<After, Fault> {
    if verb == "update-query" {
        let saved = store::query(ctx, screen, text(screen, "id")).await?;
        let mut form = form(GRAPH, Some(&saved));
        form["return"] = json!(true);
        return Ok(After::Push(form));
    }
    if verb != "copy-image" {
        return Ok(After::Redraw);
    }
    let failed = |error| Fault::titled("Could Not Copy the Image", error);
    let (bytes, ending) = picture(text(screen, "picture")).await.map_err(failed)?;
    let path = rows::exported(ctx, "graph", ending).map_err(failed)?;
    std::fs::write(&path, bytes).map_err(|_| failed("The file could not be written. Is the disk full?".into()))?;
    let reply = ctx.host("host.clipboard.writeImage", json!({"path": path.to_string_lossy()})).await?;
    ui::checked(reply, "Tezbar could not copy the image").map_err(failed)?;
    kit::said("Image Copied", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(time: &str, category: &str, count: f64) -> Point {
        Point { time: time.into(), category: category.into(), count }
    }

    #[test]
    fn small_categories_are_drawn_together() {
        let mut points: Vec<Point> = (0..12).map(|n| point("mon", &format!("c{n}"), 100.0 - f64::from(n))).collect();
        points.push(point("tue", "c11", 5.0));
        let made = bars(&points);
        assert_eq!(made["labels"], json!(["mon", "tue"]));
        let sets = made["datasets"].as_array().unwrap();
        assert_eq!((sets.len(), &sets[0]["label"], &sets[10]["label"]), (11, &json!("c0"), &json!("others")));
        // c11 has 94 in all, so c9 and c10 are the smallest.
        assert_eq!(sets[10]["data"], json!([181.0, 0.0]));
    }

    #[test]
    fn a_graph_without_categories_has_one_color() {
        let made = bars(&[point("1", "", 2.0), point("1", "", 3.0), point("2", "", 1.0)]);
        assert_eq!(made["datasets"][0]["data"], json!([5.0, 1.0]));
        assert_eq!(made["datasets"].as_array().unwrap().len(), 1);
        assert_eq!(bars(&[]), json!({"labels": [], "datasets": []}));
    }

    #[tokio::test]
    async fn only_pictures_are_copied() {
        assert_eq!(picture("data:image/jpeg;base64,/9j/").await.unwrap(), (vec![0xff, 0xd8, 0xff], "jpg"));
        assert!(picture("data:image/png;base64,!!").await.is_err() && picture("data:image/svg+xml;base64,PHN2Zz4=").await.is_err());
    }
}
