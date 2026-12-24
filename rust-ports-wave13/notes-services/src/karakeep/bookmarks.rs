//! Bookmark lists, one bookmark, and what can be done with it.
use super::{kind, top, top_mut, App};
use crate::shared::{self as s, Failure};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui::{self, node, View};

const PAGE: usize = 20;
const MOST: usize = 200;
const PICTURE_ROOM: usize = 1_300_000;

impl App<'_> {
    async fn marks_page(&self, source: &str, cursor: &str) -> Result<(Vec<Value>, Value), Failure> {
        let glue = if source.contains('?') { '&' } else { '?' };
        let mut path = format!("api/v1/{source}{glue}limit={PAGE}&includeContent=false");
        if !cursor.is_empty() {
            path.push_str(&format!("&cursor={}", sdk::encode_component(cursor)));
        }
        let reply = self.api.get(&path).await?;
        if !reply["bookmarks"].is_array() {
            return Err("Karakeep sent an answer that could not be read. Check that the server address is right.".into());
        }
        let next = reply["nextCursor"].as_str().map_or(Value::Null, |c| json!(c));
        Ok((s::rows(&reply, "bookmarks").iter().filter_map(slim).collect(), next))
    }

    pub async fn load_marks(&self, state: &mut Value) {
        let screen = top(state);
        let source = ui::text(screen, "source").to_owned();
        let want_lists = screen["pick"] == true && !screen["lists"].is_array();
        let lists = async {
            // The menu of lists is an extra; the bookmarks show without it.
            if want_lists { self.api.all("api/v1/lists", "lists").await.ok() } else { None }
        };
        let (page, lists) = tokio::join!(self.marks_page(&source, ""), lists);
        let screen = top_mut(state);
        if let Some(lists) = lists {
            screen["lists"] = json!(super::library::labelled(&lists));
        }
        screen["online"] = Value::Null;
        screen["moreError"] = Value::Null;
        match page {
            Ok((items, next)) => {
                screen["items"] = json!(items);
                screen["next"] = next;
                screen["error"] = Value::Null;
            }
            Err(failure) => screen["error"] = json!(failure.text),
        }
    }

    pub async fn more_marks(&self, state: &mut Value) {
        let screen = top(state);
        let (source, next) = (ui::text(screen, "source").to_owned(), ui::text(screen, "next").to_owned());
        if next.is_empty() || s::rows(screen, "items").len() >= MOST {
            return;
        }
        let page = self.marks_page(&source, &next).await;
        let screen = top_mut(state);
        match page {
            Ok((items, next)) => {
                screen["next"] = next;
                screen["moreError"] = Value::Null;
                for item in items {
                    let known = s::rows(screen, "items").iter().any(|i| i["id"] == item["id"]);
                    if let (false, Some(list)) = (known, screen["items"].as_array_mut()) {
                        list.push(item);
                    }
                }
            }
            Err(failure) => screen["moreError"] = json!(failure.text),
        }
    }

    /// The menu above the list: everything, or one of the user's lists.
    pub async fn pick_source(&self, state: &mut Value, list: &str) {
        let screen = top_mut(state);
        let known = s::plain_id(list);
        screen["chosen"] = json!(if known { list } else { "" });
        screen["source"] = json!(if known { format!("lists/{list}/bookmarks") } else { "bookmarks".to_owned() });
        self.load_marks(state).await;
    }

    pub async fn search_online(&self, state: &mut Value) {
        let query = ui::text(top(state), "query").to_owned();
        if query.is_empty() {
            return;
        }
        let result = self.api.search(&query).await;
        top_mut(state)["online"] = match result {
            Ok(found) => {
                let items: Vec<Value> = found.iter().filter_map(slim).take(MOST).collect();
                json!({"query": query, "items": items})
            }
            Err(failure) => json!({"query": query, "items": [], "error": failure.text}),
        };
    }

    pub async fn load_mark(&self, state: &mut Value) {
        let id = ui::text(&top(state)["item"], "id").to_owned();
        if !s::plain_id(&id) {
            return;
        }
        match self.api.get(&format!("api/v1/bookmarks/{id}")).await {
            Ok(reply) => {
                if let Some(item) = slim(&reply) {
                    replace(state, &item);
                }
                top_mut(state)["error"] = Value::Null;
            }
            // What the list knows is still worth showing.
            Err(failure) if ui::text(&top(state)["item"], "kind").is_empty() => {
                top_mut(state)["error"] = json!(failure.text);
                return;
            }
            Err(failure) => state["notice"] = json!(format!("Not refreshed. {}", failure.text)),
        }
        let item = top(state)["item"].clone();
        let asset = if ui::text(&item, "assetType") == "image" { ui::text(&item, "assetId") } else { ui::text(&item, "screenshot") };
        let picture = if self.prefs.pictures { self.api.picture(asset, PICTURE_ROOM).await } else { None };
        top_mut(state)["picture"] = json!(picture);
    }

    // ------------------------------------------------------------ actions

    pub async fn mark_action(&self, verb: &str, id: &str, state: &mut Value) {
        let Some(item) = find(state, id) else { return };
        let path = format!("api/v1/bookmarks/{id}");
        match verb {
            "viewMark" => return self.push_mark(state, item).await,
            "editMark" => return self.push(state, json!({"kind": "editMark", "item": item})).await,
            "listMark" => return self.push(state, json!({"kind": "pickList", "mark": id})).await,
            "copyMark" => {
                let text = if ui::text(&item, "kind") == "link" { ui::text(&item, "url") } else { ui::text(&item, "text") };
                return self.copy(state, text).await;
            }
            _ => {}
        }
        let outcome = match verb {
            "favourite" | "archive" => {
                let key = if verb == "favourite" { "favourited" } else { "archived" };
                let on = item[key] != true;
                self.api.done(Method::PATCH, &path, json!({key: on})).await.map(|_| {
                    let mut item = item.clone();
                    item[key] = json!(on);
                    replace(state, &item);
                    if !on {
                        leave(state, &format!("{key}=true"), id);
                    }
                    match (verb, on) {
                        ("favourite", true) => "Added to favorites",
                        ("favourite", false) => "Removed from favorites",
                        (_, true) => "Archived",
                        _ => "Moved out of the archive",
                    }
                })
            }
            "unlistMark" => {
                let list = ui::text(top(state), "list").to_owned();
                self.api.done(Method::DELETE, &format!("api/v1/lists/{list}/bookmarks/{id}"), Value::Null).await.map(|_| {
                    leave(state, &format!("lists/{list}/"), id);
                    "Removed from the list"
                })
            }
            "summarize" => match self.api.summarize(id).await {
                Ok(()) => self.api.get(&path).await.map(|reply| {
                    if let Some(item) = slim(&reply) {
                        replace(state, &item);
                    }
                    "Summary written"
                }),
                Err(failure) => Err(failure),
            },
            "deleteMark" => {
                let detail = format!("\"{}\" is removed from Karakeep for good.", s::clip(&title(&item), 100));
                if !s::confirm(self.ctx, "Delete this bookmark?", &detail, "Delete").await {
                    return;
                }
                self.api.done(Method::DELETE, &path, Value::Null).await.map(|_| {
                    leave(state, "", id);
                    if kind(state) == "mark" {
                        self.pop(state);
                    }
                    "Bookmark deleted"
                })
            }
            _ => return,
        };
        state["notice"] = match outcome {
            Ok(done) => json!(done),
            Err(failure) => json!(format!("Nothing was changed. {}", failure.text)),
        };
    }

    pub async fn push_mark(&self, state: &mut Value, item: Value) {
        self.push(state, json!({"kind": "mark", "item": item})).await;
    }

    pub async fn copy(&self, state: &mut Value, text: &str) {
        let done = sdk::copy(self.ctx, text).await.and_then(|r| ui::checked(r, ""));
        state["notice"] = json!(if done.is_ok() { "Copied" } else { "Tezbar could not write to the clipboard" });
    }

    pub async fn add_to_list(&self, list: &str, state: &mut Value) {
        let mark = ui::text(top(state), "mark").to_owned();
        if !s::plain_id(list) || !s::plain_id(&mark) {
            return;
        }
        match self.api.done(Method::PUT, &format!("api/v1/lists/{list}/bookmarks/{mark}"), Value::Null).await {
            Ok(_) => {
                self.pop(state);
                state["notice"] = json!("Added to the list");
            }
            Err(failure) => state["notice"] = json!(format!("Not added. {}", failure.text)),
        }
    }

    // ------------------------------------------------------------ views

    pub fn marks_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return s::still_searchable(view);
        }
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let screen = top(state);
        let query = ui::text(screen, "query");
        let all = s::rows(screen, "items");
        let mut hits: Vec<(u32, &Value)> = all.iter().map(|item| (score(item, query), item)).filter(|(points, _)| *points > 0).collect();
        if !query.is_empty() {
            hits.sort_by_key(|(points, _)| std::cmp::Reverse(*points));
        }
        let online = Some(&screen["online"]).filter(|o| o["query"] == query && !query.is_empty());
        let extra: Vec<&Value> = online
            .map(|o| s::rows(o, "items"))
            .unwrap_or_default()
            .iter()
            .filter(|item| !hits.iter().any(|(_, known)| known["id"] == item["id"]))
            .collect();
        let room = (900_000 / (hits.len() + extra.len()).max(1)).min(6000);
        let list = ui::text(screen, "list");
        let mut row = |item: &Value| self.mark_row(&mut view, item, list, room, &refresh);
        let rows: Vec<Value> = hits.iter().map(|(_, item)| row(item)).collect();
        let more: Vec<Value> = extra.into_iter().map(&mut row).collect();
        let found = !rows.is_empty() || !more.is_empty();
        let has_more = !screen["next"].is_null() && all.len() < MOST;

        let mut last = vec![];
        let mut note = |id: &str, title: &str, text: &str, action: String| {
            let mut row = ui::list_item(id, title, "", None, vec![action]);
            s::pane(&mut row, ui::escape_markdown(text), vec![]);
            last.push(row);
        };
        if let Some(text) = screen["moreError"].as_str() {
            note("fixed-more", "Older bookmarks did not load", text, view.action("Load More", "more", Value::Null));
        }
        if !query.is_empty() {
            let again = view.action("Search All Bookmarks", "online", Value::Null);
            match online {
                None => note("fixed-online", "Search all bookmarks", "Only loaded bookmarks were searched so far. This asks the server.", again),
                Some(result) if result["error"].is_string() => {
                    note("fixed-online", "The server search did not work", ui::text(result, "error"), again);
                }
                Some(_) if !found => note("fixed-online", "The server found nothing either", "Try another word.", again),
                Some(_) => {}
            }
        }
        let mut children = vec![];
        if !rows.is_empty() || has_more {
            children.push(ui::section("Bookmarks", rows));
        }
        if !more.is_empty() {
            children.push(ui::section("Found on the Server", more));
        }
        let empty = !found && last.is_empty();
        if !last.is_empty() {
            children.push(ui::section("More", last));
        }
        if empty {
            children = vec![ui::empty("List.EmptyView", "No bookmarks here", "Bookmarks you save appear in this list.", std::slice::from_ref(&refresh))];
        }
        let mut props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": !empty,
            "searchBarPlaceholder": "Search bookmarks",
            "pagination": {"hasMore": has_more && query.is_empty(), "pageSize": PAGE},
        });
        if screen["lists"].is_array() {
            let lists: Vec<(&str, &str)> = s::rows(screen, "lists").iter().map(|l| (ui::text(l, "id"), ui::text(l, "label"))).collect();
            let options = std::iter::once(("", "All Bookmarks")).chain(lists);
            props["searchBarAccessory"] = view.dropdown("List", ui::text(screen, "chosen"), "pick", options);
        }
        let title = Some(ui::text(screen, "title")).filter(|t| !t.is_empty()).unwrap_or("Bookmarks").to_owned();
        self.finish(view, state, &title, s::list(props, children))
    }

    fn mark_row(&self, view: &mut View, item: &Value, list: &str, room: usize, refresh: &str) -> Value {
        let p = &self.prefs;
        let mut ids = self.mark_actions(view, item, true);
        if !list.is_empty() {
            ids.push(view.action("Remove from This List", "unlistMark", ui::text(item, "id")));
        }
        ids.push(refresh.to_owned());
        let mut row = ui::list_item(ui::text(item, "id"), &title(item), "", None, ids);
        let mut side = vec![];
        if p.status && item["favourited"] == true {
            side.push(json!({"text": "★", "tooltip": "Favorite"}));
        }
        if p.status && item["archived"] == true {
            side.push(json!({"text": "Archived"}));
        }
        if p.created {
            side.push(json!({"text": s::local_day(ui::text(item, "createdAt"))}));
        }
        row["props"]["accessories"] = json!(side);
        let icon = ui::text(item, "favicon");
        row["props"]["icon"] = match ui::text(item, "kind") {
            "link" if p.icons && !icon.is_empty() => json!(icon),
            "link" => json!("🔗"),
            "text" => json!("📝"),
            _ => json!("📄"),
        };
        let mut markdown = self.body(item, room);
        if p.pictures && !ui::text(item, "image").is_empty() {
            markdown = format!("![]({})\n\n{markdown}", ui::text(item, "image"));
        }
        s::pane(&mut row, markdown, self.facts("List.Item.Detail", item, false));
        row
    }

    /// Everything the preferences let through, or all of it for the bookmark's own screen.
    fn body(&self, item: &Value, room: usize) -> String {
        let (p, own) = (&self.prefs, room == usize::MAX);
        let mut out = format!("## {}\n\n", ui::escape_markdown(&title(item)));
        let mut part = |heading: &str, text: String| {
            if !text.trim().is_empty() {
                if !heading.is_empty() {
                    out.push_str(&format!("### {heading}\n\n"));
                }
                out.push_str(&text);
                out.push_str("\n\n");
            }
        };
        let plain = |key: &str| ui::escape_markdown(&ui::bounded(ui::text(item, key), room));
        if ui::text(item, "kind") == "text" {
            part("", s::note_markdown(&ui::bounded(ui::text(item, "text"), room)));
        }
        if p.description || own {
            part("", plain("description"));
        }
        if p.summary || own {
            part("Summary", plain("summary"));
        }
        if p.note || own {
            part("Note", plain("note"));
        }
        out
    }

    fn facts(&self, prefix: &str, item: &Value, all: bool) -> Vec<Value> {
        let p = &self.prefs;
        let link = ui::text(item, "url");
        let mut rows = vec![];
        if !link.is_empty() {
            rows.push(node(&format!("{prefix}.Metadata.Link"), json!({"title": "Link", "target": link, "text": s::clip(link, 60)}), vec![]));
        }
        let status = match (item["favourited"] == true, item["archived"] == true) {
            (true, true) => "Favorite, archived",
            (true, false) => "Favorite",
            (false, true) => "Archived",
            _ => "",
        };
        rows.extend(s::label(prefix, "File", ui::text(item, "fileName")));
        if p.tags || all {
            rows.extend(s::tag_row(prefix, "Tags", &tag_names(item)));
        }
        if p.status || all {
            rows.extend(s::label(prefix, "Status", status));
        }
        if p.created || all {
            rows.extend(s::label(prefix, "Saved", &s::local_time(ui::text(item, "createdAt"))));
        }
        rows
    }

    fn mark_actions(&self, view: &mut View, item: &Value, listed: bool) -> Vec<String> {
        let id = ui::text(item, "id");
        let link = ui::text(item, "url");
        let is_link = ui::text(item, "kind") == "link";
        let mut ids = vec![];
        if !link.is_empty() {
            ids.push(("openInBrowser", view.action("Open in Browser", "open", link)));
        }
        if listed {
            ids.push(("viewDetail", view.action("View Details", "viewMark", id)));
        }
        if is_link || !ui::text(item, "text").is_empty() {
            ids.push(("copy", view.action(if is_link { "Copy Link" } else { "Copy Text" }, "copyMark", id)));
        }
        ids.push(("edit", view.action("Edit", "editMark", id)));
        let first = if is_link { &self.prefs.link_action } else { &self.prefs.text_action };
        ids.sort_by_key(|(name, _)| name != first);
        let mut ids: Vec<String> = ids.into_iter().map(|(_, id)| id).collect();
        let favourite = if item["favourited"] == true { "Remove from Favorites" } else { "Add to Favorites" };
        let archive = if item["archived"] == true { "Move Out of Archive" } else { "Archive" };
        ids.push(view.action(favourite, "favourite", id));
        ids.push(view.action(archive, "archive", id));
        ids.push(view.action("Add to List", "listMark", id));
        if is_link {
            ids.push(view.action("Write Summary", "summarize", id));
        }
        ids.push(view.action("Open in Karakeep", "open", self.api.page(&format!("dashboard/preview/{id}"))));
        ids.push(view.action("Delete", "deleteMark", id));
        ids
    }

    pub fn mark_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let item = top(state)["item"].clone();
        self.mark_actions(&mut view, &item, false);
        view.action("Refresh", "refresh", Value::Null);
        let mut markdown = self.body(&item, usize::MAX);
        let picture = top(state)["picture"].as_str().or_else(|| item["image"].as_str().filter(|u| self.prefs.pictures && !u.is_empty()));
        if let Some(picture) = picture {
            markdown.push_str(&format!("![]({picture})\n"));
        }
        let root = s::detail(&mut view, markdown, self.facts("Detail", &item, true), false);
        self.finish(view, state, "Bookmark", root)
    }
}

