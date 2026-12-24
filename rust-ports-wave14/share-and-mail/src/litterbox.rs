//! Litterbox: temporary uploads that the service deletes after 1 to 72 hours.
use crate::{files, kit};
use chrono::Utc;
use kit::{array, change_stored, confirm, copy, danger, note, plural, refresh, text, After, App, Fault, View};
use reqwest::multipart::Form;
use serde_json::{json, Value};
use std::time::Instant;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://litterbox.catbox.moe/resources/internals/api.php";
const STORE: &str = "uploads";
const LIMIT: u64 = 1_000_000_000;
const TIMES: [(&str, &str, i64); 4] = [("1h", "1 hour", 1), ("12h", "12 hours", 12), ("24h", "24 hours", 24), ("72h", "72 hours", 72)];
/// Tezbar ends an action after 300 seconds, the question included.
const BUDGET: u64 = 290;

struct Litterbox;

/// Why the service would turn the file away.
fn refused(name: &str, bytes: u64) -> Option<String> {
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if matches!(extension.as_str(), "exe" | "scr" | "cpl" | "jar") || extension.starts_with("doc") {
        return Some(format!("Litterbox does not accept this type of file: {name}"));
    }
    (bytes > LIMIT).then(|| format!("{name} is larger than the 1 GB limit"))
}

fn link(raw: &str) -> Option<String> {
    let link = web::safe_link(raw.trim())?;
    let host = url::Url::parse(&link).ok()?.host_str()?.to_owned();
    (host == "catbox.moe" || host.ends_with(".catbox.moe")).then_some(link)
}

async fn send(file: &files::Picked, time: &str, seconds: u64) -> Result<String, String> {
    let form = Form::new().text("reqtype", "fileupload").text("time", time.to_owned()).part("fileToUpload", files::part(file).await?);
    let reply = web::Request::new(reqwest::Method::POST, API).body(web::Body::Multipart(form)).timeout(seconds).send().await?;
    if reply.status == 403 {
        return Err("Litterbox refuses uploads from this network".into());
    }
    let said = reply.success()?.text();
    link(&said).ok_or_else(|| {
        let said = ui::clean_line(&said, 200);
        if said.is_empty() || said.starts_with('<') { "Litterbox did not answer with a link".into() } else { format!("Litterbox says: {said}") }
    })
}

fn ends(row: &Value) -> i64 {
    let hours = TIMES.iter().find(|t| t.0 == text(row, "time")).map_or(0, |t| t.2);
    row["uploadedAt"].as_i64().unwrap_or_default().saturating_add(hours * 3_600_000)
}

fn remaining(ms: i64) -> String {
    match ms / 60_000 {
        0 => "Expires in under a minute".into(),
        minutes if minutes < 60 => format!("Expires in {minutes}m"),
        minutes => format!("Expires in {}h", minutes / 60),
    }
}

/// Uploads one file after the other and stops at the first failure. Every link is saved at once,
/// so an interruption loses none.
async fn send_all(ctx: &ExtensionContext, picked: &[files::Picked], time: &str, started: Instant) -> (Vec<Value>, Option<String>) {
    let mut done = vec![];
    for file in picked {
        let left = BUDGET.saturating_sub(started.elapsed().as_secs());
        let sent = if left < 5 { Err("there was no time left. Upload the rest again.".into()) } else { send(file, time, left).await };
        let url = match sent {
            Ok(url) => url,
            Err(reason) => return (done, Some(format!("{}: {reason}", file.name))),
        };
        let row = json!({"url": url, "time": time, "uploadedAt": Utc::now().timestamp_millis(), "filename": file.name});
        done.push(row.clone());
        let saved = change_stored(ctx, STORE, move |rows| {
            rows.retain(|row| ends(row) > Utc::now().timestamp_millis());
            rows.push(row);
        });
        if let Err(reason) = saved.await {
            return (done, Some(reason));
        }
    }
    (done, None)
}

async fn upload(ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
    let started = Instant::now();
    let wanted = kit::typed(payload, "time");
    let (time, label, _) = *TIMES.iter().find(|t| t.0 == wanted).ok_or("Choose when the link expires")?;
    let picked = files::inspect(&payload["formValues"]["file"]).await?;
    if let Some(reason) = picked.iter().find_map(|f| refused(&f.name, f.bytes)) {
        return Err(reason.into());
    }
    let title = format!("Upload {}?", plural(picked.len(), "file"));
    let detail = format!("{} will be sent to Litterbox. Anyone with the link can open it for {label}.", files::summary(&picked));
    if !confirm(ctx, &title, &detail, "Upload").await? {
        return Ok(After::Redraw);
    }
    let (done, failed) = send_all(ctx, &picked, time, started).await;
    if done.is_empty() {
        return Err(failed.unwrap_or_else(|| "Nothing was uploaded".into()).into());
    }
    let links = done.iter().map(|row| text(row, "url")).collect::<Vec<_>>().join("\n");
    let copied = ui::copy_text(ctx, &links, "").await.is_ok();
    let said = if copied { "Copied to the clipboard" } else { "Uploaded, but the links could not be copied" };
    let next = json!({"kind": "done", "rows": done, "links": links, "failed": failed, "wanted": picked.len(), "label": label});
    Ok(After::Swap(next, said.into()))
}

