//! Lists, tags, highlights and backups.
use super::{kind, top, top_mut, App};
use crate::shared as s;
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui::{self, View};

impl App<'_> {
    /// Lists and tags for the screens built from them.
    pub async fn load_library(&self, state: &mut Value) {
        let kind = kind(state);
        let is_form = !matches!(kind.as_str(), "lists" | "pickList" | "tags");
        // A form keeps what it has: reloading it must not disturb the typed text.
        if is_form && top(state)["lists"].is_array() {
            return;
        }
        let want_lists = kind != "tags";
        let want_tags = matches!(kind.as_str(), "tags" | "createBookmark" | "createNote");
        let lists = async { if want_lists { self.api.all("api/v1/lists", "lists").await.map(Some) } else { Ok(None) } };
        let tags = async { if want_tags { self.api.all("api/v1/tags", "tags").await.map(Some) } else { Ok(None) } };
        let result = tokio::try_join!(lists, tags);
        let screen = top_mut(state);
        screen["error"] = Value::Null;
        screen["missing"] = Value::Null;
        match result {
            Ok((lists, tags)) => {
                if let Some(lists) = lists {
                    screen["lists"] = json!(labelled(&lists));
                }
                if let Some(mut tags) = tags {
                    let count = |t: &Value| t["numBookmarks"].as_u64().unwrap_or(0);
                    tags.sort_by(|a, b| count(b).cmp(&count(a)).then_with(|| ui::text(a, "name").to_lowercase().cmp(&ui::text(b, "name").to_lowercase())));
                    screen["tags"] = tags
                        .iter()
                        .take(2000)
                        .map(|t| json!({"id": t["id"], "name": ui::clean_line(ui::text(t, "name"), 200), "count": count(t)}))
                        .collect();
                }
            }
            // The text fields of a form work without them.
            Err(failure) if is_form => screen["missing"] = json!(failure.text),
            Err(failure) => screen["error"] = json!(failure.text),
        }
    }

    pub async fn load_highlights(&self, state: &mut Value, more: bool) {
        let screen = top(state);
        let have = s::rows(screen, "items").len();
        let next = ui::text(screen, "next").to_owned();
        if more && (next.is_empty() || have >= 500) {
            return;
        }
        let mut path = "api/v1/highlights?limit=50".to_owned();
        if more {
            path.push_str(&format!("&cursor={}", sdk::encode_component(&next)));
        }
        let result = self.api.get(&path).await;
        let screen = top_mut(state);
        screen["error"] = Value::Null;
        screen["moreError"] = Value::Null;
        match result {
            Ok(reply) if reply["highlights"].is_array() => {
                if !more || !screen["items"].is_array() {
                    screen["items"] = json!([]);
                }
                screen["next"] = reply["nextCursor"].clone();
                for item in s::rows(&reply, "highlights") {
                    let known = s::rows(screen, "items").iter().any(|i| i["id"] == item["id"]);
                    if known || !s::plain_id(ui::text(item, "id")) {
                        continue;
                    }
                    if let Some(items) = screen["items"].as_array_mut() {
                        items.push(json!({
                            "id": item["id"], "mark": item["bookmarkId"], "text": ui::bounded(ui::text(item, "text"), 20_000),
                            "note": ui::text(item, "note"), "color": item["color"].as_str().unwrap_or("yellow"), "created": item["createdAt"],
                        }));
                    }
                }
            }
            Ok(_) => screen["error"] = json!("Karakeep sent an answer that could not be read. Check that the server address is right."),
            Err(failure) => screen[if more { "moreError" } else { "error" }] = json!(failure.text),
        }
    }

    pub async fn load_backups(&self, state: &mut Value) {
        let result = self.api.all("api/v1/backups", "backups").await;
        let screen = top_mut(state);
        match result {
            Ok(mut items) => {
                items.sort_by(|a, b| ui::text(b, "createdAt").cmp(ui::text(a, "createdAt")));
                let waiting = items.iter().any(|b| b["status"] == "pending");
                screen["items"] = json!(items);
                screen["error"] = Value::Null;
                // Look again while the server is still working, for about five minutes.
                let looks = screen["looks"].as_u64().unwrap_or(0);
                if waiting && looks < 60 {
                    screen["looks"] = json!(looks + 1);
                    let ctx = self.ctx.clone();
                    let _ = self.ctx.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(if looks < 10 { 2 } else { 6 })).await;
                        let _ = ctx.invalidate();
                    });
                } else if !waiting {
                    screen["looks"] = json!(0);
                }
            }
            Err(failure) => screen["error"] = json!(failure.text),
        }
    }

    pub async fn library_action(&self, verb: &str, id: &str, state: &mut Value) {
        let item = |state: &Value, key: &str| s::rows(top(state), key).iter().find(|x| x["id"] == id).cloned().unwrap_or(top(state)["item"].clone());
        match verb {
            "copyHighlight" => {
                let text = item(state, "items");
                return self.copy(state, ui::text(&text, "text")).await;
            }
            "markOf" => return self.push_mark(state, json!({"id": id})).await,
            "createBackup" => {
                state["notice"] = match self.api.done(Method::POST, "api/v1/backups", Value::Null).await {
                    Ok(_) => json!("Backup started"),
                    Err(failure) => json!(format!("No backup was started. {}", failure.text)),
                };
                top_mut(state)["looks"] = json!(0);
                return self.load_backups(state).await;
            }
            _ => {}
        }
        let (question, name, path) = match verb {
            "deleteList" => ("Delete this list?", item(state, "lists")["name"].clone(), "lists"),
            "deleteTag" => ("Delete this tag?", item(state, "tags")["name"].clone(), "tags"),
            "deleteHighlight" => ("Delete this highlight?", item(state, "items")["text"].clone(), "highlights"),
            _ => ("Delete this backup?", json!(s::local_time(ui::text(&item(state, "items"), "createdAt"))), "backups"),
        };
        let keeps = matches!(verb, "deleteList" | "deleteTag");
        let detail = format!(
            "\"{}\" is removed for good.{}",
            s::clip(&ui::clean_line(name.as_str().unwrap_or_default(), 1000), 100),
            if keeps { " The bookmarks stay." } else { "" }
        );
        if !s::confirm(self.ctx, question, &detail, "Delete").await {
            return;
        }
        match self.api.done(Method::DELETE, &format!("api/v1/{path}/{id}"), Value::Null).await {
            Ok(_) => {
                if kind(state) == "highlight" {
                    self.pop(state);
                }
                self.load(state).await;
                state["notice"] = json!("Deleted");
            }
            Err(failure) => state["notice"] = json!(format!("Nothing was deleted. {}", failure.text)),
        }
    }

    // ------------------------------------------------------------ views

    pub fn lists_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let create = view.action("Create List", "push", json!({"kind": "createList"}));
        let mut fixed = vec![];
        for (id, title, icon, source, page) in [
            ("fixed-favorites", "Favorites", "⭐", "bookmarks?favourited=true", "dashboard/favourites"),
            ("fixed-archive", "Archive", "🗄️", "bookmarks?archived=true", "dashboard/archive"),
        ] {
            let ids = vec![
                view.action("Show Bookmarks", "push", json!({"kind": "marks", "source": source, "title": title})),
                view.action("Open in Browser", "open", self.api.page(page)),
                create.clone(),
                refresh.clone(),
            ];
            let mut row = ui::list_item(id, title, "", None, ids);
            row["props"]["icon"] = json!(icon);
            fixed.push(row);
        }
        let mut rows = vec![];
        for list in s::rows(top(state), "lists") {
            let (id, name) = (ui::text(list, "id"), ui::text(list, "name"));
            let smart = list["type"] == "smart";
            let mut screen = json!({"kind": "marks", "source": format!("lists/{id}/bookmarks"), "title": name});
            if !smart {
                screen["list"] = json!(id);
            }
            let ids = vec![
                view.action("Show Bookmarks", "push", screen),
                view.action("Open in Browser", "open", self.api.page(&format!("dashboard/lists/{id}"))),
                view.action("Edit List", "push", json!({"kind": "editList", "item": list})),
                create.clone(),
                view.action("Delete List", "deleteList", id),
                refresh.clone(),
            ];
            let depth = list["depth"].as_u64().unwrap_or(0).min(8) as usize;
            let mut row = ui::list_item(id, &format!("{}{}", "    ".repeat(depth), ui::text(list, "label")), &s::clip(ui::text(list, "description"), 120), smart.then_some("Smart"), ids);
            row["props"]["icon"] = json!(ui::text(list, "icon"));
            rows.push(row);
        }
        let mut children = vec![ui::section("Always There", fixed)];
        if !rows.is_empty() {
            children.push(ui::section("Your Lists", rows));
        }
        let root = s::list(json!({"searchBarPlaceholder": "Filter lists"}), children);
        self.finish(view, state, "Lists", root)
    }

    pub fn pick_list_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let create = view.action("Create List", "push", json!({"kind": "createList"}));
        let mut rows = vec![];
        for list in s::rows(top(state), "lists").iter().filter(|l| l["type"] != "smart") {
            let add = view.action("Add to This List", "addTo", ui::text(list, "id"));
            let mut row = ui::list_item(ui::text(list, "id"), ui::text(list, "label"), "", None, vec![add, create.clone()]);
            row["props"]["icon"] = json!(ui::text(list, "icon"));
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No lists yet", "Create a list first. Smart lists fill themselves.", &[create]));
        }
        let root = s::list(json!({"searchBarPlaceholder": "Choose a list"}), rows);
        self.finish(view, state, "Add to List", root)
    }

    pub fn tags_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let create = view.action("Create Tag", "push", json!({"kind": "createTag"}));
        let mut rows = vec![];
        for tag in s::rows(top(state), "tags") {
            let (id, name) = (ui::text(tag, "id"), ui::text(tag, "name"));
            let ids = vec![
                view.action("Show Bookmarks", "push", json!({"kind": "marks", "source": format!("tags/{id}/bookmarks"), "title": name})),
                view.action("Open in Browser", "open", self.api.page(&format!("dashboard/tags/{id}"))),
                view.action("Rename Tag", "push", json!({"kind": "editTag", "item": {"id": id, "name": name}})),
                create.clone(),
                view.action("Delete Tag", "deleteTag", id),
                refresh.clone(),
            ];
            rows.push(ui::list_item(id, &format!("{name} ({})", tag["count"].as_u64().unwrap_or(0)), "", None, ids));
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No tags yet", "Tags you give to bookmarks appear here.", &[create, refresh]));
        }
        let root = s::list(json!({"searchBarPlaceholder": "Filter tags"}), rows);
        self.finish(view, state, "Tags", root)
    }

    fn highlight_actions(&self, view: &mut View, item: &Value, listed: bool) -> Vec<String> {
        let id = ui::text(item, "id");
        let mut ids = vec![];
        if listed {
            ids.push(view.action("View Highlight", "push", json!({"kind": "highlight", "item": item})));
        }
        ids.push(view.action("Edit Highlight", "push", json!({"kind": "editHighlight", "item": item})));
        if s::plain_id(ui::text(item, "mark")) {
            ids.push(view.action("View Bookmark", "markOf", ui::text(item, "mark")));
        }
        ids.push(view.action("Copy Text", "copyHighlight", id));
        ids.push(view.action("Delete Highlight", "deleteHighlight", id));
        ids
    }

    pub fn highlights_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let screen = top(state);
        let mut rows = vec![];
        for item in s::rows(screen, "items") {
            let mut ids = self.highlight_actions(&mut view, item, true);
            ids.push(refresh.clone());
            let text = Some(s::first_line(ui::text(item, "text"), 150)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Highlight without text".into());
            let day = s::local_day(ui::text(item, "created"));
            let note = s::clip(&ui::clean_line(ui::text(item, "note"), 1000), 100);
            let mut row = ui::list_item(ui::text(item, "id"), &text, &note, Some(&day), ids);
            row["props"]["icon"] = json!(match ui::text(item, "color") {
                "red" => "🟥",
                "green" => "🟩",
                "blue" => "🟦",
                _ => "🟨",
            });
            rows.push(row);
        }
        if let Some(text) = screen["moreError"].as_str() {
            let more = view.action("Load More", "more", Value::Null);
            rows.push(ui::list_item("fixed-more", "Older highlights did not load", text, None, vec![more]));
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No highlights yet", "Text you mark in Karakeep's reader appears here.", &[refresh]));
        }
        let props = json!({
            "searchBarPlaceholder": "Filter highlights",
            "pagination": {"hasMore": screen["next"].is_string() && s::rows(screen, "items").len() < 500, "pageSize": 50},
        });
        self.finish(view, state, "Highlights", s::list(props, rows))
    }

    pub fn highlight_view(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let item = top(state)["item"].clone();
        self.highlight_actions(&mut view, &item, false);
        let mut markdown = format!("> {}\n\n", ui::escape_markdown(ui::text(&item, "text")).replace('\n', "\n> "));
        if !ui::text(&item, "note").is_empty() {
            markdown.push_str(&format!("### Note\n\n{}", s::preview(ui::text(&item, "note"))));
        }
        let facts = s::label("Detail", "Saved", &s::local_time(ui::text(&item, "created")));
        let root = s::detail(&mut view, markdown, facts.into_iter().collect(), false);
        self.finish(view, state, "Highlight", root)
    }

    pub fn backups_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        let create = view.action("Create Backup", "createBackup", Value::Null);
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let mut rows = vec![];
        for item in s::rows(top(state), "items") {
            let id = ui::text(item, "id");
            let (icon, status, ready) = match ui::text(item, "status") {
                "pending" => ("⏳", "In progress", false),
                "failure" => ("⚠️", "Failed", false),
                _ => ("✅", "Ready", true),
            };
            let mut ids = vec![];
            if ready {
                ids.push(view.action("Download", "open", self.api.page(&format!("api/v1/backups/{id}/download"))));
            }
            ids.extend([create.clone(), refresh.clone(), view.action("Delete Backup", "deleteBackup", id)]);
            let when = Some(s::local_time(ui::text(item, "createdAt"))).filter(|t| !t.is_empty()).unwrap_or_else(|| "Backup".into());
            let size = item["size"].as_f64().filter(|b| *b > 0.0).map(s::bytes_text);
            let mut row = ui::list_item(id, &when, status, size.as_deref(), ids);
            row["props"]["icon"] = json!(icon);
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No backups yet", "A backup holds your bookmarks, lists and tags.", &[create, refresh]));
        }
        let root = s::list(json!({"searchBarPlaceholder": "Filter backups"}), rows);
        self.finish(view, state, "Backups", root)
    }
}