// ---------------------------------------------------------------- bookmark data

pub fn tag_names(item: &Value) -> Vec<String> {
    s::rows(item, "tags").iter().map(|t| ui::text(t, "name").to_owned()).collect()
}

pub fn title(item: &Value) -> String {
    let own = [ui::text(item, "title"), ui::text(item, "pageTitle"), ui::text(item, "fileName")];
    let found = own.into_iter().find(|t| !t.is_empty()).map(str::to_owned);
    let found = found.unwrap_or_else(|| s::first_line(ui::text(item, "text"), 120));
    match (found.is_empty(), ui::text(item, "url")) {
        (false, _) => found,
        (true, "") => "Untitled".into(),
        (true, link) => s::clip(link, 120),
    }
}

/// The parts of a bookmark this extension uses.
pub fn slim(mark: &Value) -> Option<Value> {
    let id = ui::text(mark, "id");
    if !s::plain_id(id) {
        return None;
    }
    let content = &mark["content"];
    let line = |value: &Value, key: &str| ui::clean_line(ui::text(value, key), 2000);
    let picture = |key: &str| {
        // Round brackets would end the Markdown link early.
        s::web_address(ui::text(content, key)).filter(|u| u.starts_with("https://")).map(|u| u.replace('(', "%28").replace(')', "%29"))
    };
    let screenshot = s::rows(mark, "assets").iter().find(|a| a["assetType"] == "screenshot").map(|a| a["id"].clone());
    let tags: Vec<Value> = s::rows(mark, "tags")
        .iter()
        .take(200)
        .map(|t| json!({"id": t["id"], "name": ui::clean_line(ui::text(t, "name"), 200)}))
        .filter(|t| t["name"] != "")
        .collect();
    let link = s::web_address(ui::text(content, "url")).or_else(|| s::web_address(ui::text(content, "sourceUrl")));
    Some(json!({
        "id": id, "title": line(mark, "title"), "pageTitle": line(content, "title"), "fileName": line(content, "fileName"),
        "kind": content["type"].as_str().unwrap_or("link"), "url": link.unwrap_or_default(),
        "description": ui::bounded(ui::text(content, "description"), 20_000),
        "text": ui::text(content, "text"), "favicon": picture("favicon").unwrap_or_default(),
        "image": picture("imageUrl").unwrap_or_default(), "assetType": content["assetType"], "assetId": content["assetId"],
        "summary": ui::bounded(ui::text(mark, "summary"), 20_000), "note": ui::text(mark, "note"),
        "favourited": mark["favourited"] == true, "archived": mark["archived"] == true,
        "createdAt": mark["createdAt"], "screenshot": screenshot, "tags": tags,
    }))
}

