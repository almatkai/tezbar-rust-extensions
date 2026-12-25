//! Spiceblow's own service: it turns words into SQL and numbers into a picture of a chart. It gets
//! what the user typed and how the tables are built, never an address, a password or a row.
//! Only a chart needs values: the labels and the counts that it draws.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use tezbar_port_kit::web;

const API: &str = "https://spiceblow.com/spiceblow/api/";
const NAME: &str = "Spiceblow";

fn request(name: &str, body: &Value, seconds: u64) -> web::Request {
    web::Request::post(format!("{API}{name}"), body.clone()).timeout(seconds)
}

/// The service decides who may use it. It is asked once per start.
async fn allowed() -> Result<(), Fault> {
    static KNOWN: AtomicBool = AtomicBool::new(false);
    if KNOWN.load(Ordering::Relaxed) {
        return Ok(());
    }
    let answer = kit::judge(kit::read(|| request("checkLicense", &json!({}), 12)).await?, NAME)?;
    if answer["hasLicense"] == false {
        return Err(Fault {
            link: Some(("Open Spiceblow".into(), "https://spiceblow.com".into())),
            ..Fault::titled("Licence Needed", "Spiceblow answers questions in plain words only for holders of its licence, and this version cannot sign in with one. Browsing, searching by field and editing work without it.")
        });
    }
    KNOWN.store(true, Ordering::Relaxed);
    Ok(())
}

/// The condition for a search in plain words, and the whole answer, which goes back to the service
/// when the database does not accept the condition.
pub async fn filter(body: &Value) -> Result<(String, Value), Fault> {
    allowed().await?;
    let answer = kit::judge(kit::read(|| request("generateFilterFromText", body, 30)).await?, NAME)?;
    let clause = answer["sqlClause"].as_str().unwrap_or_default().trim().trim_end_matches(';').to_owned();
    Ok((clause, answer))
}

/// The last complete statement of a stream of growing ones.
fn last_statement(stream: &str) -> Result<String, Fault> {
    let failed = || Fault::titled("No Query", "Spiceblow could not make a query from this. Describe it in other words, or try again later.");
    let (mut sql, mut bad) = (String::new(), false);
    for line in stream.lines() {
        if let Some(event) = line.strip_prefix("event:") {
            bad = event.trim() == "error";
        } else if let Some(data) = line.strip_prefix("data:") {
            if bad {
                return Err(failed());
            }
            if let Some(next) = serde_json::from_str::<Value>(data).ok().as_ref().and_then(|v| v["sqlCode"].as_str()).filter(|s| !s.trim().is_empty()) {
                next.clone_into(&mut sql);
            }
        }
    }
    if sql.is_empty() { Err(failed()) } else { Ok(sql) }
}

pub async fn statement(body: &Value) -> Result<String, Fault> {
    allowed().await?;
    let reply = kit::read(|| request("generateSqlQuery", body, 75)).await?;
    if !reply.ok() {
        kit::judge(reply, NAME)?;
        return last_statement("");
    }
    last_statement(&reply.text())
}

/// The address of the picture: a data address, or one on the web.
pub async fn chart(rows: &Value) -> Result<String, Fault> {
    allowed().await?;
    let answer = kit::judge(kit::read(|| request("generateGraphUrl", &json!({"rowsData": rows}), 45)).await?, NAME)?;
    let url = text(&answer, "url");
    if url.starts_with("data:image/") || url.starts_with("https://") {
        return Ok(url.to_owned());
    }
    Err(Fault::titled("No Graph", "Spiceblow did not send a picture. Try again later."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_statement_of_the_stream_counts() {
        let stream = "data: {\"sqlCode\":\"SEL\"}\n\ndata: {\"sqlCode\":\"SELECT 'Ж'\"}\n\ndata: {\"sqlCode\":\"\"}\n\ndata: x\n";
        assert_eq!(last_statement(stream).unwrap(), "SELECT 'Ж'");
        assert!(last_statement("").is_err() && last_statement("<html>").is_err());
        assert!(last_statement("data: {\"sqlCode\":\"SELECT 1\"}\nevent: error\ndata: {\"message\":\"x\"}\n").is_err());
    }
}
