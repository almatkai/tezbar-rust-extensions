use reqwest::Client;
use serde_json::{json, Map, Value};
use std::{collections::HashSet, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_knowledge_and_study_ports::{
    field, node, plain_markdown, row, text, toast,
    ui::{body, failure, local_client, markup_text, selected, Screen},
};

const PAGE: usize = 30;
const COMMANDS: &[&str] = &["decks", "browseCards", "addCard", "viewStats"];

struct AnkiApi<'a> {
    client: Client,
    endpoint: String,
    prefs: &'a Value,
}

impl<'a> AnkiApi<'a> {
    fn new(prefs: &'a Value) -> Result<Self, String> {
        let port = text(prefs, "port").trim();
        let port = if port.is_empty() {
            8765
        } else {
            port.parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("Enter a valid AnkiConnect port")?
        };
        Ok(Self {
            client: local_client()?,
            endpoint: format!("http://127.0.0.1:{port}/"),
            prefs,
        })
    }

    async fn call(&self, action: &str, params: Value) -> Result<Value, String> {
        let mut request = json!({"action":action,"version":6,"params":params});
        let key = text(self.prefs, "apiKey");
        if !key.is_empty() {
            request["key"] = json!(key);
        }
        let response = self
            .client
            .post(&self.endpoint)
            .json(&request)
            .send()
            .await
            .map_err(|_| {
                "Could not reach AnkiConnect. Start Anki and check the add-on and port."
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "AnkiConnect returned HTTP {}",
                response.status().as_u16()
            ));
        }
        let response: Value = serde_json::from_str(&body(response, 8 * 1024 * 1024).await?)
            .map_err(|_| "AnkiConnect returned invalid JSON")?;
        if let Some(error) = response["error"].as_str() {
            let safe = if key.is_empty() {
                error.to_owned()
            } else {
                error.replace(key, "[redacted]")
            };
            return Err(safe.chars().take(400).collect());
        }
        if response.get("error") != Some(&Value::Null) || response.get("result").is_none() {
            return Err("AnkiConnect returned an invalid response".into());
        }
        Ok(response["result"].clone())
    }

    async fn profile(&self) -> Result<String, String> {
        self.call("getActiveProfile", json!({}))
            .await?
            .as_str()
            .filter(|profile| !profile.is_empty())
            .map(str::to_owned)
            .ok_or("AnkiConnect did not identify an active profile".into())
    }

    async fn check_profile(&self, state: &Value) -> Result<(), String> {
        if self.profile().await? != text(state, "profile") {
            return Err(
                "Anki switched profiles. Reopen the command for the active profile.".into(),
            );
        }
        Ok(())
    }

    async fn note(&self, id: &Value) -> Result<Value, String> {
        let notes = self.call("notesInfo", json!({"notes":[id]})).await?;
        notes
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| &entry["noteId"] == id)
            .cloned()
            .ok_or("The note is no longer available".into())
    }
}

fn list(
    state: &mut Value,
    screen: Screen,
    title: &str,
    global: Vec<String>,
    mut rows: Vec<Value>,
) -> Value {
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No results"}),
            vec![],
        ));
    }
    let props = json!({"searchText":state["query"],"filtering":false,"__hasServerSearch":true,
        "searchBarPlaceholder":if title == "Anki Decks" { "Search decks" } else { "Search cards with Anki search syntax" },
        "actionIds":global});
    screen.show(state, title, node("List", props, rows))
}

fn show_detail(
    state: &mut Value,
    screen: Screen,
    title: &str,
    markdown: &str,
    actions: Vec<String>,
) -> Value {
    screen.show(
        state,
        title,
        node(
            "Detail",
            json!({"markdown":markdown,"actionIds":actions}),
            vec![],
        ),
    )
}

fn page_buttons(screen: &mut Screen, offset: usize, has_more: bool) -> Vec<String> {
    let mut actions = vec![screen.button("Refresh", "refresh", Value::Null)];
    if offset > 0 {
        actions.push(screen.button("Previous Page", "page", json!(offset.saturating_sub(PAGE))));
    }
    if has_more {
        actions.push(screen.button("Next Page", "page", json!(offset + PAGE)));
    }
    actions
}