/// How well a bookmark fits the query; 0 hides it. Every word has to occur somewhere.
fn score(item: &Value, query: &str) -> u32 {
    let query = query.to_lowercase();
    if query.is_empty() {
        return 1;
    }
    let tags = tag_names(item).join("\n");
    let fields = [
        (ui::text(item, "title"), 10), (ui::text(item, "note"), 7), (ui::text(item, "summary"), 6),
        (ui::text(item, "pageTitle"), 5), (tags.as_str(), 4), (ui::text(item, "url"), 3),
        (ui::text(item, "text"), 3), (ui::text(item, "fileName"), 3), (ui::text(item, "description"), 2),
    ]
    .map(|(text, weight)| (text.to_lowercase(), weight));
    let mut total = 0;
    for word in query.split_whitespace() {
        let points: u32 = fields.iter().filter(|(text, _)| text.contains(word)).map(|(_, weight)| weight).sum();
        if points == 0 {
            return 0;
        }
        total += points;
    }
    let exact = fields.iter().any(|(text, _)| *text == query);
    total + if exact { 50 } else { 0 }
}

fn find(state: &Value, id: &str) -> Option<Value> {
    s::rows(state, "stack").iter().rev().find_map(|screen| {
        std::iter::once(&screen["item"])
            .chain(s::rows(screen, "items"))
            .chain(s::rows(&screen["online"], "items"))
            .find(|item| item["id"] == id)
            .cloned()
    })
}

