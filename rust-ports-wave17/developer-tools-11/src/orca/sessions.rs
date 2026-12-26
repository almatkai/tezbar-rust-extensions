//! Search through everything that was ever said to an agent in Orca.
use super::cli::{call, folder};
use crate::kit::{self, array, fact, line, note, tag, text, Choice, Fault, Page, Row, View};
use crate::places;
use serde_json::{json, Value};
use tezbar_port_kit::ui;

fn time(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| kit::moment(value.as_str()?))
}

/// The state of the index: how much is in it, and the agents with the most sessions first.
fn index(answer: &Value) -> Value {
    let counted = answer["sessionsByAgent"].as_object().into_iter().flatten().filter_map(|(agent, count)| Some((agent, count.as_u64()?)));
    let mut agents: Vec<(&String, u64)> = counted.filter(|(agent, count)| !agent.is_empty() && *count > 0).collect();
    agents.sort_by_key(|(agent, count)| (std::cmp::Reverse(*count), agent.to_lowercase()));
    let number = |key: &str| answer[key].as_u64().unwrap_or(0);
    json!({
        "enabled": answer["enabled"] == true, "busy": answer["phase"] == "indexing" && number("filesDue") > number("filesIndexed"),
        "files": number("filesIndexed"), "due": number("filesDue"), "messages": number("messagesIndexed"), "agents": agents,
    })
}

fn hit(raw: &Value) -> Option<Value> {
    let session = text(raw, "sessionId").trim();
    if session.is_empty() {
        return None;
    }
    let (title, path) = (text(raw, "title").trim(), text(raw, "cwd").trim());
    let title = [title, folder(path), "Untitled Session"].into_iter().find(|title| !title.is_empty()).unwrap_or_default();
    let agent = text(raw, "agent").trim();
    Some(json!({
        "agent": if agent.is_empty() { "unknown" } else { agent }, "session": session, "title": line(title), "path": path, "branch": text(raw, "branch").trim(),
        "updated": time(&raw["updatedAt"]), "messages": raw["messageCount"].as_u64(), "found": kit::plain(text(&raw["evidence"], "snippet").trim(), 8000),
        "role": text(&raw["evidence"], "role"), "file": text(&raw["source"], "filePath").trim(), "resume": kit::line(text(raw, "resumeCommand")),
    }))
}

fn sort(screen: &Value) -> &'static str {
    if screen["sort"] == "newest" { "newest" } else { "relevance" }
}

pub async fn load(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let query = text(screen, "query").trim().to_owned();
    if screen["index"].is_null() || query.is_empty() {
        screen["index"] = index(&call(payload, &["search", "--index-status"]).await?);
    }
    screen["rows"] = json!([]);
    screen["reason"] = Value::Null;
    if query.is_empty() || screen["index"]["enabled"] != true {
        return Ok(());
    }
    // In one argument, because a text that starts with dashes would be taken for a flag.
    let (asked, agent) = (format!("--query={query}"), text(screen, "agent"));
    let mut args = vec!["search", asked.as_str(), "--limit", "30", "--sort", sort(screen)];
    if !matches!(agent, "" | "all") {
        args.extend(["--agent", agent]);
    }
    let answer = call(payload, &args).await?;
    if answer["kind"] == "unavailable" {
        let reason = line(text(&answer, "reason"));
        screen["reason"] = json!(if reason.is_empty() { "unavailable".into() } else { reason });
        return Ok(());
    }
    screen["rows"] = array(&answer["hits"]).iter().filter_map(hit).collect();
    screen["cut"] = json!(answer["page"]["hasMore"] == true);
    screen["took"] = json!(answer["durationMs"].as_f64().map(|took| took.round() as u64));
    Ok(())
}

/// Orca marks what it found as `[[word]]`; it is shown bold.
fn marked(found: &str) -> String {
    let mut out = String::new();
    for (index, part) in found.split("[[").enumerate() {
        match part.split_once("]]").filter(|_| index > 0) {
            Some((word, rest)) => out.push_str(&format!("**{}**{}", ui::escape_markdown(word.trim()), kit::prose(rest))),
            None => {
                if index > 0 {
                    out.push_str("\\[\\[");
                }
                out.push_str(&kit::prose(part));
            }
        }
    }
    out
}

fn story(row: &Value) -> String {
    let who = match text(row, "role") {
        "user" => "You",
        "assistant" => text(row, "agent"),
        _ => "Match",
    };
    let found = text(row, "found");
    let mut parts = vec![format!("### {}", ui::escape_markdown(text(row, "title")))];
    parts.push(if found.is_empty() { "*No preview.*".into() } else { format!("**{}**\n\n{}", ui::escape_markdown(who), marked(found)) });
    if !text(row, "resume").is_empty() {
        parts.push(format!("**Resume Command**\n\n{}", kit::code(text(row, "resume"), 4000)));
    }
    parts.join("\n\n---\n\n")
}

pub fn menu(screen: &Value, view: &mut View) -> Option<Value> {
    let agents = array(&screen["index"]["agents"]);
    if agents.is_empty() || screen["index"]["enabled"] != true {
        return None;
    }
    let mut options = kit::options(&[("all", "All Agents")]);
    options.extend(agents.iter().filter_map(|pair| Some((pair[0].as_str()?.to_owned(), format!("{} ({})", line(pair[0].as_str()?), pair[1])))));
    let selected = text(screen, "agent");
    let selected = if options.iter().any(|(value, _)| value == selected) { selected } else { "all" };
    Some(Choice { tooltip: "Filter by Agent", key: "agent", selected, reload: true, keep: None }.build(view, &options))
}

