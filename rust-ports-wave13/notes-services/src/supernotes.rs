//! Supernotes: cards through the public REST API.
use crate::shared::{self as s, Failure, Fields};
use chrono::Local;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{Body, Request},
};

const NAME: &str = "Supernotes";
const API: &str = "https://api.supernotes.app/v1";
const RECENT: &str = "recent";
const KEEP: usize = 20;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == s::DISPOSE {
        return Ok(sdk::unchanged());
    }
    let key = match s::credential(payload, "apiKey", "Supernotes API key") {
        Ok(key) => key,
        Err(text) => {
            if let (s::ACTION, Some((verb, data))) = (op, ui::route(state, payload)) {
                if let Some(done) = s::common(ctx, &verb, &data).await {
                    return done;
                }
            }
            // The text given to Quick Daily must survive the trip to the settings.
            if op == s::RUN && command == "daily" {
                state["form"] = json!({"values": {"content": payload["argumentValues"]["content"]}});
                s::keep_form(ctx, state, command, &text.as_str().into()).await;
            }
            return Ok(s::setup(state, NAME, &text));
        }
    };
    let app = App { ctx, command, key };
    match op {
        s::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(app.render(state));
            };
            app.act(&verb, &data, payload, state).await
        }
        s::SEARCH if matches!(command, "search" | "send") => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 1000));
            tokio::time::sleep(Duration::from_millis(250)).await;
            app.search(state).await;
            Ok(app.render(state))
        }
        s::RUN => app.start(payload, state).await,
        _ => {
            if matches!(command, "search" | "send") {
                app.search(state).await;
            }
            Ok(app.render(state))
        }
    }
}

struct App<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    key: String,
}