impl App for Litterbox {
    fn home(&self, command: &str) -> Value {
        match command {
            "recent-uploads" => json!({"kind": "recent", "polls": true, "local": true}),
            "upload-selected-finder-files" => json!({"kind": "selected"}),
            _ => json!({"kind": "form"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "recent" => {
                let now = Utc::now().timestamp_millis();
                let mut rows = kit::stored(ctx, STORE).await?;
                rows.retain(|row| ends(row) > now);
                rows.reverse();
                screen["rows"] = json!(rows);
            }
            "selected" => {
                let manager = if cfg!(windows) { "File Explorer" } else { "Finder" };
                let found = ctx.host("host.selection.read", json!({"kind": "files"})).await;
                let found = found.map_err(|_| format!("The selection in {manager} could not be read. Select files there, then press Refresh."))?;
                if array(&found).is_empty() {
                    return Err(format!("No files are selected. Select files in {manager}, then press Refresh.").into());
                }
                screen["files"] = found;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "recent" => draw_recent(screen, view),
            "done" => draw_done(screen, view),
            _ => {
                let actions = vec![view.submit("Upload", "upload", Value::Null)];
                let files = array(&screen["files"]);
                let picker = json!({"allowMultipleSelection": true, "canChooseDirectories": false, "required": true, "defaultValue": files});
                let times: Vec<Value> = TIMES.iter().map(|t| json!([t.0, t.1])).collect();
                let fields = vec![
                    kit::describe("Limits", "Up to 1 GB per file. All files are checked before the first one is sent."),
                    kit::field("FilePicker", "file", "Files", picker),
                    kit::field("Dropdown", "time", "Expires in", json!({"defaultValue": "24h", "options": times})),
                ];
                ("Upload to Litterbox".into(), kit::form("Upload to Litterbox", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "upload" => upload(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "remove" => {
                change_stored(ctx, STORE, move |rows| rows.retain(|row| row["url"] != data)).await?;
                Ok(After::Changed("Removed from the list".into()))
            }
            "clear" => {
                let detail = "The saved links are lost. The files stay on Litterbox until they expire.";
                if !confirm(ctx, "Clear all recent uploads?", detail, "Clear").await? {
                    return Ok(After::Redraw);
                }
                change_stored(ctx, STORE, Vec::clear).await?;
                Ok(After::Changed("Recent uploads cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn draw_done(screen: &Value, view: &mut View) -> (String, Value) {
    let rows = array(&screen["rows"]);
    let mut actions = vec![copy(view, if rows.len() == 1 { "Copy Link" } else { "Copy All Links" }, text(screen, "links"), "Copied")];
    if let [only] = rows {
        actions.push(view.action("Open in Browser", "open", text(only, "url")));
    }
    actions.push(view.action("Upload More", "again", Value::Null));
    let mut markdown = match screen["failed"].as_str() {
        Some(reason) => format!("# {} of {} uploaded\n\n{}\n", rows.len(), screen["wanted"], ui::escape_markdown(reason)),
        None => "# Uploaded\n".to_owned(),
    };
    for row in rows {
        markdown.push_str(&format!("\n- {}: {}", ui::escape_markdown(text(row, "filename")), text(row, "url")));
    }
    markdown.push_str(&format!("\n\nThe service deletes them after {}. View Recent Uploads keeps the links until then.", text(screen, "label")));
    ("Uploaded".into(), kit::page(&markdown, actions))
}

fn draw_recent(screen: &Value, view: &mut View) -> (String, Value) {
    let all: Vec<&Value> = array(&screen["rows"]).iter().collect();
    let none = all.is_empty();
    let (rows, more) = kit::matching(screen, all, |row| format!("{} {}", text(row, "filename"), text(row, "url")));
    let now = Utc::now().timestamp_millis();
    let again = refresh(view);
    let clear = danger(view, "Clear All Recent Uploads", "clear", Value::Null);
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let url = text(row, "url");
            let actions = vec![
                copy(view, "Copy URL", url, "URL copied"),
                view.action("Open in Browser", "open", url),
                view.action("Remove from List", "remove", url),
                again.clone(),
                clear.clone(),
            ];
            kit::row(url, text(row, "filename"), url, vec![note(remaining(ends(row) - now))], actions)
        })
        .collect();
    if children.is_empty() {
        let (title, body) = match none {
            true => ("No Recent Uploads", "Uploads stay here until they expire."),
            false => ("Nothing Found", "No upload matches your search."),
        };
        children.push(ui::empty("List.EmptyView", title, body, &[again]));
    }
    ("Recent Uploads".into(), kit::list(children, kit::searched("Search uploads", more)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Litterbox, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_the_service_turns_away_are_caught_first() {
        for bad in ["a.EXE", "отчёт.docx", "a.doc", "x.jar", "x.scr", "x.cpl"] {
            assert!(refused(bad, 1).is_some(), "{bad}");
        }
        for good in ["a.txt", "exe", "a.exe.zip", "doc", "фото.png"] {
            assert!(refused(good, LIMIT).is_none(), "{good}");
        }
        assert!(refused("a.zip", LIMIT + 1).is_some_and(|r| r.contains("1 GB")));
    }

    #[test]
    fn only_links_of_the_service_are_taken() {
        assert!(link(" https://litter.catbox.moe/ab12.txt\n").is_some());
        for bad in ["", "No file", "https://catbox.moe.evil.example/a", "https://notcatbox.moe/a", "javascript:1"] {
            assert!(link(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn time_left_is_readable() {
        assert_eq!([remaining(5), remaining(59 * 60_000), remaining(71 * 3_600_000)], ["Expires in under a minute", "Expires in 59m", "Expires in 71h"]);
        assert_eq!(ends(&json!({"time": "12h", "uploadedAt": 0})), 43_200_000);
        assert_eq!(ends(&json!({"time": "?", "uploadedAt": 7})), 7);
    }
}
