//! What Roam Research offers to programs: reading and searching a graph, and appending notes.
use crate::{kit, secrets};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Reply, Request},
};

const READ: &str = "https://proxy.api.roamresearch.com";
const APPEND: &str = "https://append-api.roamresearch.com";
/// The graphs with their tokens, in the order the user gave them.
const GRAPHS: &str = "graphs";
const PAGES: &str = "pages";
const PAGES_AGE: i64 = 2 * 60 * 60 * 1000;
const USED: &str = "used-pages";
/// What is asked about a block: its text, its parents and what refers to it.
const BLOCK: &str = ":block/string :node/title :block/uid :edit/time :create/time :block/_refs {:block/_children [:block/uid :block/string :node/title {:block/_children ...}]} {:block/refs [:block/uid :block/string :node/title]}";

#[derive(Clone)]
pub struct Graph {
    pub name: String,
    pub token: String,
    pub read: bool,
    pub append: bool,
}

// ---- The graphs of the user ----

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

pub async fn graphs(ctx: &ExtensionContext) -> Result<Vec<Graph>, String> {
    let saved = secrets::load(ctx, GRAPHS).await?;
    let graph = |row: &Value| Graph {
        name: ui::text(row, "name").to_owned(),
        token: ui::text(row, "token").to_owned(),
        read: row["read"] != false,
        append: row["append"] != false,
    };
    Ok(kit::list(&saved["graphs"]).iter().map(graph).filter(|graph| valid_name(&graph.name)).collect())
}

pub async fn graph(ctx: &ExtensionContext, name: &str) -> Result<Graph, String> {
    graphs(ctx).await?.into_iter().find(|graph| graph.name == name).ok_or_else(|| format!("The graph \"{name}\" is not set up here"))
}

async fn change_graphs(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let changed = secrets::update(ctx, GRAPHS, move |saved| {
        let mut rows = kit::list(&saved["graphs"]).to_vec();
        change(&mut rows);
        *saved = json!({"graphs": rows});
        Ok(())
    });
    changed.await
}

/// Adds a graph, or replaces what is known about it.
pub async fn save_graph(ctx: &ExtensionContext, graph: &Graph) -> Result<(), String> {
    let row = json!({"name": graph.name, "token": graph.token, "read": graph.read, "append": graph.append});
    let save = move |rows: &mut Vec<Value>| match rows.iter_mut().find(|old| old["name"] == row["name"]) {
        Some(old) => *old = row,
        None => rows.push(row),
    };
    change_graphs(ctx, save).await
}

pub async fn remove_graph(ctx: &ExtensionContext, name: &str) -> Result<(), String> {
    let gone = name.to_owned();
    change_graphs(ctx, move |rows| rows.retain(|row| row["name"] != gone.as_str())).await?;
    forget_pages(ctx, name).await
}

pub async fn move_graph(ctx: &ExtensionContext, name: &str, down: bool) -> Result<(), String> {
    let name = name.to_owned();
    change_graphs(ctx, move |rows| shift(rows, |row| row["name"] == name.as_str(), down)).await
}

/// Moves one row up or down by one place.
pub fn shift(rows: &mut [Value], wanted: impl Fn(&Value) -> bool, down: bool) {
    let Some(at) = rows.iter().position(wanted) else { return };
    let to = if down { at + 1 } else { at.wrapping_sub(1) };
    if to < rows.len() {
        rows.swap(at, to);
    }
}

// ---- Reading ----

/// Why something could not be read. `refused` means that Roam answered with a no.
pub struct Trouble {
    pub text: String,
    refused: bool,
}

impl From<Trouble> for String {
    fn from(trouble: Trouble) -> Self {
        trouble.text
    }
}

/// What Roam says about a failed request.
fn reason(reply: &Reply, otherwise: &str) -> String {
    let said = reply.json().map(|body| kit::clip(&kit::line(ui::text(&body, "message")), 250)).unwrap_or_default();
    if said.is_empty() { otherwise.to_owned() } else { format!("Roam: {said}") }
}

/// The address another server of Roam gave, if it is one of Roam.
fn peer(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    let host = url.host_str()?;
    let own = host == "roamresearch.com" || host.ends_with(".roamresearch.com");
    (url.scheme() == "https" && own && url.username().is_empty() && url.password().is_none()).then(|| url.into())
}

async fn ask(graph: &Graph, path: &str, body: Value) -> Result<Value, Trouble> {
    let (sure, unsure) = (|text: String| Trouble { text, refused: true }, |text: String| Trouble { text, refused: false });
    let mut address = format!("{READ}/api/graph/{}/{path}", graph.name);
    for _ in 0..4 {
        // The first server sometimes hands over to the one that holds the graph.
        let login = format!("Bearer {}", graph.token);
        let request = Request::post(address.as_str(), body.clone()).header("Authorization", login.as_str()).header("x-authorization", login);
        let reply = request.timeout(30).limit(32 * 1024 * 1024).send().await.map_err(unsure)?;
        return match reply.status {
            307 | 308 => match reply.header("location").and_then(peer) {
                Some(next) => {
                    address = next;
                    continue;
                }
                None => Err(unsure("Roam named a server that is not one of its own".into())),
            },
            401 | 403 => Err(sure("Roam did not accept the token of this graph, or the token may not read".into())),
            429 => Err(unsure("Roam is receiving too many requests. Try again in a minute.".into())),
            502..=504 => Err(unsure("The graph is not ready yet. Try again in a few seconds.".into())),
            200..=299 => reply.json().map(|body| body["result"].clone()).map_err(unsure),
            status => Err(sure(reason(&reply, &format!("Roam could not answer (HTTP {status})")))),
        };
    }
    Err(unsure("Roam sent the request from server to server. Try again.".into()))
}