/// Lists in tree order. A name that occurs twice gets the names above it as well.
pub fn labelled(lists: &[Value]) -> Vec<Value> {
    let name = |list: &Value| Some(ui::clean_line(ui::text(list, "name"), 200)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled list".into());
    let known: HashMap<&str, &Value> = lists.iter().map(|l| (ui::text(l, "id"), l)).collect();
    // The path of a list from the top. A loop of parents ends after 20 steps.
    let path = |list: &Value| {
        let mut names = vec![name(list)];
        let mut at = list;
        while let Some(parent) = known.get(ui::text(at, "parentId")).filter(|_| names.len() < 20) {
            names.push(name(parent));
            at = parent;
        }
        names.reverse();
        names
    };
    let mut counts: HashMap<String, usize> = HashMap::new();
    for list in lists {
        *counts.entry(name(list).to_lowercase()).or_default() += 1;
    }
    let mut rows: Vec<(Vec<String>, &Value)> = lists.iter().map(|list| (path(list), list)).collect();
    rows.sort_by_cached_key(|(path, list)| (path.iter().map(|n| n.to_lowercase()).collect::<Vec<_>>(), ui::text(list, "id").to_owned()));
    rows.into_iter()
        .map(|(path, list)| {
            let own = name(list);
            let double = counts.get(&own.to_lowercase()).is_some_and(|n| *n > 1);
            let label = match (double, path.len()) {
                (false, _) => own.clone(),
                (true, 1) => format!("{own} ({})", s::clip(ui::text(list, "id"), 6)),
                _ => path.join(" / "),
            };
            json!({
                "id": list["id"], "name": own, "label": label, "depth": path.len() - 1,
                "icon": Some(ui::text(list, "icon")).filter(|i| single_symbol(i)).unwrap_or("🔖"),
                "parentId": list["parentId"], "type": list["type"].as_str().unwrap_or("manual"),
                "query": list["query"], "description": ui::clean_line(ui::text(list, "description"), 1000),
            })
        })
        .collect()
}

/// One emoji, which may consist of several joined characters.
pub fn single_symbol(text: &str) -> bool {
    let symbols = text.chars().filter(|c| !matches!(*c as u32, 0x200d | 0xfe0e | 0xfe0f | 0x1f3fb..=0x1f3ff)).count();
    let joined = text.chars().filter(|c| *c == '\u{200d}').count();
    let flag = text.chars().count() == 2 && text.chars().all(|c| matches!(c as u32, 0x1f1e6..=0x1f1ff));
    let drawn = text.chars().all(|c| !c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace());
    drawn && (flag || symbols == joined + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_form_a_tree_with_clear_names() {
        let lists = labelled(&[
            json!({"id": "c", "name": "Books", "parentId": "a", "icon": "📚"}),
            json!({"id": "a", "name": "Work"}),
            json!({"id": "b", "name": "books", "type": "smart"}),
        ]);
        let labels: Vec<_> = lists.iter().map(|l| l["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["books (b)", "Work", "Work / Books"]);
        assert_eq!((&lists[2]["depth"], &lists[2]["icon"], &lists[1]["icon"]), (&json!(1), &json!("📚"), &json!("🔖")));
    }

    #[test]
    fn a_loop_of_parents_ends() {
        let lists = labelled(&[json!({"id": "a", "name": "A", "parentId": "b"}), json!({"id": "b", "name": "B", "parentId": "a"})]);
        assert_eq!(lists.len(), 2);
    }

    #[test]
    fn icons_are_one_emoji() {
        for good in ["🔖", "❤️", "👩‍💻", "👍🏽", "🇰🇿"] {
            assert!(single_symbol(good), "{good}");
        }
        for bad in ["", "a", "🔖🔖", "ж", " ", "1️"] {
            assert!(!single_symbol(bad), "{bad}");
        }
    }
}
