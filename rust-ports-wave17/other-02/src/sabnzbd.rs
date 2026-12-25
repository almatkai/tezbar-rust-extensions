//! Watches and controls a SABnzbd server through its API.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "SABnzbd";

struct Sabnzbd;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(command, "show-queue" | "history" | "show-warnings") {
        return kit::serve(&Sabnzbd, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let mut pairs = vec![];
    let said = match command {
        "pause-queue" => ("pause", "Queue Paused"),
        "resume-queue" => ("resume", "Queue Resumed"),
        "shutdown" => ("shutdown", "SABnzbd Is Shutting Down"),
        "restart" => ("restart", "SABnzbd Is Restarting"),
        _ => {
            let action = text(&payload["argumentValues"], "action");
            if !["hibernate_pc", "standby_pc", "shutdown_program"].contains(&action) {
                return Err("Choose what should happen when the queue is finished".into());
            }
            pairs.push(("value", action));
            ("change_complete_action", "Action at the End of the Queue Changed")
        }
    };
    let server = Server::new(payload)?;
    let question = match command {
        "shutdown" => Some(("Shut down SABnzbd?", "Downloads stop, and the server has to be started again by hand.", "Shut Down")),
        "restart" => Some(("Restart SABnzbd?", "Running downloads stop until the server is back.", "Restart")),
        _ => None,
    };
    if let Some((title, message, button)) = question {
        if !kit::confirm(ctx, title, message, button).await? {
            return Ok(sdk::no_view("Cancelled"));
        }
    }
    server.change(said.0, &pairs).await?;
    Ok(sdk::no_view(said.1))
}

struct Server {
    api: String,
    key: String,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let key = kit::key(payload, "apiToken").ok_or_else(|| Fault::setup("API Key Missing", "Enter the API key from the SABnzbd settings, under General → Security."))?;
        let raw = kit::setting(payload, "url").unwrap_or_default();
        let api = api_address(raw).ok_or_else(|| Fault::setup("Address Missing", "Enter the address of SABnzbd in the settings, for example http://127.0.0.1:8080/sabnzbd/."))?;
        Ok(Self { api, key: key.to_owned() })
    }

    async fn ask(&self, mode: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
        let mut url = format!("{}?mode={mode}&output=json&apikey={}", self.api, sdk::encode_component(&self.key));
        for (name, value) in pairs {
            url.push_str(&format!("&{name}={}", sdk::encode_component(value)));
        }
        let reply = Request::get(url).allow_http().limit(16 << 20).send().await.map_err(|error| Fault::setup("No Connection", format!("{error} Check that SABnzbd is running and that its address in the settings is right.")))?;
        // Older versions answer a wrong key with a line of text.
        let wrong_key = || Fault::setup("Wrong API Key", "SABnzbd did not accept the API key. Check it in the settings.");
        if matches!(reply.status, 401 | 403) || (reply.body.len() < 500 && reply.text().to_lowercase().contains("api key")) {
            return Err(wrong_key());
        }
        let answer = kit::judge(&reply, SERVICE)?;
        let error = ui::clean_line(text(&answer, "error"), 300);
        if answer["status"] == false || !error.is_empty() {
            return Err(Fault::titled("SABnzbd Refused This", if error.is_empty() { "It gave no reason.".into() } else { error }));
        }
        Ok(answer)
    }

    /// Something that has to be confirmed by the server.
    async fn change(&self, mode: &str, pairs: &[(&str, &str)]) -> Result<(), Fault> {
        let answer = self.ask(mode, pairs).await?;
        if answer["status"] == true { Ok(()) } else { Err(Fault::titled("Not Confirmed", "SABnzbd did not say whether this worked. Refresh and look before trying again.")) }
    }
}

/// The address of the API below the address of the server.
fn api_address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let url = url::Url::parse(&full).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && !raw.is_empty())?;
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/api").unwrap_or(path);
    let mut address = url.clone();
    address.set_path(&format!("{path}/api"));
    address.set_query(None);
    address.set_fragment(None);
    Some(address.into())
}

