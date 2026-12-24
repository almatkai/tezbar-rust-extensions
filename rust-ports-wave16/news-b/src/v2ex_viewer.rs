//! V2EX: topics by node, the newest and the hottest ones, replies, notifications and the token.
use crate::{markup::{self, Doc, ROOT}, shared::{self, Row, ACTION, MORE, PAGE, REFRESH, RUN}};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Request}};

const SITE: &str = "https://www.v2ex.com";
const TOKENS: &str = "https://www.v2ex.com/settings/tokens";
const NODE: &str = "v2ex-node";
/// Names of nodes, which practically never change.
const NODES: &str = "nodes";
const MAX_NODES: usize = 60;
const MAX_TOPICS: usize = 300;
const MAX_REPLIES: usize = 400;

struct Task<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    token: String,
    nodes: Vec<String>,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let task = Task { ctx, command, token: shared::pref(payload, "token"), nodes: node_names(&shared::pref(payload, "nodes")) };
    let public = matches!(command, "viewLatestTopics" | "viewHotTopics");
    if task.token.is_empty() && !public {
        return match (op, ui::route(state, payload)) {
            (ACTION, Some((verb, data))) => shared::common(ctx, &verb, &data).await,
            _ => Ok(shared::setup(
                state,
                "V2EX",
                "Create a personal access token on V2EX and paste it as “Token” in the settings.",
                Some(("Get a Token", TOKENS)),
            )),
        };
    }
    match op {
        RUN => {
            *state = json!({});
            if command == "viewNodeTopics" {
                let node = shared::recall(ctx, NODE).await;
                let known = task.nodes.iter().find(|name| node == name.as_str()).or(task.nodes.first());
                state["node"] = json!(known.ok_or("Add at least one node in the extension settings, for example: programmer")?);
                state["names"] = task.titles().await;
            }
            task.load(state).await
        }
        REFRESH => task.load(state).await,
        MORE => task.more(state).await,
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => task.act(state, &verb, data, shared::chosen(payload)).await,
            None => Ok(task.draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

fn node_names(raw: &str) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for name in raw.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';')) {
        let valid = !name.is_empty() && name.len() <= 60 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if valid && names.len() < MAX_NODES && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// One call of the API with the token. It wraps every answer in `success`, `message` and `result`.
async fn call(token: &str, method: Method, path: &str) -> Result<Value, String> {
    let request = Request::new(method, format!("{SITE}/api/v2/{path}")).bearer(token).header("Accept", "application/json");
    let data = request.timeout(15).json().await?;
    if data["success"] == false {
        let reason = ui::clean_line(ui::text(&data, "message"), 300);
        return Err(if reason.is_empty() { "V2EX refused the request".into() } else { format!("V2EX answered: {reason}") });
    }
    Ok(data)
}

async fn rows(token: &str, path: &str, read: fn(&Value) -> Option<Value>) -> Result<Vec<Value>, String> {
    let data = call(token, Method::GET, path).await?;
    let items = data["result"].as_array().ok_or("V2EX did not return a list")?;
    Ok(items.iter().filter_map(read).collect())
}

fn seconds(item: &Value, name: &str) -> i64 {
    item[name].as_i64().unwrap_or_default().saturating_mul(1000)
}

fn number(item: &Value, name: &str) -> Option<String> {
    item[name].as_i64().filter(|id| *id > 0).map(|id| id.to_string())
}

fn words(item: &Value) -> String {
    let html = ui::text(item, "content_rendered");
    if html.is_empty() { ui::escape_markdown(&ui::bounded(ui::text(item, "content"), 60_000)) } else { markup::markdown(html) }
}

fn topic(item: &Value) -> Option<Value> {
    let id = number(item, "id")?;
    let touched = ["last_touched", "last_modified", "created"].into_iter().map(|name| seconds(item, name)).find(|time| *time > 0);
    let icons = [ui::text(&item["node"], "avatar_mini"), ui::text(&item["member"], "avatar_normal")];
    Some(json!({
        "url": web::safe_link(ui::text(item, "url")).unwrap_or_else(|| format!("{SITE}/t/{id}")),
        "id": id,
        "title": ui::clean_line(ui::text(item, "title"), 1200),
        "node": ui::clean_line(ui::text(&item["node"], "title"), 200),
        "author": ui::clean_line(ui::text(&item["member"], "username"), 200),
        "icon": icons.into_iter().find_map(web::safe_link).filter(|link| link.starts_with("https://")),
        "created": seconds(item, "created"),
        "touched": touched,
        "replies": item["replies"].as_u64().unwrap_or_default(),
        "text": shared::shorten(&words(item), 30_000),
    }))
}

fn reply(item: &Value) -> Option<Value> {
    Some(json!({
        "id": number(item, "id")?,
        "author": ui::clean_line(ui::text(&item["member"], "username"), 200),
        "created": seconds(item, "created"),
        "text": shared::shorten(&words(item), 6000),
    }))
}

/// The text is a line of HTML with links to the person and the topic.
fn notification(item: &Value) -> Option<Value> {
    let doc = Doc::html(ui::text(item, "text"));
    let link = doc.first(ROOT, |id| doc.name(id) == "a" && doc.attr(id, "href").trim_start_matches(SITE).starts_with("/t/"));
    let target = link.map(|id| doc.attr(id, "href").trim_start_matches(SITE).to_owned()).unwrap_or_default();
    let payload = match ui::text(item, "payload_rendered") {
        "" => ui::escape_markdown(&ui::bounded(ui::text(item, "payload"), 20_000)),
        html => markup::markdown(html),
    };
    Some(json!({
        "id": number(item, "id")?,
        "who": ui::clean_line(ui::text(&item["member"], "username"), 200),
        "what": ui::clean_line(&doc.text(ROOT), 1200),
        "topic": ui::clean_line(&link.map(|id| doc.text(id)).unwrap_or_default(), 600),
        "url": web::safe_link(&format!("{SITE}{target}")).filter(|_| !target.is_empty()),
        "created": seconds(item, "created"),
        "text": shared::shorten(&payload, 6000),
    }))
}

impl Task<'_> {
    /// Asks only for the nodes whose names are not known yet.
    async fn titles(&self) -> Value {
        let mut names = sdk::read_store(self.ctx, NODES).await.unwrap_or_default();
        let mut running = tokio::task::JoinSet::new();
        for node in self.nodes.iter().filter(|node| names[node.as_str()].is_null()) {
            let (token, node) = (self.token.clone(), node.clone());
            running.spawn(async move { (call(&token, Method::GET, &format!("nodes/{node}")).await, node) });
        }
        let mut found = vec![];
        while let Some(done) = running.join_next().await {
            let Ok((Ok(data), node)) = done else { continue };
            let title = ui::clean_line(ui::text(&data["result"], "title"), 200);
            if !title.is_empty() {
                names[node.as_str()] = json!(title);
                found.push((node, title));
            }
        }
        if !found.is_empty() {
            let _ = sdk::update_store(self.ctx, NODES, move |saved| {
                for (node, title) in found {
                    saved[node] = json!(title);
                }
                Ok(())
            })
            .await;
        }
        names
    }

    async fn act(&self, state: &mut Value, verb: &str, data: Value, choice: String) -> CoreResult {
        match verb {
            "refresh" => return self.load(state).await,
            "more" => return self.more(state).await,
            "node" => {
                if !self.nodes.contains(&choice) || choice == ui::text(state, "node") {
                    return Ok(self.draw(state));
                }
                *state = json!({"node": choice, "names": state["names"].take()});
                shared::remember(self.ctx, NODE, choice).await;
                return self.load(state).await;
            }
            "topic" => {
                state["topic"] = shared::list(&state["data"]).iter().find(|topic| topic["id"] == data).cloned().unwrap_or_default();
                state["replies"] = Value::Null;
                return self.load(state).await;
            }
            "back" => state["topic"] = Value::Null,
            "delete" => return self.delete(state, data.as_str().unwrap_or_default()).await,
            "copy-token" => return ui::copy_text(self.ctx, &self.token, "Token copied").await,
            _ => return shared::common(self.ctx, verb, &data).await,
        }
        Ok(self.draw(state))
    }

    async fn delete(&self, state: &mut Value, id: &str) -> CoreResult {
        let message = "This removes the notification from your V2EX account. It cannot be undone.";
        if !shared::confirm(self.ctx, "Delete this notification?", message, "Delete").await? {
            return Ok(sdk::unchanged());
        }
        call(&self.token, Method::DELETE, &format!("notifications/{id}")).await?;
        if let Some(all) = state["data"].as_array_mut() {
            all.retain(|item| item["id"] != id);
        }
        Ok(shared::with_notice(self.draw(state), "Notification deleted"))
    }

    async fn load(&self, state: &mut Value) -> CoreResult {
        if state["topic"].is_object() {
            self.open(state).await?;
            return Ok(self.draw(state));
        }
        let loaded = match self.command {
            "viewLatestTopics" => self.public("latest").await,
            "viewHotTopics" => self.public("hot").await,
            "viewToken" => call(&self.token, Method::GET, "token").await.map(|data| data["result"].clone()),
            _ => self.page(state, 1).await.map(Value::from),
        };
        state["page"] = json!(1);
        state["more"] = json!(self.paged() && loaded.as_ref().is_ok_and(|all| !shared::list(all).is_empty()));
        shared::keep(state, loaded)?;
        Ok(self.draw(state))
    }

    fn paged(&self) -> bool {
        matches!(self.command, "viewNodeTopics" | "viewNotifications")
    }

    async fn public(&self, name: &str) -> Result<Value, String> {
        let data = shared::json(&format!("{SITE}/api/topics/{name}.json")).await?;
        let topics = data.as_array().ok_or("V2EX did not return a list of topics")?;
        Ok(topics.iter().filter_map(topic).take(PAGE).collect())
    }

    async fn page(&self, state: &Value, page: u64) -> Result<Vec<Value>, String> {
        if self.command == "viewNotifications" {
            return rows(&self.token, &format!("notifications?p={page}"), notification).await;
        }
        rows(&self.token, &format!("nodes/{}/topics?p={page}", ui::text(state, "node")), topic).await
    }

    /// The topic with its author and the first replies. The text from the list is already there,
    /// so a failure is a note on the page.
    async fn open(&self, state: &mut Value) -> Result<(), String> {
        let id = ui::text(&state["topic"], "id").to_owned();
        let result = if self.token.is_empty() {
            Err("Add your V2EX token in the settings to read replies.".to_owned())
        } else {
            rows(&self.token, &format!("topics/{id}/replies?p=1"), reply).await
        };
        match result {
            Ok(replies) => {
                state["replies"] = json!(replies);
                state["repliesPage"] = json!(1);
                state["problem"] = Value::Null;
            }
            Err(reason) if state["replies"].is_null() => state["problem"] = json!(reason),
            Err(reason) => return Err(reason),
        }
        // Topics of a node come without their author.
        if ui::text(&state["topic"], "author").is_empty() && !self.token.is_empty() {
            let full = call(&self.token, Method::GET, &format!("topics/{id}")).await.ok();
            if let Some(full) = full.and_then(|data| topic(&data["result"])) {
                state["topic"] = full;
            }
        }
        Ok(())
    }

    async fn more(&self, state: &mut Value) -> CoreResult {
        let reading = state["topic"].is_object();
        let (list, page, limit) = if reading { ("replies", "repliesPage", MAX_REPLIES) } else { ("data", "page", MAX_TOPICS) };
        if !reading && state["more"] != true {
            return Ok(sdk::unchanged());
        }
        let next = state[page].as_u64().unwrap_or(1) + 1;
        let found = if reading {
            rows(&self.token, &format!("topics/{}/replies?p={next}", ui::text(&state["topic"], "id")), reply).await?
        } else {
            self.page(state, next).await?
        };
        let mut all = shared::list(&state[list]).to_vec();
        let before = all.len();
        for item in found {
            if all.len() < limit && !all.iter().any(|known| known["id"] == item["id"]) {
                all.push(item);
            }
        }
        state[page] = json!(next);
        if reading {
            // A page without new replies was the last one, whatever the counter says.
            state["ended"] = json!(all.len() == before || all.len() >= limit);
        } else {
            state["more"] = json!(all.len() > before && all.len() < limit);
        }
        state[list] = json!(all);
        Ok(self.draw(state))
    }

    fn draw(&self, state: &mut Value) -> Value {
        if state["topic"].is_object() {
            return draw_topic(state);
        }
        if self.command == "viewToken" {
            return self.draw_token(state);
        }
        let mut view = View::default();
        let mut props = json!({"__hasMore": state["more"] == true});
        let (title, placeholder) = match self.command {
            "viewLatestTopics" => ("Latest Topics on V2EX", "Filter topics"),
            "viewHotTopics" => ("Hot Topics on V2EX", "Filter topics"),
            "viewNotifications" => ("V2EX Notifications", "Filter notifications"),
            _ => ("V2EX Topics by Node", "Filter topics"),
        };
        props["searchBarPlaceholder"] = json!(placeholder);
        if self.command == "viewNodeTopics" {
            let name = |node: &str| match ui::text(&state["names"], node) {
                "" => node.to_owned(),
                title => title.to_owned(),
            };
            let options: Vec<_> = self.nodes.iter().map(|node| (node.as_str(), name(node))).collect();
            let options = options.iter().map(|(node, title)| (*node, title.as_str()));
            props["searchBarAccessory"] = view.dropdown("Node", ui::text(state, "node"), "node", options);
        }
        let all = state["data"].take();
        let items = shared::list(&all);
        let children = if let Some(reason) = state["error"].as_str() {
            vec![shared::failed(&mut view, "Could not load V2EX", reason)]
        } else if items.is_empty() {
            let ids = [shared::refresh(&mut view)];
            vec![ui::empty("List.EmptyView", "Nothing here", "V2EX has nothing to show in this list right now.", &ids)]
        } else {
            let again = shared::refresh(&mut view);
            if self.command == "viewNotifications" {
                props["isShowingDetail"] = json!(true);
                items.iter().map(|item| notification_row(&mut view, item, items.len(), &again)).collect()
            } else {
                items.iter().map(|item| topic_row(&mut view, item, &again)).collect()
            }
        };
        state["data"] = all;
        view.finish(state, title, ui::node("List", props, children))
    }

    /// The token itself is a password for the account, so the page shows only its end.
    fn draw_token(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let ids = vec![
            view.action("Copy Token", "copy-token", Value::Null),
            view.action("Manage Tokens on V2EX", "open", TOKENS),
            shared::refresh(&mut view),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let count = self.token.chars().count();
        let end: String = if count < 16 { String::new() } else { self.token.chars().skip(count - 4).collect() };
        let mut markdown = format!("# V2EX Token\n\n`••••••••{}`\n\n", end.replace('`', ""));
        let data = &state["data"];
        let facts = match state["error"].as_str() {
            Some(reason) => {
                markdown += &format!("**Could not load the details.** {}", ui::escape_markdown(reason));
                vec![]
            }
            None => {
                markdown += "Copy Token puts the whole token on the clipboard.";
                token_facts(data)
            }
        };
        view.finish(state, "V2EX Token", shared::detail(&markdown, facts, None, ids))
    }
}

fn token_facts(data: &Value) -> Vec<Value> {
    let (created, lasts) = (seconds(data, "created"), seconds(data, "expiration"));
    let used = match seconds(data, "last_used") {
        0 => "Never".to_owned(),
        time => shared::stamp(time),
    };
    let expires = if created > 0 && lasts > 0 { shared::stamp(created.saturating_add(lasts)) } else { String::new() };
    let count = |name: &str, unit: &str| data[name].as_u64().map(|count| format!("{count} {unit}")).unwrap_or_default();
    let facts = [
        shared::tags("Scope", std::slice::from_ref(&data["scope"])),
        shared::fact("Last Used", &used),
        shared::fact("Used", &count("total_used", "times")),
        shared::fact("Created", &shared::stamp(created)),
        shared::fact("Good For", &count("good_for_days", "days")),
        shared::fact("Expires", &expires),
    ];
    facts.into_iter().flatten().collect()
}

fn topic_row(view: &mut View, topic: &Value, again: &str) -> Value {
    let field = |name| ui::text(topic, name);
    let mut ids = vec![view.action("Show Topic", "topic", field("id"))];
    ids.extend(shared::link_ids(view, field("url")));
    ids.push(again.to_owned());
    Row::new(field("id"), if field("icon").is_empty() { "💬" } else { field("icon") }, field("title"))
        .subtitle(field("node"))
        .words(&[field("author")])
        .note(&format!("💬 {}", topic["replies"]))
        .note(&shared::ago(topic["touched"].as_i64().unwrap_or_default()))
        .actions(ids)
}

fn notification_row(view: &mut View, item: &Value, rows: usize, again: &str) -> Value {
    let field = |name| ui::text(item, name);
    let mut ids: Vec<_> = shared::open_action(view, "Open Topic", field("url")).into_iter().collect();
    ids.push(view.action("Open All Notifications", "open", format!("{SITE}/notifications")));
    let delete = view.action("Delete Notification", "delete", field("id"));
    shared::key(view, &delete, "d", &["cmd"]);
    ids.extend([delete, again.to_owned()]);
    let text = format!("{}\n\n{}", ui::escape_markdown(field("what")), shared::pane_text(field("text"), rows));
    let facts = [
        shared::fact("From", field("who")),
        shared::fact("Topic", field("topic")),
        shared::fact("Received", &shared::stamp(item["created"].as_i64().unwrap_or_default())),
    ];
    let title = if field("what").is_empty() { field("who") } else { field("what") };
    Row::new(field("id"), "🔔", title)
        .note(&shared::ago(item["created"].as_i64().unwrap_or_default()))
        .words(&[field("who"), field("topic")])
        .pane(&text, facts.into_iter().flatten().collect())
        .actions(ids)
}

fn draw_topic(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = shared::back(&mut view);
    let topic = &state["topic"];
    let field = |name| ui::text(topic, name);
    let mut ids = shared::link_ids(&mut view, field("url"));
    let replies = shared::list(&state["replies"]);
    let count = topic["replies"].as_u64().unwrap_or_default();
    let mut markdown = format!("# {}\n\n{}\n\n---\n\n", ui::escape_markdown(field("title")), field("text"));
    if let Some(reason) = state["problem"].as_str() {
        markdown += &format!("**Could not load the replies.** {}", ui::escape_markdown(reason));
    } else if replies.is_empty() {
        markdown += "*No replies yet.*";
    } else {
        markdown += &format!("## Replies ({})\n\n", count.max(replies.len() as u64));
        for (index, reply) in replies.iter().enumerate() {
            let when = shared::ago(reply["created"].as_i64().unwrap_or_default());
            markdown += &format!("**{}** · #{} · {when}\n\n{}\n\n", ui::escape_markdown(ui::text(reply, "author")), index + 1, ui::text(reply, "text"));
        }
    }
    if count > replies.len() as u64 && !replies.is_empty() && state["ended"] != true {
        ids.push(view.action("Load More Replies", "more", Value::Null));
    }
    if ui::text(state, "problem").contains("settings") {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    ids.push(shared::refresh(&mut view));
    let facts = [
        shared::fact("Node", field("node")),
        shared::fact("Author", field("author")),
        shared::fact("Created", &shared::stamp(topic["created"].as_i64().unwrap_or_default())),
        shared::fact("Replies", &count.to_string()),
    ];
    let title = field("title").to_owned();
    // Long discussions have to fit into one view.
    let page = shared::detail(&shared::shorten(&markdown, 400_000), facts.into_iter().flatten().collect(), Some(back), ids);
    view.finish(state, &title, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_from_the_settings() {
        assert_eq!(node_names(" programmer,create  programmer ../x 分享 qna;"), ["programmer", "create", "qna"]);
        assert!(node_names("").is_empty());
    }

    #[test]
    fn notifications_name_their_topic() {
        let item = json!({"id": 9, "member": {"username": "аня"}, "created": 5, "payload": "Да *",
            "text": "<a href=\"/member/a\"><strong>аня</strong></a> 在回复 <a href=\"/t/12#reply3\" class=\"topic-link\">Тема 🎉</a> 时提到了你"});
        let read = notification(&item).unwrap();
        assert_eq!((&read["topic"], &read["url"]), (&json!("Тема 🎉"), &json!("https://www.v2ex.com/t/12#reply3")));
        assert_eq!((ui::text(&read, "what").starts_with("аня 在回复"), &read["text"]), (true, &json!("Да \\*")));
        let odd = notification(&json!({"id": 1, "text": "<a href=\"javascript:x\">y"})).unwrap();
        assert_eq!((&odd["url"], &odd["topic"]), (&json!(null), &json!("")));
        assert_eq!(notification(&json!({"text": "x"})), None);
    }

    #[test]
    fn topics_have_a_link_even_without_an_address() {
        let read = topic(&json!({"id": 7, "title": "x", "url": "javascript:x", "created": 3, "content_rendered": "<b>a</b>"})).unwrap();
        assert_eq!((&read["url"], &read["touched"], &read["text"]), (&json!("https://www.v2ex.com/t/7"), &json!(3000), &json!("**a**")));
        assert_eq!(topic(&json!({"id": "7"})), None);
    }
}