async fn decks(api: &AnkiApi<'_>, state: &mut Value) -> CoreResult {
    state["screen"] = json!("decks");
    let names = api.call("deckNamesAndIds", json!({})).await?;
    let filter = text(state, "query").to_lowercase();
    let offset = state["offset"].as_u64().unwrap_or(0) as usize;
    let mut names: Vec<_> = names
        .as_object()
        .ok_or("Anki returned an invalid deck list")?
        .iter()
        .filter(|(name, _)| name.to_lowercase().contains(&filter))
        .collect();
    names.sort_by_key(|(name, _)| name.to_lowercase());
    let end = names.len();
    let names: Vec<_> = names.into_iter().skip(offset).take(PAGE).collect();
    let visible_names: Vec<_> = names.iter().map(|(name, _)| *name).collect();
    let stats = if names.is_empty() {
        Value::Null
    } else {
        api.call("getDeckStats", json!({"decks":visible_names}))
            .await?
    };
    let mut screen = Screen::default();
    let mut global = page_buttons(&mut screen, offset, end > offset + PAGE);
    let create = screen.button("Create Deck", "create-form", Value::Null);
    global.push(create.clone());
    let rows = names
        .into_iter()
        .map(|(name, id)| {
            let id = id.to_string();
            let counts = &stats[&id];
            let subtitle = format!(
                "{} cards В· {} due В· {} new",
                counts["total_in_deck"].as_u64().unwrap_or(0),
                counts["review_count"].as_u64().unwrap_or(0)
                    + counts["learn_count"].as_u64().unwrap_or(0),
                counts["new_count"].as_u64().unwrap_or(0)
            );
            let actions = [
                screen.button("Study in Anki", "study", json!(name)),
                screen.button("Browse Deck", "browse", json!(name)),
                screen.button("Add Card to Deck", "choose", json!(name)),
                screen.button("Delete Deck", "delete-deck", json!({"name":name,"id":id})),
                create.clone(),
            ];
            row(&id, name, &subtitle, &actions, vec![])
        })
        .collect();
    Ok(list(state, screen, "Anki Decks", global, rows))
}

fn card_query(state: &Value) -> String {
    let query = text(state, "query").trim();
    let deck = text(state, "deck");
    if deck.is_empty() {
        return query.to_owned();
    }
    let deck = deck.replace('\\', "\\\\").replace('"', "\\\"");
    if query.is_empty() {
        format!("deck:\"{deck}\"")
    } else {
        format!("deck:\"{deck}\" ({query})")
    }
}

async fn cards(api: &AnkiApi<'_>, state: &mut Value) -> CoreResult {
    state["screen"] = json!("cards");
    let query = card_query(state);
    let mut ids: Vec<u64> =
        serde_json::from_value(api.call("findCards", json!({"query":query})).await?)
            .map_err(|_| "Anki returned invalid card IDs")?;
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let end = ids.len();
    let offset = state["offset"].as_u64().unwrap_or(0) as usize;
    let page: Vec<_> = ids.into_iter().skip(offset).take(PAGE).collect();
    let info = if page.is_empty() {
        json!([])
    } else {
        api.call("cardsInfo", json!({"cards":page})).await?
    };
    let mut screen = Screen::default();
    let mut global = page_buttons(&mut screen, offset, end > offset + PAGE);
    if state["command"] == "decks" {
        global.push(screen.button("Back to Decks", "home", Value::Null));
    }
    let mut rows = Vec::new();
    for card in info
        .as_array()
        .ok_or("Anki returned an invalid card list")?
    {
        let (Some(id), Some(note)) = (card["cardId"].as_u64(), card["note"].as_u64()) else {
            continue;
        };
        if !page.contains(&id) {
            continue;
        }
        let front = markup_text(text(card, "question"));
        let title = front
            .lines()
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("Card");
        let target = json!({"card":id,"note":note,"deck":card["deckName"],"title":title});
        let actions = [
            screen.button("Show Card", "show", json!({"card":card,"target":target})),
            screen.button("Edit Note", "edit", target.clone()),
            screen.button("Open in Anki Browser", "native-card", json!(id)),
            screen.button("Delete Note", "delete-note", target),
        ];
        rows.push(row(
            &id.to_string(),
            &title.chars().take(180).collect::<String>(),
            text(card, "deckName"),
            &actions,
            vec![],
        ));
    }
    Ok(list(state, screen, "Anki Cards", global, rows))
}