fn row(row: &Value, screen: &Value, view: &mut View) -> Value {
    let detail = screen["detail"] == true;
    let (resume, path, file, agent) = (text(row, "resume"), text(row, "path"), text(row, "file"), text(row, "agent"));
    let mut actions = vec![];
    if !resume.is_empty() {
        actions.push(kit::copy(view, "Copy Resume Command", resume, "Command copied"));
        actions.push(view.action("Paste Resume Command", "paste", resume));
    }
    for (title, place) in [("Show Project Folder", path), ("Show Transcript File", file)] {
        if !place.is_empty() {
            actions.push(view.action(title, "reveal", place));
        }
    }
    actions.push(super::toggle(detail, view));
    actions.push(view.action(if sort(screen) == "newest" { "Sort by Relevance" } else { "Sort by Newest" }, "sort", Value::Null));
    kit::key(view, "s");
    actions.push(kit::copy(view, "Copy Session ID", text(row, "session"), "Session ID copied"));
    kit::shortcut(view, &["cmd", "shift"], "c");
    actions.push(kit::refresh(view));
    let short = places::short(path);
    let updated = row["updated"].as_i64();
    let accessories = if detail { vec![] } else { vec![tag(agent, kit::BLUE), note(updated.map(kit::ago).unwrap_or_default())] };
    let id = format!("{agent}:{}", text(row, "session"));
    let mut item = Row { id: &id, title: text(row, "title"), subtitle: if detail { "" } else { &short }, icon: json!({"source": "💬"}), accessories, actions }.build();
    if detail {
        let facts = vec![
            fact("Agent", agent),
            fact("Project", short.as_str()),
            fact("Branch", text(row, "branch")),
            fact("Messages", row["messages"].as_u64().map(|count| count.to_string()).unwrap_or_default()),
            fact("Updated", updated.map(|at| format!("{} ({})", kit::ago(at), kit::clock(at))).unwrap_or_default()),
            fact("Session ID", text(row, "session")),
        ];
        kit::aside(&mut item, &story(row), &facts);
    }
    item
}

/// Why there are no rows: title, message, and whether Orca itself has to be opened for it.
fn nothing(screen: &Value) -> (&'static str, String) {
    let (index, reason, query) = (&screen["index"], text(screen, "reason"), text(screen, "query").trim());
    if index["enabled"] != true || reason == "disabled" {
        return ("Session Search Is Off", "Turn on the search index in the settings of Orca to search your past conversations.".into());
    }
    if !reason.is_empty() {
        return ("Session Search Is Unavailable", format!("Orca says: {reason}"));
    }
    if !query.is_empty() {
        return ("No Sessions Found", format!("Nothing in the index matches “{}”.", line(query)));
    }
    let message = match index["files"].as_u64() {
        _ if index["busy"] == true => format!("Orca is still indexing ({} of {} files). The search works already.", index["files"], index["due"]),
        Some(files) if files > 0 => format!("Type to search {files} sessions with {} messages.", index["messages"]),
        _ => "Type to search your past conversations with agents.".into(),
    };
    ("Search Sessions", message)
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let hits = array(&screen["rows"]);
    let rows: Vec<Value> = hits.iter().map(|hit| row(hit, screen, view)).collect();
    let mut props = kit::searched("Search all conversations with agents", screen, false);
    props["isShowingDetail"] = json!(screen["detail"] == true && !rows.is_empty());
    let children = if rows.is_empty() {
        let (title, message) = nothing(screen);
        let ids = [view.action("Open Orca", "app", Value::Null), kit::refresh(view)];
        kit::rows_or(rows, title, &message, &ids)
    } else {
        let count = if screen["cut"] == true { format!("{}+ results", rows.len()) } else { kit::count(rows.len(), "result") };
        let took = screen["took"].as_u64().map(|took| format!(" · {took} ms")).unwrap_or_default();
        vec![ui::section(&format!("{count} · by {}{took}", if sort(screen) == "newest" { "time" } else { "relevance" }), rows)]
    };
    Page::new("Search Sessions", kit::list(children, props))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_are_bold_and_the_rest_is_plain() {
        assert_eq!(marked("a *b* [[Найти]] c"), "a \\*b\\* **Найти** c");
        assert_eq!(marked("[[a]][[b"), "**a**\\[\\[b");
        assert_eq!(marked("plain ]]"), "plain \\]\\]");
    }

    #[test]
    fn hits_are_read_leniently() {
        let read = hit(&json!({"sessionId": "s", "cwd": "/srv/app", "updatedAt": "2026-03-05T12:00:00Z", "evidence": 5})).unwrap();
        assert_eq!((text(&read, "title"), text(&read, "agent"), read["updated"].as_i64()), ("app", "unknown", Some(1_772_712_000_000)));
        assert!(hit(&json!({"title": "x"})).is_none() && hit(&json!([])).is_none());
        let index = index(&json!({"enabled": true, "phase": "indexing", "filesIndexed": 1, "filesDue": 3, "sessionsByAgent": {"b": 2, "a": 2, "c": 0, "d": 9}}));
        assert_eq!((&index["agents"], &index["busy"]), (&json!([["d", 9], ["a", 2], ["b", 2]]), &json!(true)));
    }
}