impl App<'_> {
    async fn send(&self, request: Request) -> Result<Value, Failure> {
        s::json(request.header("Api-Key", &self.key), NAME, &[&self.key]).await
    }

    async fn start(&self, payload: &Value, state: &mut Value) -> CoreResult {
        *state = json!({"query": "", "recent": self.recent().await});
        match self.command {
            "create" => s::begin_form(self.ctx, state, "create", json!({})).await,
            "daily" => {
                let given = ui::text(&payload["argumentValues"], "content");
                s::begin_form(self.ctx, state, "daily", json!({})).await;
                if !given.trim().is_empty() {
                    if s::join_draft(state, "content", given) {
                        self.daily(state).await;
                    }
                    if state["screen"] == "saved" {
                        return Ok(sdk::no_view("Added to today's card"));
                    }
                }
            }
            "send" => {
                state["selection"] = json!(s::selection(self.ctx).await);
                state["clipboard"] = json!(s::clipboard(self.ctx).await);
                let from = if ui::text(state, "selection").trim().is_empty() { "clipboard" } else { "selection" };
                state["source"] = json!(from);
            }
            _ => {}
        }
        Ok(self.render(state))
    }

    // ------------------------------------------------------------ cards

    async fn recent(&self) -> Value {
        let store = sdk::read_store(self.ctx, RECENT).await.unwrap_or_default();
        s::rows(&store, "cards").iter().take(KEEP).cloned().collect()
    }

    async fn update_recent(&self, state: &mut Value, id: &str, card: Option<Value>) {
        let mut cards = s::rows(state, "recent").to_vec();
        cards.retain(|c| c["id"] != id);
        if let Some(card) = card {
            cards.insert(0, card);
        }
        cards.truncate(KEEP);
        state["recent"] = json!(cards);
        // Only the list of recent cards depends on this file.
        let _ = sdk::update_store(self.ctx, RECENT, move |store| {
            store["cards"] = json!(cards);
            Ok(())
        })
        .await;
    }

    async fn search(&self, state: &mut Value) {
        state["results"] = json!([]);
        state["error"] = Value::Null;
        let query = ui::text(state, "query").to_owned();
        if query.is_empty() {
            return;
        }
        let body = json!({"search": query, "include_membership_statuses": [1, 2]});
        match self.send(Request::post(format!("{API}/cards/get/select"), body)).await {
            Ok(reply) => {
                let cards = reply.as_object().into_iter().flat_map(|map| map.values());
                state["results"] = cards.filter_map(slim).take(100).collect();
            }
            Err(failure) => state["error"] = json!(failure.text),
        }
    }

    /// Creates a card. The service answers 200 with `success: false` for a refused card.
    async fn create(&self, name: &str, markup: &str, tags: &[String]) -> Result<Value, Failure> {
        let mut body = json!({"name": name, "markup": markup});
        if !tags.is_empty() {
            body["tags"] = json!(tags);
        }
        let reply = self.send(Request::post(format!("{API}/cards/simple"), body)).await?;
        let result = reply.get(0).unwrap_or(&reply);
        if result["success"] == false {
            let reason = ui::clean_line(result["payload"].as_str().unwrap_or("no reason was given"), 300);
            return Err(format!("Supernotes did not create the card: {reason}").into());
        }
        Ok(slim(&result["payload"]).unwrap_or_else(|| {
            json!({"id": ui::text(result, "card_id"), "name": name, "markup": markup, "tags": tags})
        }))
    }

    async fn append(&self, id: &str, text: &str) -> Result<(), Failure> {
        let request = Request::new(Method::PUT, format!("{API}/cards/simple/{id}/append")).body(Body::Json(json!(text)));
        s::call(request.header("Api-Key", &self.key), NAME, &[&self.key]).await.map(|_| ())
    }

    async fn append_daily(&self, text: &str) -> Result<(), Failure> {
        let body = json!({"markup": text, "local_date": Local::now().date_naive().to_string()});
        let request = Request::new(Method::PUT, format!("{API}/cards/daily")).body(Body::Json(body));
        s::call(request.header("Api-Key", &self.key), NAME, &[&self.key]).await.map(|_| ())
    }

    async fn daily(&self, state: &mut Value) {
        let text = s::text_of(&state["form"]["values"], "content");
        if text.is_empty() {
            return s::form_error(state, "content", "Enter some text");
        }
        if !s::may_send(self.ctx, state).await {
            return;
        }
        match self.append_daily(&text).await {
            Ok(()) => {
                s::clear_form(self.ctx, state, "daily").await;
                state["screen"] = json!("saved");
                state["saved"] = json!("The text is on today's card.");
            }
            Err(failure) => s::keep_form(self.ctx, state, "daily", &failure).await,
        }
    }

    // ------------------------------------------------------------ actions

    async fn act(&self, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
        if let Some(done) = s::common(self.ctx, verb, data).await {
            return done;
        }
        let id = ui::text(data, "id").to_owned();
        match verb {
            "app" => {
                let target = format!("supernotes:/?preview={}", data.as_str().unwrap_or_default());
                return s::open_app(self.ctx, &target, NAME).await;
            }
            "source" => state["source"] = payload["formValues"]["value"].clone(),
            "save" if self.command == "daily" => {
                s::take_values(state, payload);
                self.daily(state).await;
            }
            "save" => self.save_card(payload, state).await,
            "send" => self.send_clipping(data, state).await,
            "view" => {
                if let Some(card) = find_card(state, &id) {
                    self.update_recent(state, &id, Some(card.clone())).await;
                    state["screen"] = json!("card");
                    state["card"] = card;
                }
            }
            "markup" | "html" => {
                let text = find_card(state, &id).map(|card| card[verb].clone()).unwrap_or_default();
                return s::common(self.ctx, "copy", &text).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            "forget" => self.update_recent(state, &id, None).await,
            "junk" => self.junk(&id, ui::text(data, "name"), state).await,
            "back" => {
                state["screen"] = Value::Null;
                state["error"] = Value::Null;
            }
            "discard" | "again" => {
                s::clear_form(self.ctx, state, self.command).await;
                return self.start(&json!({}), state).await;
            }
            _ => self.search(state).await,
        }
        Ok(self.render(state))
    }

    async fn save_card(&self, payload: &Value, state: &mut Value) {
        let values = s::take_values(state, payload);
        let (name, markup) = (ui::clean_line(ui::text(&values, "name"), 1000), s::text_of(&values, "markup"));
        if name.is_empty() {
            s::form_error(state, "name", "Enter a name");
        }
        if markup.is_empty() {
            s::form_error(state, "markup", "Enter some text");
        }
        if s::has_form_errors(state) || !s::may_send(self.ctx, state).await {
            return;
        }
        match self.create(&name, &markup, &[]).await {
            Ok(card) => {
                s::clear_form(self.ctx, state, "create").await;
                let id = ui::text(&card, "id").to_owned();
                self.update_recent(state, &id, Some(card.clone())).await;
                state["screen"] = json!("card");
                state["card"] = card;
            }
            Err(failure) => s::keep_form(self.ctx, state, "create", &failure).await,
        }
    }

    async fn send_clipping(&self, target: &Value, state: &mut Value) {
        let text = ui::text(state, ui::text(state, "source")).trim().to_owned();
        if text.is_empty() {
            return;
        }
        // The same rule as for forms: an attempt without an answer is not repeated silently.
        state["form"] = json!({
            "values": {"text": text, "target": target["id"], "kind": target["kind"]},
            "sent": state["attempt"], "unsure": state["attempt"].is_object(),
        });
        if !s::may_send(self.ctx, state).await {
            return;
        }
        let name = ui::text(target, "name");
        let result = match ui::text(target, "kind") {
            "daily" => self.append_daily(&text).await.map(|()| "The clipping is on today's card.".to_owned()),
            "new" => {
                let mut tags = vec!["raycast".to_owned()];
                tags.extend(hashtags(&text));
                let title = Some(s::first_line(&text, 80)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Clipping".into());
                match self.create(&title, &text, &tags).await {
                    Ok(card) => {
                        let id = ui::text(&card, "id").to_owned();
                        self.update_recent(state, &id, Some(card)).await;
                        Ok(format!("New card: {title}"))
                    }
                    Err(failure) => Err(failure),
                }
            }
            _ => {
                let id = ui::text(target, "id");
                self.append(id, &text).await.map(|()| format!("Added to: {name}"))
            }
        };
        match result {
            Ok(done) => {
                state["screen"] = json!("saved");
                state["saved"] = json!(done);
                state["attempt"] = Value::Null;
            }
            Err(failure) => {
                state["attempt"] = if failure.unsure { state["form"]["values"].clone() } else { Value::Null };
                state["screen"] = json!("unsent");
                state["error"] = json!(failure.text);
                state["target"] = target.clone();
            }
        }
        state["form"] = Value::Null;
    }

    async fn junk(&self, id: &str, name: &str, state: &mut Value) {
        let detail = format!("\"{}\" moves to Junk in Supernotes.", s::clip(name, 100));
        if !s::confirm(self.ctx, "Junk this card?", &detail, "Junk Card").await {
            return;
        }
        let mut body = json!({});
        body[id] = json!({"membership": {"status": -2}});
        let request = Request::new(Method::PATCH, format!("{API}/cards")).body(Body::Json(body));
        match self.send(request).await {
            Ok(reply) => {
                if let Some(reason) = refused_reason(&reply, id) {
                    state["notice"] = json!(format!("The card was not moved: {reason}"));
                    return;
                }
                self.update_recent(state, id, None).await;
                if let Some(cards) = state["results"].as_array_mut() {
                    cards.retain(|c| c["id"] != id);
                }
                state["screen"] = Value::Null;
                state["notice"] = json!("Moved to Junk");
            }
            Err(failure) => state["notice"] = json!(format!("The card was not moved. {}", failure.text)),
        }
    }

    // ------------------------------------------------------------ views

    fn render(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        match (ui::text(state, "screen"), self.command) {
            ("saved", _) => {
                let text = ui::text(state, "saved").to_owned();
                if self.command != "send" {
                    view.action("Write Another", "again", Value::Null);
                }
                view.action("Open Supernotes", "open", "https://my.supernotes.app/");
                let back = self.command == "send";
                let root = s::detail(&mut view, format!("# Saved\n\n{}", ui::escape_markdown(&text)), vec![], back);
                view.finish(state, NAME, root)
            }
            ("card", _) => self.card_view(view, state),
            ("unsent", _) => self.unsent_view(view, state),
            (_, "create") => {
                let mut fields = Fields::new(state);
                fields.line("name", "Name", "Name of the card").required();
                fields.area("markup", "Text", "Markdown is allowed").required();
                view.submit("Create Card", "save", Value::Null);
                s::form_view(view, state, "Create Card", fields, false)
            }
            (_, "daily") => {
                let mut fields = Fields::new(state);
                fields.area("content", "Text", "Goes to the end of today's card").required();
                view.submit("Add to Daily Card", "save", Value::Null);
                s::form_view(view, state, "Quick Daily", fields, false)
            }
            (_, "send") => self.targets_view(view, state),
            _ => self.search_view(view, state),
        }
    }

    fn targets_view(&self, mut view: View, state: &mut Value) -> Value {
        let source = ui::text(state, "source").to_owned();
        let text = ui::text(state, &source).to_owned();
        let choices = [("selection", "Selected Text"), ("clipboard", "Clipboard")];
        let accessory = view.dropdown("What to send", &source, "source", choices.into_iter());
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let mut children = vec![];
        if text.trim().is_empty() {
            let text = if source == "selection" {
                "No text is selected. Pick Clipboard in the menu, or select text and open the command again."
            } else {
                "The clipboard has no text. Copy something and open the command again."
            };
            children.push(ui::empty("List.EmptyView", "Nothing to send", text, &[refresh]));
        } else {
            let preview = s::preview(&text);
            let daily = view.action("Add to Daily Card", "send", json!({"kind": "daily", "id": "daily"}));
            let new = view.action("Create Card", "send", json!({"kind": "new", "id": "new"}));
            let mut fixed = vec![
                ui::list_item("daily", "Today's Card", "Add to the end", None, vec![daily]),
                ui::list_item("new", "New Card", "Create a card from this text", None, vec![new]),
            ];
            for row in &mut fixed {
                s::pane(row, preview.clone(), vec![]);
            }
            children.push(ui::section("Send To", fixed));
            let searching = !ui::text(state, "query").is_empty();
            let (title, cards) = if searching { ("Search Results", "results") } else { ("Recent Cards", "recent") };
            let mut rows = vec![];
            for card in s::rows(state, cards) {
                let (id, name) = (ui::text(card, "id"), card_name(card));
                let add = view.action("Add to This Card", "send", json!({"kind": "card", "id": id, "name": name}));
                let mut row = ui::list_item(id, &name, "", Some(&s::local_day(ui::text(card, "modified"))), vec![add, refresh.clone()]);
                s::pane(&mut row, preview.clone(), vec![]);
                rows.push(row);
            }
            if let Some(error) = state["error"].as_str() {
                let mut row = ui::list_item("error", "The search did not work", "", None, vec![refresh.clone()]);
                s::pane(&mut row, ui::escape_markdown(error), vec![]);
                rows.push(row);
            } else if searching && rows.is_empty() {
                let mut row = ui::list_item("none", "No card found", "Try another word", None, vec![refresh.clone()]);
                s::pane(&mut row, preview, vec![]);
                rows.push(row);
            }
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": !text.trim().is_empty(),
            "searchBarPlaceholder": "Find a card to add this to", "searchBarAccessory": accessory,
        });
        view.finish(state, "Send Clipping", s::list(props, children))
    }

    fn unsent_view(&self, mut view: View, state: &mut Value) -> Value {
        let text = ui::text(state, ui::text(state, "source")).trim().to_owned();
        view.action("Try Again", "send", state["target"].clone());
        view.action("Copy Text", "copy", text.clone());
        view.action("Open Settings", "settings", Value::Null);
        let mut markdown = format!("# Not sent\n\n{}\n\n", ui::escape_markdown(ui::text(state, "error")));
        if state["attempt"].is_object() {
            markdown.push_str("It may still have arrived. Check the card before you send it again.\n\n");
        }
        markdown.push_str("---\n\n");
        markdown.push_str(&s::preview(&text));
        let root = s::detail(&mut view, markdown, vec![], true);
        view.finish(state, "Send Clipping", root)
    }

    fn search_view(&self, mut view: View, state: &mut Value) -> Value {
        if let Some(text) = state["error"].as_str().map(str::to_owned) {
            return self.with_notice(s::still_searchable(s::failed(state, NAME, &text, false)), state);
        }
        let searching = !ui::text(state, "query").is_empty();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let mut rows = vec![];
        for card in s::rows(state, if searching { "results" } else { "recent" }) {
            let mut ids = card_actions(&mut view, card, true);
            if !searching {
                ids.push(view.action("Remove from Recently Viewed", "forget", json!({"id": card["id"]})));
            }
            ids.push(refresh.clone());
            let tags = s::picked(card, "tags").iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ");
            let day = s::local_day(ui::text(card, "modified"));
            rows.push(ui::list_item(ui::text(card, "id"), &card_name(card), &s::clip(&tags, 100), Some(&day), ids));
        }
        let children = if rows.is_empty() {
            let (title, text) = if searching {
                ("No card found", "Try another word.")
            } else {
                ("Search your cards", "Cards you open here are listed as recently viewed.")
            };
            vec![ui::empty("List.EmptyView", title, text, &[refresh])]
        } else if searching {
            vec![ui::section("Results", rows)]
        } else {
            vec![ui::section("Recently Viewed", rows)]
        };
        let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search cards"});
        let reply = view.finish(state, NAME, s::list(props, children));
        self.with_notice(reply, state)
    }

    fn card_view(&self, mut view: View, state: &mut Value) -> Value {
        let card = state["card"].clone();
        card_actions(&mut view, &card, false);
        let back = self.command != "create";
        if !back {
            view.action("Write Another", "again", Value::Null);
        }
        let mut markdown = String::new();
        if let Some(text) = state["notice"].as_str() {
            markdown = format!("**{}**\n\n---\n\n", ui::escape_markdown(text));
        }
        state["notice"] = Value::Null;
        markdown.push_str(&format!("# {}\n\n{}", ui::escape_markdown(&card_name(&card)), s::note_markdown(ui::text(&card, "markup"))));
        let row = |title: &str, text: &str| s::label("Detail", title, text);
        let metadata = [
            s::tag_row("Detail", "Tags", &s::picked(&card, "tags")),
            row("Color", colour(ui::text(&card, "color"))),
            row("Role", role(&card["perms"])),
            row("Created", &s::local_time(ui::text(&card, "created"))),
            row("Changed", &s::local_time(ui::text(&card, "modified"))),
        ];
        let root = s::detail(&mut view, markdown, metadata.into_iter().flatten().collect(), back);
        view.finish(state, NAME, root)
    }

    fn with_notice(&self, mut reply: Value, state: &mut Value) -> Value {
        if let Some(text) = state["notice"].take().as_str() {
            reply["effects"] = json!([{"kind": "toast", "style": "success", "title": text}]);
        }
        reply
    }
}