/// Puts a changed bookmark into every open screen that shows it.
pub fn replace(state: &mut Value, item: &Value) {
    for screen in state["stack"].as_array_mut().into_iter().flatten() {
        if screen["item"]["id"] == item["id"] {
            screen["item"] = item.clone();
        }
        for path in ["/items", "/online/items"] {
            for old in screen.pointer_mut(path).and_then(Value::as_array_mut).into_iter().flatten() {
                if old["id"] == item["id"] {
                    *old = item.clone();
                }
            }
        }
    }
}

/// Takes a bookmark out of the lists whose source contains `source`.
fn leave(state: &mut Value, source: &str, id: &str) {
    for screen in state["stack"].as_array_mut().into_iter().flatten() {
        if !ui::text(screen, "source").contains(source) {
            continue;
        }
        for path in ["/items", "/online/items"] {
            if let Some(list) = screen.pointer_mut(path).and_then(Value::as_array_mut) {
                list.retain(|item| item["id"] != id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark() -> Value {
        json!({
            "id": "b1", "title": null, "createdAt": "2026-01-02T03:04:05Z", "favourited": true, "archived": false,
            "content": {"type": "link", "url": "https://example.com/a", "title": "Пример", "imageUrl": "https://x.example/a(1).png", "favicon": "http://x.example/i"},
            "tags": [{"id": "t1", "name": "Rust"}], "assets": [{"id": "s1", "assetType": "screenshot"}],
        })
    }

    #[test]
    fn bookmarks_are_reduced() {
        let item = slim(&mark()).unwrap();
        assert_eq!(title(&item), "Пример");
        assert_eq!(item["image"], "https://x.example/a%281%29.png");
        assert_eq!((&item["favicon"], &item["screenshot"]), (&json!(""), &json!("s1")));
        assert!(slim(&json!({"id": "../b"})).is_none());
        assert_eq!(title(&slim(&json!({"id": "x", "content": {"type": "text", "text": "\n# Заметка 🙂\nx"}})).unwrap()), "Заметка 🙂");
        assert_eq!(slim(&json!({"id": "x", "content": {"url": "javascript:alert(1)"}})).unwrap()["url"], "");
    }

    #[test]
    fn every_word_must_fit_and_titles_weigh_most() {
        let mut item = slim(&mark()).unwrap();
        assert!(score(&item, "ПРИМЕР rust") > 0);
        assert_eq!(score(&item, "пример python"), 0);
        let in_page = score(&item, "пример");
        item["title"] = json!("Пример");
        assert!(score(&item, "пример") > in_page);
        assert_eq!(score(&item, ""), 1);
    }

    #[test]
    fn changes_reach_every_screen() {
        let mut item = slim(&mark()).unwrap();
        let mut state = json!({"stack": [
            {"source": "bookmarks", "items": [item]}, {"source": "bookmarks?favourited=true", "items": [item]}, {"item": item},
        ]});
        item["title"] = json!("new");
        replace(&mut state, &item);
        assert_eq!(state["stack"][0]["items"][0]["title"], "new");
        assert_eq!(state["stack"][2]["item"]["title"], "new");
        leave(&mut state, "favourited=true", "b1");
        assert_eq!(state["stack"][0]["items"].as_array().unwrap().len(), 1);
        assert_eq!(state["stack"][1]["items"], json!([]));
    }
}