async fn query(graph: &Graph, query: &str, args: Value) -> Result<Value, Trouble> {
    let body = if args.is_null() { json!({"query": query}) } else { json!({"query": query, "args": args}) };
    ask(graph, "q", body).await
}

/// The pages and blocks that contain the text, with uid, title and string only.
pub async fn search(graph: &Graph, text: &str, hide_code: bool) -> Result<Vec<Value>, String> {
    let found = ask(graph, "search", json!({"search-str": text, "hide-code-blocks": hide_code, "limit": 100})).await?;
    Ok(kit::list(&found).iter().filter(|block| !uid(block).is_empty()).cloned().collect())
}

/// The blocks with their parents and references.
pub async fn blocks(graph: &Graph, uids: &[&str]) -> Result<Vec<Value>, String> {
    let find = format!("[ :find [(pull ?e [{BLOCK}]) ...] :in $ [?block-uid ...] :where [?e :block/uid ?block-uid]]");
    Ok(kit::list(&query(graph, &find, json!([uids])).await?).to_vec())
}

pub async fn references(graph: &Graph, uid: &str) -> Result<Vec<Value>, String> {
    let find = format!("[ :find [(pull ?e [{BLOCK}]) ...] :in $ ?uid :where [?page :block/uid ?uid] [?e :block/refs ?page] [?e :block/string ?text]]");
    Ok(kit::list(&query(graph, &find, json!([uid])).await?).to_vec())
}

/// Up to 50 blocks that something refers to.
pub async fn random(graph: &Graph) -> Result<Vec<Value>, String> {
    let find = "[:find (rand 50 ?block-uid) . :in $ :where [?e :block/uid ?block-uid] [?e :block/page _] [?e :block/string _] [_ :block/refs ?e]]";
    let found = query(graph, find, Value::Null).await?;
    let mut uids: Vec<&str> = kit::list(&found).iter().filter_map(Value::as_str).collect();
    uids.sort_unstable();
    uids.dedup();
    if uids.is_empty() {
        return Ok(vec![]);
    }
    let mut blocks = blocks(graph, &uids).await?;
    blocks.retain(|block| !uid(block).is_empty() && (block[":block/string"].is_string() || !ui::text(block, ":node/title").is_empty()));
    Ok(blocks)
}

/// Whether a block with this text was made since then. It tells what became of a note whose
/// request got no answer.
pub async fn has_block(graph: &Graph, text: &str, since: i64) -> Result<bool, String> {
    let find = "[:find ?uid . :in $ ?text ?since :where [?e :block/string ?text] [?e :create/time ?time] [(>= ?time ?since)] [?e :block/uid ?uid]]";
    Ok(query(graph, find, json!([text, since])).await?.is_string())
}

pub fn uid(block: &Value) -> &str {
    ui::text(block, ":block/uid")
}

// ---- The pages of a graph ----

/// Uid and title of every page, the last edited ones first. They are asked for at most every two hours.
pub async fn pages(ctx: &ExtensionContext, graph: &Graph) -> Result<Vec<(String, String)>, String> {
    let pairs = |rows: &Value| -> Vec<(String, String)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        kit::list(rows).iter().map(|row| (text(&row[0]), text(&row[1]))).filter(|(uid, title)| !uid.is_empty() && !title.is_empty()).collect()
    };
    let saved = sdk::read_store(ctx, PAGES).await.unwrap_or_default();
    let known = &saved[graph.name.as_str()];
    if known["at"].as_i64().is_some_and(|at| (0..PAGES_AGE).contains(&kit::now().saturating_sub(at))) {
        return Ok(pairs(&known["rows"]));
    }
    let find = "[:find ?uid ?page-title ?edit-time :where [?id :node/title ?page-title][?id :block/uid ?uid][(get-else $ ?id :page/edit-time 0) ?edit-time]]";
    let mut rows = kit::list(&query(graph, find, Value::Null).await?).to_vec();
    rows.sort_by_key(|row| std::cmp::Reverse(row[2].as_i64().unwrap_or(0)));
    let rows = Value::Array(rows.iter().map(|row| json!([row[0], row[1]])).collect());
    let pages = pairs(&rows);
    let titles: HashSet<String> = pages.iter().map(|(_, title)| title.clone()).collect();
    keep(ctx, PAGES, &graph.name, json!({"at": kit::now(), "rows": rows})).await?;
    let used = used_pages(ctx, &graph.name).await;
    let there: Vec<&String> = used.iter().filter(|title| titles.contains(*title)).collect();
    if there.len() != used.len() {
        keep(ctx, USED, &graph.name, json!(there)).await?;
    }
    Ok(pages)
}