fn dropdown(id: &str, title: &str, choices: &Value, preferred: &str) -> Value {
    let choices: Vec<_> = choices
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let value = choices
        .iter()
        .copied()
        .find(|c| *c == preferred)
        .or_else(|| choices.first().copied())
        .unwrap_or("");
    let items = choices
        .into_iter()
        .map(|item| {
            node(
                "Form.Dropdown.Item",
                json!({"value":item,"title":item}),
                vec![],
            )
        })
        .collect();
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"value":value}),
        items,
    )
}

fn show_form(
    state: &mut Value,
    screen: Screen,
    title: &str,
    children: Vec<Value>,
    actions: Vec<String>,
) -> Value {
    state["screen"] = json!("form");
    screen.show(
        state,
        title,
        node("Form", json!({"actionIds":actions}), children),
    )
}

async fn choose(api: &AnkiApi<'_>, state: &mut Value, preselected: &str) -> CoreResult {
    let decks = api.call("deckNames", json!({})).await?;
    let models = api.call("modelNames", json!({})).await?;
    let fields = vec![
        dropdown("deck", "Deck", &decks, preselected),
        dropdown("model", "Note Type", &models, "Basic"),
    ];
    let mut screen = Screen::default();
    let actions = vec![
        screen.add(
            "Continue",
            "submit-form",
            "build-form",
            json!({"decks":decks,"models":models}),
        ),
        screen.button("Back", "home", Value::Null),
    ];
    Ok(show_form(state, screen, "Add Anki Card", fields, actions))
}

fn note_fields(note: &Value) -> Result<Vec<String>, String> {
    let data = note["fields"]
        .as_object()
        .ok_or("Anki returned an invalid note")?;
    let mut fields: Vec<_> = data.iter().collect();
    fields.sort_by_key(|(_, field)| field["order"].as_u64());
    Ok(fields.into_iter().map(|(name, _)| name.clone()).collect())
}

fn note_form(state: &mut Value, target: Value, names: &[String], baseline: &Value) -> Value {
    let mut screen = Screen::default();
    let mut children: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            field(
                "Form.TextArea",
                &format!("field-{i}"),
                name,
                text(&baseline["fields"][name], "value"),
            )
        })
        .collect();
    let tags = baseline["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    children.push(field(
        "Form.TextField",
        "tags",
        "Tags (space-separated)",
        &tags,
    ));
    let edit = target["note"].is_u64();
    let actions = vec![
        screen.add(
            "Review Changes",
            "submit-form",
            "review-note",
            json!({"target":target,"names":names,"baseline":baseline}),
        ),
        screen.button("Cancel", "refresh", Value::Null),
    ];
    show_form(
        state,
        screen,
        if edit {
            "Edit Anki Note"
        } else {
            "Add Anki Card"
        },
        children,
        actions,
    )
}

fn review_note(api: &AnkiApi<'_>, state: &mut Value, form: &Value, values: &Value) -> CoreResult {
    let target = &form["target"];
    let names = form["names"]
        .as_array()
        .ok_or("The note form has expired")?;
    let baseline = &form["baseline"];
    let mut fields = Map::new();
    for (i, name) in names.iter().filter_map(Value::as_str).enumerate() {
        let value = values[format!("field-{i}")]
            .as_str()
            .ok_or("Incomplete note form")?;
        if value.len() > 120_000 {
            return Err("Anki note field is too long".into());
        }
        if i == 0
            && !target["note"].is_u64()
            && value.trim().is_empty()
            && api.prefs["allow_empty_card_fields"] != true
        {
            return Err("Enter a value for the first field".into());
        }
        fields.insert(name.to_owned(), json!(value));
    }
    let tags: Vec<_> = text(values, "tags").split_whitespace().collect();
    let (label, rpc, params, description) = if let Some(id) = target["note"].as_u64() {
        fields.retain(|name, value| value.as_str() != baseline["fields"][name]["value"].as_str());
        (
            "Update Note",
            "updateNote",
            json!({"note":{"id":id,"fields":fields,"tags":tags}}),
            format!("Note {id} in {}", text(target, "deck")),
        )
    } else {
        let deck = text(target, "deck");
        let model = text(target, "model");
        let duplicate_scope = if api.prefs["dup_scope"] == "collection" {
            "collection"
        } else {
            "deck"
        };
        (
            "Add Card",
            "addNote",
            json!({"note":{"deckName":deck,"modelName":model,"fields":fields,"tags":tags,
            "options":{"allowDuplicate":api.prefs["allow_dup_cards"] == true,"duplicateScope":duplicate_scope}}}),
            format!("{model} in {deck}"),
        )
    };
    Ok(confirm(
        state,
        label,
        &description,
        json!({"rpc":rpc,"params":params,"target":target,"baseline":baseline}),
    ))
}