fn card_actions(view: &mut View, card: &Value, listed: bool) -> Vec<String> {
    let id = ui::text(card, "id");
    let mut ids = vec![];
    if listed {
        ids.push(view.action("View Card", "view", json!({"id": id})));
    }
    if s::plain_id(id) {
        ids.push(view.action("Open in Supernotes", "app", id));
    }
    ids.push(view.action("Copy Markdown", "markup", json!({"id": id})));
    if !ui::text(card, "html").is_empty() {
        ids.push(view.action("Copy HTML", "html", json!({"id": id})));
    }
    if s::plain_id(id) {
        ids.push(view.action("Junk Card", "junk", json!({"id": id, "name": card_name(card)})));
    }
    ids
}

/// The parts of a card this extension shows.
fn slim(card: &Value) -> Option<Value> {
    let (data, mine) = (&card["data"], &card["membership"]);
    let id = ui::text(data, "id");
    if !s::plain_id(id) {
        return None;
    }
    let mut tags = s::picked(data, "tags");
    for tag in s::picked(mine, "personal_tags") {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let color = mine["personal_color"].as_str().or_else(|| data["color"].as_str());
    Some(json!({
        "id": id,
        "name": ui::clean_line(ui::text(data, "name"), 1000),
        "markup": ui::bounded(ui::text(data, "markup"), 4_000_000),
        "html": ui::bounded(ui::text(data, "html"), 4_000_000),
        "tags": tags, "color": color, "perms": mine["perms"],
        "created": data["created_when"], "modified": data["modified_when"],
    }))
}

/// A card on screen, by id. Actions carry ids only, so long cards are not copied per row.
fn find_card(state: &Value, id: &str) -> Option<Value> {
    let shown = std::iter::once(&state["card"]).chain(s::rows(state, "results")).chain(s::rows(state, "recent"));
    shown.into_iter().find(|card| card["id"] == id).cloned()
}

/// The batch answer reports each card separately.
fn refused_reason(reply: &Value, id: &str) -> Option<String> {
    let entry = match reply {
        Value::Array(list) => list.iter().find(|e| e["card_id"] == id || e["id"] == id).or_else(|| list.first())?,
        Value::Object(map) => map.get(id).unwrap_or(reply),
        _ => return None,
    };
    (entry["success"] == false).then(|| ui::clean_line(entry["payload"].as_str().unwrap_or("no reason was given"), 300))
}

fn card_name(card: &Value) -> String {
    let name = ui::text(card, "name");
    if name.is_empty() { "Untitled card".into() } else { name.to_owned() }
}

fn colour(name: &str) -> &'static str {
    match name {
        "blue" => "Blue",
        "pink" => "Pink",
        "purple" => "Purple",
        "green" => "Green",
        "yellow" => "Yellow",
        "orange" => "Orange",
        "red" => "Red",
        _ => "",
    }
}

