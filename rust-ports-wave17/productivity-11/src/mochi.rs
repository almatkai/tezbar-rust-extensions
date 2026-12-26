//! Mochi: a form that makes a flashcard in one of the user's decks, with the fields of the deck's
//! template. The service answers one request at a time, so nothing here runs side by side.
use crate::kit::{self, array, text, After, App, Fault, Page, View};
use crate::net::{address, part, Service};
use base64::Engine;
use serde_json::{json, Map, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const API: &str = "https://app.mochi.cards/api";
const STORE: &str = "mochi";
/// Decks and templates are asked for again after five minutes.
const FRESH: i64 = 5 * 60 * 1000;

/// The first text in `{"errors": ["…"]}` or `{"errors": {"field": "…"}}`.
fn reason(answer: &Value) -> Option<String> {
    fn first(value: &Value, depth: usize) -> Option<String> {
        match value {
            Value::String(text) => Some(text.clone()),
            Value::Array(all) if depth < 4 => all.iter().find_map(|value| first(value, depth + 1)),
            Value::Object(all) if depth < 4 => all.iter().find_map(|(name, value)| Some(format!("{name}: {}", first(value, depth + 1)?))),
            _ => None,
        }
    }
    first(&answer["errors"], 0)
}

struct Client(Service);

impl Client {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let secret = kit::token(payload, "apiKey", "API Key", "Copy the API key from the account settings of Mochi into the settings of this extension.")?;
        Ok(Self(Service { name: "Mochi", reason, secret }))
    }

    fn signed(&self, request: Request) -> Request {
        let pair = base64::engine::general_purpose::STANDARD.encode(format!("{}:", self.0.secret));
        request.header("Authorization", format!("Basic {pair}")).header("Accept", "application/json")
    }

    async fn get(&self, url: String) -> Result<Value, Fault> {
        self.0.read(|| self.signed(Request::get(&url))).await
    }

    async fn decks(&self) -> Result<Value, Fault> {
        let (mut found, mut bookmark) = (vec![], String::new());
        for _ in 0..20 {
            let query = if bookmark.is_empty() { vec![] } else { vec![("bookmark", bookmark.as_str())] };
            let answer = self.get(address(&format!("{API}/decks"), &query)).await?;
            let page = answer["docs"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Mochi did not send a list of decks."))?;
            found.extend(page.iter().cloned());
            let next = text(&answer, "bookmark");
            if page.is_empty() || next.is_empty() || next == bookmark {
                break;
            }
            bookmark = next.to_owned();
        }
        Ok(decks(found))
    }

    /// The fields of the cards in a deck. Without a template a card has only its content.
    async fn fields(&self, deck: &str) -> Result<Value, Fault> {
        let id: String = deck.chars().filter(|c| !matches!(c, '[' | ']')).collect();
        let answer = self.get(format!("{API}/decks/{}", part(&id))).await?;
        let template = kit::id(&answer["template-id"]);
        if template.is_empty() {
            return Ok(json!({"template": null, "content": "", "fields": []}));
        }
        let answer = self.get(format!("{API}/templates/{}", part(&template))).await?;
        Ok(json!({"template": template, "content": text(&answer, "content"), "fields": fields(&answer["fields"])}))
    }
}

/// The decks in use, in their order.
fn decks(mut found: Vec<Value>) -> Value {
    let set = |value: &Value| !value.is_null() && *value != false;
    found.retain(|deck| !text(deck, "id").is_empty() && !set(&deck["archived?"]) && !set(&deck["trashed?"]));
    found.sort_by(|a, b| a["sort"].as_f64().unwrap_or(0.0).total_cmp(&b["sort"].as_f64().unwrap_or(0.0)));
    let mut rows: Vec<Value> = vec![];
    for deck in found {
        if !rows.iter().any(|row| row[0] == deck["id"]) {
            rows.push(json!([deck["id"], kit::line(text(&deck, "name"))]));
        }
    }
    json!(rows)
}

/// The fields a person can fill in: texts and checkboxes.
fn fields(answer: &Value) -> Vec<Value> {
    let all = answer.as_object().into_iter().flatten().map(|(_, field)| field);
    let mut found: Vec<&Value> = all.filter(|field| matches!(text(field, "type"), "text" | "boolean") && !text(field, "id").is_empty()).collect();
    found.sort_by_key(|field| (text(field, "pos").to_owned(), text(field, "name").to_owned()));
    let slim = |field: &Value| {
        let name = kit::line(text(field, "name"));
        json!({
            "id": field["id"], "name": if name.is_empty() { text(field, "id").to_owned() } else { name }, "type": field["type"],
            "long": field["options"]["multi-line?"] == true, "ticked": field["options"]["boolean-default"] == true,
        })
    };
    found.into_iter().map(slim).collect()
}

/// Tells the accounts apart without keeping the key.
fn owner(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

struct Mochi;

impl Mochi {
    /// What is known under `name`, or what `fetch` finds out.
    async fn cached(ctx: &ExtensionContext, client: &Client, name: &str, fetch: impl std::future::Future<Output = Result<Value, Fault>>) -> Result<Value, Fault> {
        let (now, owner) = (chrono::Utc::now().timestamp_millis(), owner(&client.0.secret));
        let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let entry = &kept["entries"][name];
        let fresh = entry["at"].as_i64().is_some_and(|at| (0..FRESH).contains(&now.saturating_sub(at)));
        if kept["owner"] == json!(owner) && fresh {
            return Ok(entry["value"].clone());
        }
        let value = fetch.await?;
        let (name, new) = (name.to_owned(), json!({"at": now, "value": value}));
        let edit = move |kept: &mut Value| {
            let mut entries = if kept["owner"] == json!(owner) { kept["entries"].as_object().cloned().unwrap_or_default() } else { Map::new() };
            entries.retain(|_, entry| entry["at"].as_i64().is_some_and(|at| now.saturating_sub(at) < FRESH));
            entries.insert(name, new);
            *kept = json!({"owner": owner, "entries": entries});
            Ok(())
        };
        sdk::update_store(ctx, STORE, edit).await?;
        Ok(value)
    }

    /// The card to send, or what is missing.
    fn card(screen: &Value, payload: &Value) -> Result<Value, String> {
        let (deck, form) = (text(screen, "deck"), &screen["form"]);
        let known = array(&form["fields"]);
        if form["template"].is_null() || known.is_empty() {
            let content = text(&payload["formValues"], "content");
            return if content.trim().is_empty() { Err("Write the content of the card first".into()) } else { Ok(json!({"content": content, "deck-id": deck})) };
        }
        let (mut filled, mut texts) = (Map::new(), vec![]);
        for field in known {
            let id = text(field, "id");
            let value = &payload["formValues"][format!("field {id}")];
            let value = if field["type"] == "boolean" { json!(*value == true || *value == "true") } else { json!(value.as_str().unwrap_or_default()) };
            texts.extend(value.as_str().map(|text| !text.trim().is_empty()));
            filled.insert(id.to_owned(), json!({"id": id, "value": value}));
        }
        if !texts.is_empty() && !texts.contains(&true) {
            return Err("Fill in at least one field".into());
        }
        Ok(json!({"content": form["content"], "deck-id": deck, "template-id": form["template"], "fields": filled}))
    }
}

impl App for Mochi {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let client = Client::new(payload)?;
        let decks = Self::cached(ctx, &client, "decks", client.decks()).await?;
        let first = array(&decks).first().map(|deck| deck[0].clone());
        let known = array(&decks).iter().any(|deck| deck[0] == screen["deck"]);
        screen["decks"] = decks;
        if !known {
            screen["deck"] = first.unwrap_or_default();
        }
        let deck = text(screen, "deck").to_owned();
        if !deck.is_empty() {
            screen["form"] = Self::cached(ctx, &client, &format!("deck {deck}"), client.fields(&deck)).await?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        const TITLE: &str = "Create Card";
        let decks = array(&screen["decks"]);
        let site = |view: &mut View| view.action("Open Mochi in Browser", "open", "https://app.mochi.cards");
        if decks.is_empty() {
            let actions = vec![site(view), kit::refresh(view)];
            return Page::new(TITLE, kit::detail("# No Decks\n\nMake a deck in Mochi first, then refresh.", &[], actions));
        }
        let mut actions = vec![view.submit("Create Card", "create", Value::Null), site(view)];
        for (deck, number) in decks.iter().zip(1..=5) {
            actions.push(view.action(&format!("Switch to {}", text(&json!({"name": deck[1]}), "name")), "deck", deck[0].clone()));
            kit::key(view, &number.to_string());
        }
        actions.push(view.action("Clear Cache", "clear", Value::Null));
        kit::key(view, "d");
        let live = view.callback("deck", Value::Null);
        let mut fields = vec![
            kit::field("Dropdown", "deck", "Deck", screen, screen["deck"].clone(), json!({"options": decks, "value": screen["deck"], "actionId": live})),
            tezbar_port_kit::ui::node("Form.Separator", json!({}), vec![]),
        ];
        let known = array(&screen["form"]["fields"]);
        if known.is_empty() {
            fields.push(kit::field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "The card in Markdown"})));
        }
        for field in known {
            let (id, name) = (format!("field {}", text(field, "id")), text(field, "name"));
            fields.push(if field["type"] == "boolean" {
                kit::field("Checkbox", &id, "", screen, field["ticked"].clone(), json!({"label": name}))
            } else {
                let kind = if field["long"] == true { "TextArea" } else { "TextField" };
                kit::field(kind, &id, name, screen, json!(""), json!({}))
            });
        }
        Page::new(TITLE, kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "deck" => {
                screen["deck"] = if data.is_string() { data } else { payload["formValues"]["value"].clone() };
                Ok(After::Reload)
            }
            "clear" => {
                sdk::update_store(ctx, STORE, |kept| {
                    *kept = json!({});
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Cache Cleared".into(), String::new()))
            }
            "create" => {
                kit::typed(screen, payload);
                let chosen = payload["formValues"]["deck"].clone();
                if chosen.is_string() && chosen != screen["deck"] {
                    // The fields on screen belong to the deck chosen before.
                    screen["deck"] = chosen;
                    return Ok(After::Reload);
                }
                let card = Self::card(screen, payload).map_err(|error| Fault::titled("Card Not Created", error))?;
                let client = Client::new(payload)?;
                client.0.change(client.signed(Request::post(format!("{API}/cards"), card)), "Look into the deck before you try again.").await?;
                kit::reset(screen);
                let name = array(&screen["decks"]).iter().find(|deck| deck[0] == screen["deck"]).and_then(|deck| deck[1].as_str()).unwrap_or_default();
                Ok(After::Said("Card Created".into(), name.to_owned()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Mochi, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decks_in_use_are_sorted() {
        let found = decks(vec![
            json!({"id": "b", "name": "Б", "sort": 2}),
            json!({"id": "x", "name": "Old", "sort": 0, "archived?": true}),
            json!({"id": "y", "name": "Gone", "sort": 0, "trashed?": {"date": "2026-01-01"}}),
            json!({"id": "a", "name": "A", "sort": 1, "archived?": false, "trashed?": null}),
            json!({"id": "a", "name": "A", "sort": 1}),
            json!(7),
        ]);
        assert_eq!(found, json!([["a", "A"], ["b", "Б"]]));
    }

    #[test]
    fn only_texts_and_checkboxes_become_fields() {
        let found = fields(&json!({
            "z": {"id": "z", "name": "Front", "type": "text", "pos": "a", "options": {"multi-line?": true}},
            "a": {"id": "a", "name": "Known", "type": "boolean", "pos": "b", "options": {"boolean-default": true}},
            "s": {"id": "s", "name": "Voice", "type": "speech", "pos": "c"},
        }));
        assert_eq!(found, [
            json!({"id": "z", "name": "Front", "type": "text", "long": true, "ticked": false}),
            json!({"id": "a", "name": "Known", "type": "boolean", "long": false, "ticked": true}),
        ]);
    }

    #[test]
    fn a_card_needs_some_text() {
        let screen = json!({"deck": "d", "form": {"template": "t", "content": "<< Front >>", "fields": [{"id": "f", "type": "text"}, {"id": "b", "type": "boolean"}]}});
        let card = Mochi::card(&screen, &json!({"formValues": {"field f": "Ёж 🦔", "field b": true}})).unwrap();
        assert_eq!(card, json!({"content": "<< Front >>", "deck-id": "d", "template-id": "t", "fields": {"f": {"id": "f", "value": "Ёж 🦔"}, "b": {"id": "b", "value": true}}}));
        assert!(Mochi::card(&screen, &json!({"formValues": {"field f": " ", "field b": true}})).is_err());
        let plain = json!({"deck": "d", "form": {"template": null, "fields": []}});
        assert_eq!(Mochi::card(&plain, &json!({"formValues": {"content": "x"}})).unwrap(), json!({"content": "x", "deck-id": "d"}));
        assert!(Mochi::card(&plain, &json!({})).is_err());
    }

    #[test]
    fn reasons_are_found_at_any_place() {
        assert_eq!(reason(&json!({"errors": ["Please upgrade."]})).as_deref(), Some("Please upgrade."));
        assert_eq!(reason(&json!({"errors": {"content": ["cannot be nil"]}})).as_deref(), Some("content: cannot be nil"));
        assert_eq!(reason(&json!({})), None);
    }
}