fn confirm(state: &mut Value, label: &str, description: &str, target: Value) -> Value {
    state["screen"] = json!("confirm");
    let mut screen = Screen::default();
    let confirm = screen.button(&format!("Confirm {label}"), "write", target);
    state["confirmation"] = json!(confirm);
    let cancel = screen.button("Cancel", "refresh", Value::Null);
    let message = format!(
        "## {}\n\n{}\n\nAnki profile: {}",
        label,
        plain_markdown(description),
        plain_markdown(text(state, "profile"))
    );
    show_detail(state, screen, label, &message, vec![confirm, cancel])
}

async fn write(api: &AnkiApi<'_>, state: &Value, operation: &Value) -> Result<(), String> {
    let target = &operation["target"];
    let rpc = text(operation, "rpc");
    match rpc {
        "updateNote" | "deleteNotes" => {
            let actual = api.note(&target["note"]).await?;
            let expected = &operation["baseline"];
            if ["fields", "tags", "modelName"]
                .iter()
                .any(|key| actual[*key] != expected[*key])
            {
                return Err("This note changed in Anki. Reopen it before writing.".into());
            }
        }
        "deleteDecks" => {
            let decks = api.call("deckNamesAndIds", json!({})).await?;
            if decks[text(target, "name")].to_string() != text(target, "id") {
                return Err("This deck changed in Anki. Refresh the deck list.".into());
            }
        }
        "addNote" => {
            let note = &operation["params"]["note"];
            let decks = api.call("deckNames", json!({})).await?;
            let fields = api
                .call("modelFieldNames", json!({"modelName":note["modelName"]}))
                .await?;
            if !decks
                .as_array()
                .into_iter()
                .flatten()
                .any(|name| name == &note["deckName"])
                || !fields.as_array().is_some_and(|names| {
                    names.len() == note["fields"].as_object().map_or(0, Map::len)
                        && names
                            .iter()
                            .filter_map(Value::as_str)
                            .all(|name| note["fields"].get(name).is_some())
                })
            {
                return Err(
                    "The deck or note type changed in Anki. Reopen the add-card form.".into(),
                );
            }
        }
        "createDeck" => {}
        _ => return Err("Unknown Anki write".into()),
    }
    api.check_profile(state).await?;
    let result = api
        .call(rpc, operation["params"].clone())
        .await
        .map_err(|error| format!("{error} Check the result in Anki before retrying."))?;
    if matches!(rpc, "addNote" | "createDeck") && result.as_u64().is_none() {
        return Err("Anki did not confirm the change. Check Anki before retrying.".into());
    }
    Ok(())
}

async fn refresh(api: &AnkiApi<'_>, state: &mut Value) -> CoreResult {
    match text(state, "origin") {
        "cards" => cards(api, state).await,
        "add" => {
            let deck = text(state, "deck").to_owned();
            choose(api, state, &deck).await
        }
        "stats" => {
            let result = api
                .call("getCollectionStatsHTML", json!({"wholeCollection":true}))
                .await?;
            let stats = result.as_str().ok_or("Anki returned invalid statistics")?;
            let mut screen = Screen::default();
            let action = screen.button("Refresh", "refresh", Value::Null);
            state["screen"] = json!("stats");
            Ok(show_detail(
                state,
                screen,
                "Anki Collection Stats",
                &plain_markdown(&markup_text(stats)),
                vec![action],
            ))
        }
        _ => decks(api, state).await,
    }
}