fn role(perms: &Value) -> &'static str {
    match perms.as_i64() {
        Some(-1) => "Inherited",
        Some(0) => "None",
        Some(1318) => "Reader",
        Some(1382) => "Contributor",
        Some(1398) => "Editor",
        Some(4094) => "Moderator",
        Some(8190) => "Author",
        _ => "",
    }
}

/// `#words` of a text, without headings such as `# Title` or colours inside links.
fn hashtags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = vec![];
    for word in text.split_whitespace() {
        let Some(tag) = word.strip_prefix('#') else { continue };
        let tag: String = tag.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/')).take(100).collect();
        if tag.chars().any(char::is_alphabetic) && !tags.contains(&tag) && tags.len() < 20 {
            tags.push(tag);
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashtags_are_words_not_headings() {
        assert_eq!(hashtags("# Title #work, #идея! #work #123 a#b ##"), ["work", "идея"]);
        assert!(hashtags("").is_empty());
    }

    #[test]
    fn cards_are_reduced() {
        let card = slim(&json!({
            "data": {"id": "c-1", "name": "Карта\n", "markup": "x", "tags": ["a"], "color": "blue"},
            "membership": {"personal_tags": ["b"], "personal_color": "red", "perms": 8190},
        }))
        .unwrap();
        assert_eq!((card["name"].as_str(), card["color"].as_str()), (Some("Карта"), Some("red")));
        assert_eq!(card["tags"], json!(["a", "b"]));
        assert_eq!(role(&card["perms"]), "Author");
        assert!(slim(&json!({"data": {"id": "../x"}})).is_none());
        assert!(slim(&json!(null)).is_none());
    }

    #[test]
    fn a_refused_card_is_noticed() {
        let reply = json!([{"card_id": "a", "success": false, "payload": "No access"}]);
        assert_eq!(refused_reason(&reply, "a").as_deref(), Some("No access"));
        assert!(refused_reason(&json!([{"card_id": "a", "success": true}]), "a").is_none());
        assert!(refused_reason(&json!([]), "a").is_none());
    }
}
