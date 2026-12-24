#[cfg(target_os = "macos")]
#[path = "../vault.rs"]
mod vault;

#[cfg(target_os = "macos")]
mod macos {
    use super::vault::{Bookmark, Vault};
    use serde_json::{json, Value};
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicU64, Ordering},
            Mutex,
        },
    };
    use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
    use tezbar_reading_ports::{
        action, browser, copy, dropdown, field, list, node, open, plain_markdown, row, text, toast,
        web_url,
    };

    const COMMANDS: &[&str] = &["save-bookmark", "search-bookmarks", "clear-cache"];
    const ACTIONS: &[(&str, &str, &str)] = &[
        ("openObsidian", "Open Obsidian", "Save and Open Obsidian"),
        (
            "copyObsidianUrl",
            "Copy Obsidian Link",
            "Save and Copy Obsidian Link",
        ),
        (
            "copyObsidianUrlAsMarkdown",
            "Copy Obsidian Link as Markdown",
            "Save and Copy Obsidian Link as Markdown",
        ),
        ("openUrl", "Open Link", "Save and Open Link"),
        ("copyUrl", "Copy Link", "Save and Copy Link"),
        (
            "copyUrlAsMarkdown",
            "Copy Link as Markdown",
            "Save and Copy Link as Markdown",
        ),
    ];
    const FILTERS: &[(&str, &str)] = &[("all", "All"), ("unread", "Unread"), ("read", "Read")];
    const PAGE_SIZE: usize = 50;

    #[derive(Default)]
    struct Obsidian {
        next: AtomicU64,
        forms: Mutex<HashMap<u64, String>>,
        cache_epoch: AtomicU64,
    }

    impl Obsidian {
        fn next(&self) -> u64 {
            self.next.fetch_add(1, Ordering::Relaxed)
        }

        fn form(
            &self,
            state: &mut Value,
            prefs: &Value,
            values: &Value,
            error: Option<&str>,
        ) -> Value {
            let generation = format!("form:{}", self.next());
            let session = state["session"].as_u64().expect("initialized session");
            self.forms
                .lock()
                .unwrap()
                .insert(session, generation.clone());
            state["form"] = json!(generation);
            let editing = !state["editing"].is_null();
            let title = if editing {
                "Edit Bookmark"
            } else {
                "Save Bookmark"
            };
            let mut actions = Vec::new();
            if editing {
                actions.push(action(
                    &format!("{generation}:update"),
                    "Update Bookmark",
                    "submit-form",
                ));
                actions.push(action("back", "Back to Search", "Action"));
            } else {
                let default = text(prefs, "defaultFormAction");
                let mut choices = ACTIONS.to_vec();
                if let Some(index) = choices.iter().position(|(key, _, _)| *key == default) {
                    choices.rotate_left(index);
                }
                for (key, _, label) in choices {
                    actions.push(action(&format!("{generation}:{key}"), label, "submit-form"));
                }
                actions.push(action(
                    &format!("{generation}:save"),
                    "Save Bookmark",
                    "submit-form",
                ));
                actions.push(action(
                    &format!("{generation}:tab"),
                    "Use Current Tab URL",
                    "submit-form",
                ));
            }
            let root = node(
                "Form",
                json!({"actionIds": action_ids(&actions)}),
                vec![
                    node(
                        "Form.TextField",
                        json!({"id":"url","title":"URL","value":text(values,"url"),"error":error}),
                        vec![],
                    ),
                    field("Form.TextField", "title", "Title", text(values, "title")),
                    field(
                        "Form.TextField",
                        "favicon",
                        "Favicon URL",
                        text(values, "favicon"),
                    ),
                    field(
                        "Form.TextField",
                        "tags",
                        "Tags (comma-separated)",
                        text(values, "tags"),
                    ),
                    field("Form.TextArea", "notes", "Notes", text(values, "notes")),
                ],
            );
            let view = sdk::view(title, root, actions);
            match error {
                Some(error) => toast(view, false, error),
                None => view,
            }
        }

        async fn submit(
            &self,
            ctx: &ExtensionContext,
            state: &mut Value,
            payload: &Value,
            id: &str,
        ) -> CoreResult {
            let prefs = &payload["preferences"];
            let session = state["session"]
                .as_u64()
                .ok_or("The bookmark form has expired")?;
            let (generation, choice) = id.rsplit_once(':').ok_or("Invalid bookmark action")?;
            let editing = !state["editing"].is_null();
            if (editing && choice != "update")
                || (!editing
                    && !matches!(choice, "save" | "tab")
                    && !ACTIONS.iter().any(|(key, _, _)| *key == choice))
            {
                return Err("Invalid bookmark action".into());
            }
            {
                let mut forms = self.forms.lock().unwrap();
                if forms
                    .get(&session)
                    .is_none_or(|current| current != generation)
                {
                    return Err("The bookmark form has expired".into());
                }
                forms.remove(&session);
            }
            let values = &payload["formValues"];
            if choice == "tab" {
                let Some(url) = browser::active_tab().await.as_deref().and_then(web_url) else {
                    return Ok(self.form(
                        state,
                        prefs,
                        values,
                        Some("No browser URL found. Enter the URL manually."),
                    ));
                };
                let mut values = values.clone();
                prefill(&mut values, &url);
                return Ok(self.form(state, prefs, &values, None));
            }
            let previous = editing
                .then(|| serde_json::from_value::<Bookmark>(state["editing"].clone()))
                .transpose()
                .map_err(|_| "The bookmark form has expired")?;
            let saved = Vault::open(prefs).and_then(|vault| {
                let bookmark = vault.save(values, previous.as_ref())?;
                Ok((vault, bookmark))
            });
            let (vault, bookmark) = match saved {
                Ok(saved) => saved,
                Err(error) => return Ok(self.form(state, prefs, values, Some(&error))),
            };
            state["form"] = Value::Null;
            self.cache_epoch.fetch_add(1, Ordering::Relaxed);
            if editing {
                state["editing"] = Value::Null;
                return Ok(toast(self.refresh(state, prefs), true, "Bookmark updated"));
            }
            let result = if choice == "save" {
                Ok(())
            } else {
                item_effect(ctx, &vault, &bookmark, choice).await
            };
            let view = self.form(state, prefs, &json!({}), None);
            Ok(match result {
                Ok(()) => toast(view, true, "Bookmark saved"),
                Err(error) => toast(view, false, &format!("Bookmark saved. {error}")),
            })
        }

        fn refresh(&self, state: &mut Value, prefs: &Value) -> Value {
            let result = Vault::open(prefs).and_then(|vault| vault.scan());
            state["revision"] = json!(self.next());
            state["epoch"] = json!(self.cache_epoch.load(Ordering::Relaxed));
            state["offset"] = json!(0);
            match result {
                Ok(bookmarks) => {
                    state["bookmarks"] = json!(bookmarks);
                    results(state, prefs)
                }
                Err(error) => {
                    state["bookmarks"] = json!([]);
                    toast(results(state, prefs), false, &error)
                }
            }
        }
    }

    fn prefill(values: &mut Value, url: &url::Url) {
        values["url"] = json!(url.as_str());
        if text(values, "title").is_empty() {
            values["title"] = json!(url.host_str().unwrap_or_default());
        }
    }

    fn action_ids(actions: &[Value]) -> Vec<String> {
        actions
            .iter()
            .map(|value| text(value, "id").to_owned())
            .collect()
    }

    fn results(state: &Value, prefs: &Value) -> Value {
        let query = text(state, "query");
        let mut words = Vec::new();
        let mut tags = Vec::new();
        for word in query.split_whitespace() {
            match word.strip_prefix('#') {
                Some(tag) => tags.push(tag.to_lowercase()),
                None => words.push(word.to_lowercase()),
            }
        }
        let filter = text(state, "filter");
        let offset = state["offset"].as_u64().unwrap_or_default() as usize;
        let revision = state["revision"].as_u64().unwrap_or_default();
        let mut matching = state["bookmarks"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, value)| {
                let bookmark: Bookmark = serde_json::from_value(value.clone()).ok()?;
                if (filter == "read" && !bookmark.read) || (filter == "unread" && bookmark.read) {
                    return None;
                }
                if !tags.iter().all(|tag| {
                    bookmark
                        .tags
                        .iter()
                        .any(|value| value.to_lowercase().contains(tag))
                }) {
                    return None;
                }
                let searchable = format!(
                    "{}\n{}\n{}\n{}",
                    bookmark.title,
                    bookmark.source,
                    bookmark.tags.join(" "),
                    bookmark.notes
                )
                .to_lowercase();
                words
                    .iter()
                    .all(|word| searchable.contains(word))
                    .then_some((index, bookmark))
            })
            .skip(offset);
        let visible: Vec<_> = matching.by_ref().take(PAGE_SIZE).collect();
        let mut actions = vec![action("refresh", "Refresh", "Action")];
        if offset > 0 {
            actions.push(action("earlier", "Previous Results", "Action"));
        }
        if matching.next().is_some() {
            actions.push(action("later", "More Results", "Action"));
        }
        let global = action_ids(&actions);
        let mut choices = vec![("showDetails", "Show Details"), ("edit", "Edit Bookmark")];
        choices.extend(ACTIONS.iter().map(|(key, label, _)| (*key, *label)));
        if let Some(index) = choices
            .iter()
            .position(|(key, _)| *key == text(prefs, "defaultItemAction"))
        {
            choices.rotate_left(index);
        }
        let mut rows = Vec::new();
        for (index, bookmark) in visible {
            let row_actions: Vec<_> = choices
                .iter()
                .map(|(key, title)| {
                    action(&format!("item:{revision}:{index}:{key}"), title, "Action")
                })
                .collect();
            let mut ids = action_ids(&row_actions);
            ids.extend(global.iter().cloned());
            actions.extend(row_actions);
            rows.push(row(
                &format!("bookmark-{revision}-{index}"),
                &bookmark.title,
                &bookmark.source,
                &ids,
                vec![],
            ));
        }
        list(
            "Search Bookmarks",
            query,
            actions,
            rows,
            Some(dropdown("filter", filter, FILTERS)),
        )
    }

    async fn item_effect(
        ctx: &ExtensionContext,
        vault: &Vault,
        bookmark: &Bookmark,
        choice: &str,
    ) -> Result<(), String> {
        match choice {
            "openObsidian" => open(ctx, &vault.uri(bookmark)).await,
            "openUrl" => open(ctx, &bookmark.source).await,
            "copyObsidianUrl" => copy(ctx, &vault.uri(bookmark)).await,
            "copyUrl" => copy(ctx, &bookmark.source).await,
            "copyObsidianUrlAsMarkdown" | "copyUrlAsMarkdown" => {
                let url = if choice == "copyUrlAsMarkdown" {
                    bookmark.source.clone()
                } else {
                    vault.uri(bookmark)
                };
                copy(
                    ctx,
                    &format!("[{}](<{url}>)", plain_markdown(&bookmark.title)),
                )
                .await
            }
            _ => Err("Unknown bookmark action".into()),
        }
    }

    impl Extension for Obsidian {
        fn id(&self) -> &'static str {
            "com.tezbar.native.obsidian-bookmarks"
        }
        fn version(&self) -> &'static str {
            env!("CARGO_PKG_VERSION")
        }
        fn commands(&self) -> &'static [&'static str] {
            COMMANDS
        }

        fn handle<'a>(
            &'a self,
            ctx: &'a ExtensionContext,
            command: &'a str,
            operation: &'a str,
            payload: &'a Value,
            state: &'a mut Value,
        ) -> BoxFuture<'a, CoreResult> {
            Box::pin(async move {
                let prefs = &payload["preferences"];
                match (command, operation) {
                    ("clear-cache", "extension:run-command") => {
                        self.cache_epoch.fetch_add(1, Ordering::Relaxed);
                        return Ok(toast(
                            sdk::no_view("Bookmark cache cleared"),
                            true,
                            "Bookmark cache cleared",
                        ));
                    }
                    ("save-bookmark", "extension:run-command") => {
                        let mut values = json!({});
                        if let Some(url) = browser::active_tab().await.as_deref().and_then(web_url)
                        {
                            prefill(&mut values, &url);
                        }
                        *state = json!({"session":self.next()});
                        return Ok(self.form(state, prefs, &values, None));
                    }
                    ("search-bookmarks", "extension:run-command") => {
                        *state = json!({"session":self.next(), "filter":"all"});
                        return Ok(self.refresh(state, prefs));
                    }
                    (_, "extension:dispose-session") => {
                        if let Some(session) = state["session"].as_u64() {
                            self.forms.lock().unwrap().remove(&session);
                        }
                        return Ok(sdk::unchanged());
                    }
                    ("search-bookmarks", "extension:search-text-changed")
                        if state["form"].is_null() =>
                    {
                        state["query"] = json!(text(payload, "searchText")
                            .chars()
                            .take(512)
                            .collect::<String>());
                        state["offset"] = json!(0);
                        if state["epoch"].as_u64() != Some(self.cache_epoch.load(Ordering::Relaxed))
                        {
                            return Ok(self.refresh(state, prefs));
                        }
                        return Ok(results(state, prefs));
                    }
                    (_, "extension:invoke-action") => {}
                    _ => return Ok(sdk::unchanged()),
                }
                let id = text(payload, "actionId");
                if id.starts_with("form:") {
                    return self.submit(ctx, state, payload, id).await;
                }
                if command != "search-bookmarks" {
                    return Err("Unknown bookmark action".into());
                }
                if id == "back" {
                    self.forms
                        .lock()
                        .unwrap()
                        .remove(&state["session"].as_u64().ok_or("Unknown session")?);
                    state["form"] = Value::Null;
                    state["editing"] = Value::Null;
                    return Ok(self.refresh(state, prefs));
                }
                if !state["form"].is_null() {
                    return Err("The search action has expired".into());
                }
                if id == "refresh" {
                    return Ok(self.refresh(state, prefs));
                }
                if id == "filter" {
                    let filter = text(&payload["formValues"], "value");
                    if !FILTERS.iter().any(|(key, _)| *key == filter) {
                        return Err("Unknown filter".into());
                    }
                    state["filter"] = json!(filter);
                    state["offset"] = json!(0);
                    return Ok(results(state, prefs));
                }
                if matches!(id, "earlier" | "later") {
                    let offset = state["offset"].as_u64().unwrap_or_default() as usize;
                    state["offset"] = json!(if id == "later" {
                        offset.saturating_add(PAGE_SIZE)
                    } else {
                        offset.saturating_sub(PAGE_SIZE)
                    });
                    return Ok(results(state, prefs));
                }
                let mut parts = id
                    .strip_prefix("item:")
                    .ok_or("Unknown bookmark action")?
                    .splitn(3, ':');
                let revision = parts.next().and_then(|value| value.parse::<u64>().ok());
                if revision.is_none() || revision != state["revision"].as_u64() {
                    return Err("The bookmark action has expired".into());
                }
                let index: usize = parts
                    .next()
                    .and_then(|value| value.parse().ok())
                    .ok_or("Invalid bookmark action")?;
                let selected = state["bookmarks"]
                    .get(index)
                    .ok_or("Bookmark unavailable")?
                    .clone();
                let bookmark: Bookmark =
                    serde_json::from_value(selected.clone()).map_err(|_| "Bookmark unavailable")?;
                match parts.next().ok_or("Invalid bookmark action")? {
                    "edit" => {
                        let values = json!({"url":bookmark.source,"title":bookmark.title,"favicon":bookmark.favicon,
                        "tags":bookmark.tags.join(", "),"notes":bookmark.notes});
                        state["editing"] = selected;
                        Ok(self.form(state, prefs, &values, None))
                    }
                    "showDetails" => {
                        let summary = format!(
                            "{}\n\n{}\n\n{}",
                            plain_markdown(&bookmark.source),
                            plain_markdown(&bookmark.saved),
                            plain_markdown(&bookmark.notes)
                        );
                        Ok(sdk::view(
                            &bookmark.title,
                            node(
                                "Detail",
                                json!({
                                    "markdown":summary, "actionIds":["back"]
                                }),
                                vec![],
                            ),
                            vec![action("back", "Back to Search", "Action")],
                        ))
                    }
                    choice => {
                        item_effect(ctx, &Vault::open(prefs)?, &bookmark, choice).await?;
                        Ok(sdk::unchanged())
                    }
                }
            })
        }
    }

    #[tokio::main(flavor = "current_thread")]
    pub async fn main() {
        if let Err(error) = tezbar_visible_replies::serve(Obsidian::default()).await {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Obsidian Bookmarks supports macOS.");
}