async fn invoke(
    api: &AnkiApi<'_>,
    state: &mut Value,
    payload: &Value,
    operation: &str,
    target: Value,
) -> CoreResult {
    let values = &payload["formValues"];
    match operation {
        "home" | "browse" | "refresh" | "page" => {
            if operation == "home" {
                state["origin"] = json!(match text(state, "command") {
                    "decks" => "decks",
                    "addCard" => "add",
                    _ => "cards",
                });
                state["deck"] = Value::Null;
            }
            if operation == "browse" {
                state["deck"] = target.clone();
                state["origin"] = json!("cards");
            }
            if operation == "page" {
                state["offset"] = target;
            }
            if matches!(operation, "home" | "browse") {
                state["offset"] = json!(0);
                state["query"] = json!("");
            }
            refresh(api, state).await
        }
        "study" => {
            if api.call("guiDeckReview", json!({"name":target})).await? != true {
                return Err("Anki did not open the reviewer".into());
            }
            Ok(sdk::unchanged())
        }
        "native-card" => {
            api.call("guiBrowse", json!({"query":format!("cid:{}",target)}))
                .await?;
            Ok(sdk::unchanged())
        }
        "show" => {
            let card = &target["card"];
            let mut screen = Screen::default();
            let actions = vec![
                screen.button("Edit Note", "edit", target["target"].clone()),
                screen.button(
                    "Open in Anki Browser",
                    "native-card",
                    card["cardId"].clone(),
                ),
                screen.button("Back", "refresh", Value::Null),
            ];
            state["screen"] = json!("card");
            let markdown = format!(
                "## Question\n\n{}\n\n## Answer\n\n{}",
                plain_markdown(&markup_text(text(card, "question"))),
                plain_markdown(&markup_text(text(card, "answer")))
            );
            Ok(show_detail(state, screen, "Anki Card", &markdown, actions))
        }
        "choose" => choose(api, state, target.as_str().unwrap_or("")).await,
        "build-form" => {
            let (deck, model) = (text(values, "deck"), text(values, "model"));
            for (set, selection) in [("decks", deck), ("models", model)] {
                if !target[set]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|entry| entry.as_str() == Some(selection))
                {
                    return Err("Choose an existing deck and note type".into());
                }
            }
            let names: Vec<String> = serde_json::from_value(
                api.call("modelFieldNames", json!({"modelName":model}))
                    .await?,
            )
            .map_err(|_| "Anki returned an invalid field list")?;
            if names.is_empty() || names.len() > 100 {
                return Err("Unsupported note type field count".into());
            }
            Ok(note_form(
                state,
                json!({"deck":deck,"model":model}),
                &names,
                &Value::Null,
            ))
        }
        "edit" | "delete-note" => {
            let note = api.note(&target["note"]).await?;
            if operation == "edit" {
                let fields = note_fields(&note)?;
                return Ok(note_form(state, target, &fields, &note));
            }
            let description = format!(
                "Delete the note for {} and all of its cards?",
                text(&target, "title")
            );
            Ok(confirm(
                state,
                "Delete Note",
                &description,
                json!({"rpc":"deleteNotes","params":{"notes":[target["note"]]},"target":target,"baseline":note}),
            ))
        }
        "review-note" => review_note(api, state, &target, values),
        "create-form" => {
            let mut screen = Screen::default();
            let actions = vec![
                screen.add("Review New Deck", "submit-form", "review-deck", Value::Null),
                screen.button("Cancel", "refresh", Value::Null),
            ];
            Ok(show_form(
                state,
                screen,
                "Create Anki Deck",
                vec![field("Form.TextField", "name", "Deck Name", "")],
                actions,
            ))
        }
        "review-deck" => {
            let name = text(values, "name").trim();
            if name.is_empty() || name.len() > 300 || name.chars().any(char::is_control) {
                return Err("Enter a valid deck name".into());
            }
            Ok(confirm(
                state,
                "Create Deck",
                name,
                json!({"rpc":"createDeck","params":{"deck":name}}),
            ))
        }
        "delete-deck" => {
            let name = text(&target, "name");
            Ok(confirm(
                state,
                "Delete Deck",
                &format!("Delete {name}, its subdecks, and their cards?"),
                json!({"rpc":"deleteDecks","params":{"decks":[name],"cardsToo":true},"target":target}),
            ))
        }
        "write" => {
            let outcome = write(api, state, &target).await;
            let (ok, message) = match outcome {
                Ok(()) => (true, "Saved in Anki".to_owned()),
                Err(error) => (false, error),
            };
            let mut screen = Screen::default();
            let back = screen.button("Back", "refresh", Value::Null);
            state["screen"] = json!("result");
            Ok(toast(
                show_detail(state, screen, "Anki", &plain_markdown(&message), vec![back]),
                ok,
                &message,
            ))
        }
        _ => Err("Unknown Anki action".into()),
    }
}