/// How long ago, in words.
fn ago(seconds: i64) -> String {
    let (count, unit) = match seconds.max(0) {
        s if s < 45 => return "a few seconds ago".into(),
        s if s < 45 * 60 => ((s + 30) / 60, "minute"),
        s if s < 22 * 3600 => ((s + 1800) / 3600, "hour"),
        s if s < 26 * 86_400 => ((s + 43_200) / 86_400, "day"),
        s if s < 320 * 86_400 => ((s + 15 * 86_400) / (30 * 86_400), "month"),
        s => ((s + 182 * 86_400) / (365 * 86_400), "year"),
    };
    let count = count.max(1);
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

fn completed(job: &Value) -> String {
    job["completed"].as_i64().filter(|time| *time > 0).map(|time| ago(Local::now().timestamp().saturating_sub(time))).unwrap_or_default()
}

fn status_icon(status: &str) -> Value {
    match status {
        "Completed" => kit::icon("checkmark", "green"),
        "Extracting" => kit::icon("bolt", "yellow"),
        "Verifying" => kit::icon("key", "yellow"),
        "Repairing" => kit::icon("wrench", "yellow"),
        "Failed" => kit::icon("info", "red"),
        "Paused" => kit::icon("pause", "orange"),
        "Downloading" => kit::icon("play", "green"),
        "Queued" => kit::icon("hourglass", "secondary"),
        _ => kit::icon("question", "secondary"),
    }
}

fn queue_row(jobs: &[Value], job: &Value, view: &mut View) -> Value {
    let (id, name, status) = (text(job, "nzo_id"), kit::show(&job["filename"]), text(job, "status"));
    let data = json!({"id": id, "name": name});
    let mut actions = vec![view.action("Details", "push", json!({"kind": "job", "job": job}))];
    match status {
        "Paused" => actions.push(view.action("Resume", "resume", data.clone())),
        "Downloading" | "Queued" => actions.push(view.action("Pause", "pause", data.clone())),
        _ => {}
    }
    actions.push(kit::danger(view, "Delete", "delete", data));
    if status == "Paused" {
        let place = jobs.iter().position(|one| text(one, "nzo_id") == id).unwrap_or(0);
        for (title, other) in [("Move Up", place.checked_sub(1)), ("Move Down", Some(place + 1))] {
            let other = other.and_then(|place| jobs.get(place)).map(|one| text(one, "nzo_id"));
            // The first job takes the place of the second.
            actions.extend(other.map(|other| view.action(title, "move", if title == "Move Up" { json!([id, other]) } else { json!([other, id]) })));
        }
    }
    actions.push(kit::refresh(view));
    Row {
        id,
        title: &name,
        subtitle: if status == "Downloading" { text(job, "timeleft") } else { "" },
        icon: status_icon(status),
        accessories: vec![kit::tag(status, "secondary")],
        actions,
    }
    .build()
}

fn history_row(job: &Value, view: &mut View) -> Value {
    let (id, name) = (text(job, "nzo_id"), kit::show(&job["name"]));
    let actions = vec![
        view.action("Details", "push", json!({"kind": "done", "job": job})),
        kit::danger(view, "Delete", "forget", json!({"id": id, "name": name})),
        kit::refresh(view),
    ];
    Row { id, title: &name, subtitle: &completed(job), icon: status_icon(text(job, "status")), actions, ..Row::default() }.build()
}

fn warning_row(index: usize, warning: &Value, view: &mut View) -> Value {
    // Old versions give one text with the kind in its second line.
    let whole = warning.as_str().unwrap_or(text(warning, "text"));
    let kind = Some(kit::show(&warning["type"])).filter(|kind| !kind.is_empty()).unwrap_or_else(|| "WARNING".into());
    let time = warning["time"].as_i64().or_else(|| warning["time"].as_str()?.parse().ok()).and_then(|time| DateTime::from_timestamp(time, 0));
    let time = time.map(|time| time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
    let icon = match kind.as_str() {
        "ERROR" => kit::icon("info", "red"),
        "WARNING" => kit::icon("warning", "yellow"),
        _ => kit::icon("question", "secondary"),
    };
    let actions = vec![kit::copy(view, "Copy Text", whole, "Text Copied"), kit::refresh(view)];
    let mut item = Row { id: &format!("w-{index}"), title: &kind, icon, accessories: vec![kit::note(time.as_str())], actions, ..Row::default() }.build();
    kit::aside(&mut item, &ui::escape_markdown(whole), vec![Fact::Label("Time", time)]);
    item
}

fn job_page(job: &Value, done: bool, view: &mut View) -> (String, Value) {
    let field = |name: &str| kit::show(&job[name]);
    let name = field(if done { "name" } else { "filename" });
    let facts = if done {
        vec![Fact::Label("Status", field("status")), Fact::Label("Category", field("category")), Fact::Label("Storage", field("storage")), Fact::Label("Completed", completed(job)), Fact::Label("Reason", field("fail_message"))]
    } else {
        let labels: Vec<String> = kit::array(&job["labels"]).iter().map(kit::show).filter(|label| !label.is_empty()).collect();
        vec![
            Fact::Label("Status", field("status")),
            Fact::Label("Priority", field("priority")),
            Fact::Label("Index", field("index")),
            Fact::Label("Category", field("cat")),
            Fact::Label("Size", field("size")),
            Fact::Label("Size Left", field("sizeleft")),
            Fact::Label("Completed", format!("{}%", field("percentage"))),
            Fact::Label("Time Left", field("timeleft")),
            Fact::Label("Labels", if labels.is_empty() { "None".into() } else { labels.join(", ") }),
            Fact::Label("Script", field("script")),
        ]
    };
    let actions = vec![kit::copy(view, "Copy Name", &name, "Name Copied")];
    (name.clone(), kit::detail(&format!("# {}", ui::escape_markdown(&name)), facts, actions))
}

impl App for Sabnzbd {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command, "search": "here"})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (mode, key) = match text(screen, "kind") {
            "show-queue" => ("queue", "queue"),
            "history" => ("history", "history"),
            "show-warnings" => ("warnings", "warnings"),
            _ => return Ok(()),
        };
        let answer = Server::new(payload)?.ask(mode, &[]).await?;
        let rows = if mode == "warnings" { &answer[key] } else { &answer[key]["slots"] };
        screen["rows"] = rows.as_array().map(|rows| json!(rows)).ok_or_else(|| Fault::titled("Unknown Answer", "SABnzbd answered in a format this extension does not know."))?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = text(screen, "kind");
        if matches!(kind, "job" | "done") {
            return job_page(&screen["job"], kind == "done", view);
        }
        let rows = kit::array(&screen["rows"]);
        let (title, hint, none) = match kind {
            "show-queue" => ("Queue", "Filter jobs by file name", "The queue is empty"),
            "history" => ("History", "Filter jobs by name", "The history is empty"),
            _ => ("Warnings", "Search warnings", "There are no warnings"),
        };
        let words = |row: &Value| match kind {
            "show-queue" => kit::show(&row["filename"]),
            "history" => kit::show(&row["name"]),
            _ => format!("{} {}", kit::show(&row["type"]), row.as_str().unwrap_or(text(row, "text"))),
        };
        let (found, more) = kit::visible(screen, rows.iter(), words);
        let mut children: Vec<Value> = found
            .iter()
            .enumerate()
            .map(|(index, row)| match kind {
                "show-queue" => queue_row(rows, row, view),
                "history" => history_row(row, view),
                _ => warning_row(index, row, view),
            })
            .collect();
        let mut props = kit::props(screen, hint, more);
        props["isShowingDetail"] = json!(kind == "show-warnings" && !children.is_empty());
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", if rows.is_empty() { none } else { "No Match" }, "", &[kit::refresh(view)]));
        }
        (title.into(), kit::list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        let server = Server::new(payload)?;
        let (id, name) = (text(&data, "id"), text(&data, "name"));
        let said = match verb {
            "pause" | "resume" => {
                server.change("queue", &[("name", verb), ("value", id)]).await?;
                if verb == "pause" { "Job Paused" } else { "Job Resumed" }
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this job?", &format!("“{name}” is removed from the queue. What was downloaded so far may be lost."), "Delete").await? {
                    return Ok(After::Stay);
                }
                server.change("queue", &[("name", "delete"), ("value", id)]).await?;
                "Job Deleted"
            }
            "forget" => {
                if !kit::confirm(ctx, "Delete this entry?", &format!("“{name}” is removed from the history."), "Delete").await? {
                    return Ok(After::Stay);
                }
                server.change("history", &[("name", "delete"), ("value", id)]).await?;
                "Entry Deleted"
            }
            "move" => {
                let place = |index: usize| data[index].as_str().unwrap_or_default();
                let answer = server.ask("switch", &[("value", place(0)), ("value2", place(1))]).await?;
                if answer["result"]["position"].as_i64().is_none_or(|position| position < 0) {
                    return Err(Fault::titled("Not Moved", "SABnzbd could not move this job. Refresh and try again."));
                }
                "Job Moved"
            }
            _ => return Ok(After::Stay),
        };
        Ok(After::Changed(said.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_the_api() {
        for raw in ["http://127.0.0.1:8080/sabnzbd/", "127.0.0.1:8080/sabnzbd", " http://127.0.0.1:8080/sabnzbd/api?x#y "] {
            assert_eq!(api_address(raw).as_deref(), Some("http://127.0.0.1:8080/sabnzbd/api"), "{raw}");
        }
        assert_eq!(api_address("https://nas.example").as_deref(), Some("https://nas.example/api"));
        for bad in ["", "ftp://a.example", "http://"] {
            assert_eq!(api_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn times_in_words() {
        let day = 86_400;
        let all = [-5, 44, 60, 200, 3600, 7200, day, 5 * day, 40 * day, 200 * day, 400 * day, 900 * day].map(ago);
        assert_eq!(all, ["a few seconds ago", "a few seconds ago", "1 minute ago", "3 minutes ago", "1 hour ago", "2 hours ago", "1 day ago", "5 days ago", "1 month ago", "7 months ago", "1 year ago", "2 years ago"]);
        assert_eq!(completed(&json!({"completed": i64::MIN})), "");
    }
}