/// Saves something about one graph.
async fn keep(ctx: &ExtensionContext, store: &str, graph: &str, value: Value) -> Result<(), String> {
    let graph = graph.to_owned();
    let saved = sdk::update_store(ctx, store, move |saved| {
        if let Some(saved) = saved.as_object_mut() {
            saved.insert(graph, value);
        }
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "Could not save the pages of the graph on this computer".into())
}

pub async fn forget_pages(ctx: &ExtensionContext, graph: &str) -> Result<(), String> {
    keep(ctx, PAGES, graph, Value::Null).await
}

/// The pages that notes went to, the last one first.
pub async fn used_pages(ctx: &ExtensionContext, graph: &str) -> Vec<String> {
    let saved = sdk::read_store(ctx, USED).await.unwrap_or_default();
    kit::list(&saved[graph]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub async fn use_page(ctx: &ExtensionContext, graph: &str, page: &str) -> Result<(), String> {
    let mut used = used_pages(ctx, graph).await;
    used.retain(|title| title != page);
    used.insert(0, page.to_owned());
    used.truncate(20);
    keep(ctx, USED, graph, json!(used)).await
}

// ---- Appending ----

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Roam said no.
    Refused(String),
    /// The note did not get to Roam and may be sent again.
    Later(String),
    /// Roam may have saved the note all the same.
    Unsure(String),
}

/// Whether nothing at all can be sent to Roam. Only then a request that failed was not carried out.
async fn offline() -> bool {
    let probe = Request::get(format!("{APPEND}/")).timeout(5).send().await;
    probe.is_err_and(|reason| reason.starts_with("Could not reach"))
}

pub async fn append(graph: &Graph, page: &Value, text: &str, nest: &str) -> Result<(), Failure> {
    let mut place = json!({"page": {"title": page}});
    if let Some(place) = place.as_object_mut().filter(|_| !nest.is_empty()) {
        place.insert("nest-under".into(), json!({"string": nest, "open": false}));
    }
    let body = json!({"location": place, "append-data": [{"string": text}]});
    let request = Request::post(format!("{APPEND}/api/graph/{}/append-blocks", graph.name), body);
    let reply = match request.bearer(&graph.token).timeout(30).send().await {
        Ok(reply) => reply,
        Err(reason) if reason.starts_with("Could not reach") && offline().await => return Err(Failure::Later(reason)),
        Err(reason) => return Err(Failure::Unsure(reason)),
    };
    let said = |otherwise: &str| reason(&reply, otherwise);
    Err(match reply.status {
        200..=299 => return Ok(()),
        401 | 403 => Failure::Refused(said("Roam did not accept the token of this graph, or the token may not add notes")),
        413 => Failure::Refused(said("The note is larger than the 200 KB Roam takes")),
        429 | 503 => Failure::Later(said("Roam is busy. Try again in a minute.")),
        status if status >= 500 => Failure::Unsure(said(&format!("Roam had a problem (HTTP {status})"))),
        status => Failure::Refused(said(&format!("Roam refused the note (HTTP {status})"))),
    })
}

/// Finds out what the token may do: one question, and one line on the page "Tezbar" of the graph.
/// Nothing is written while the connection is in doubt, so a second try does not write a second line.
pub async fn detect(graph: &mut Graph, line: &str) -> Result<(), String> {
    graph.read = match query(graph, "[:find ?e . :where [?e :block/uid]]", Value::Null).await {
        Ok(_) => true,
        Err(trouble) if trouble.refused => false,
        Err(trouble) => return Err(trouble.text),
    };
    graph.append = match append(graph, &json!("Tezbar"), line, "").await {
        Ok(()) | Err(Failure::Unsure(_)) => true,
        Err(Failure::Refused(_)) => false,
        Err(Failure::Later(reason)) => return Err(reason),
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_go_only_to_servers_of_roam() {
        assert_eq!(peer("https://peer-12.api.roamresearch.com:3001/api/graph/a/q").as_deref(), Some("https://peer-12.api.roamresearch.com:3001/api/graph/a/q"));
        for bad in ["http://peer-1.api.roamresearch.com/", "https://roamresearch.com.evil.example/", "https://evilroamresearch.com/", "https://a@api.roamresearch.com/", "/api"] {
            assert_eq!(peer(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_and_order_of_graphs() {
        assert!(valid_name("my-Graph_1") && !valid_name("") && !valid_name("a/b") && !valid_name("граф") && !valid_name("a@b.c"));
        let mut rows = vec![json!(1), json!(2), json!(3)];
        shift(&mut rows, |row| *row == 2, true);
        shift(&mut rows, |row| *row == 1, false);
        shift(&mut rows, |row| *row == 2, true);
        shift(&mut rows, |row| *row == 9, true);
        assert_eq!(rows, [json!(1), json!(3), json!(2)]);
    }
}