#[derive(Default)]
struct Anki {
    // SDK state is staged and can roll back after Anki has accepted a write.
    // Keep one-use grants outside that transaction, scoped to the session and action.
    confirmations: Mutex<HashSet<(String, String)>>,
}

impl Anki {
    fn take_confirmation(&self, session: &str, state: &mut Value) -> bool {
        state["confirmation"].take().as_str().is_some_and(|id| {
            self.confirmations
                .lock()
                .unwrap()
                .remove(&(session.to_owned(), id.to_owned()))
        })
    }
}

impl Extension for Anki {
    fn id(&self) -> &'static str {
        "com.tezbar.native.anki"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        _: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            // The SDK injects the session ID and immutable session preferences.
            let session = text(payload, "sessionId");
            if operation == "extension:dispose-session" {
                self.take_confirmation(session, state);
                return Ok(sdk::unchanged());
            }
            let prefs = &payload["preferences"];
            let api = match AnkiApi::new(prefs) {
                Ok(api) => api,
                Err(error) => return Ok(failure("Anki", &error)),
            };
            match operation {
                "extension:run-command" => {
                    let origin = match command {
                        "decks" => "decks",
                        "browseCards" => "cards",
                        "addCard" => "add",
                        "viewStats" => "stats",
                        _ => return Err("Unknown Anki command".into()),
                    };
                    let profile = match api.profile().await {
                        Ok(profile) => profile,
                        Err(error) => return Ok(failure("Anki", &error)),
                    };
                    let expected = text(prefs, "profile").trim();
                    if !expected.is_empty() && profile != expected {
                        return Ok(failure(
                            "Anki",
                            &format!("Switch Anki to the configured profile: {expected}"),
                        ));
                    }
                    *state =
                        json!({"profile":profile,"command":command,"origin":origin,"query":""});
                    match refresh(&api, state).await {
                        Ok(view) => Ok(view),
                        Err(error) => Ok(failure("Anki", &error.to_string())),
                    }
                }
                "extension:search-text-changed"
                    if matches!(text(state, "screen"), "decks" | "cards") =>
                {
                    api.check_profile(state).await?;
                    state["query"] = json!(text(payload, "searchText")
                        .chars()
                        .take(800)
                        .collect::<String>());
                    state["offset"] = json!(0);
                    refresh(&api, state).await
                }
                "extension:invoke-action" => {
                    let (operation, target) = selected(state, payload)?;
                    let confirmed = self.take_confirmation(session, state);
                    if operation == "write" && !confirmed {
                        return Err("This Anki confirmation has expired. Check Anki before retrying.".into());
                    }
                    if operation != "write" {
                        api.check_profile(state).await?;
                    } else if let Err(error) = api.check_profile(state).await {
                        state["actions"] = json!({});
                        return Ok(failure("Anki", &error));
                    }
                    let view = invoke(&api, state, payload, &operation, target).await?;
                    if let Some(id) = state["confirmation"].as_str() {
                        self.confirmations
                            .lock()
                            .unwrap()
                            .insert((session.to_owned(), id.to_owned()));
                    }
                    Ok(view)
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Anki::default()).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
