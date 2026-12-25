//! The API keys of the user. The private parts are kept in `secrets` only and never reach a screen.
use super::api::{Apple, KEYS_PAGE};
use crate::{kit::{self, array, field, given, text, After, Fault, Page, Row, View}, secrets};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const STORE: &str = "keys";
const FILE_LIMIT: u64 = 16 * 1024;

async fn saved(ctx: &ExtensionContext) -> Result<Value, Fault> {
    secrets::load(ctx, STORE).await.map_err(|error| Fault::titled("Keys Not Readable", error))
}

/// The key in use, or none when the user has not added one yet.
pub async fn current(ctx: &ExtensionContext) -> Result<Option<Apple>, Fault> {
    let saved = saved(ctx).await?;
    let keys = array(&saved["keys"]);
    match keys.iter().find(|key| key["key"] == saved["current"]).or(keys.first()) {
        Some(key) => Apple::new(key).map(Some),
        None => Ok(None),
    }
}

/// What a screen may know about the keys.
fn outline(saved: &Value) -> Vec<Value> {
    let keys = array(&saved["keys"]);
    let current = if keys.iter().any(|key| key["key"] == saved["current"]) { saved["current"].clone() } else { keys.first().map(|key| key["key"].clone()).unwrap_or_default() };
    let mut rows: Vec<Value> = keys.iter().map(|key| json!({"key": key["key"], "name": key["name"], "issuer": key["issuer"], "current": key["key"] == current})).collect();
    // Keys of single persons first, then the ones of teams.
    rows.sort_by_key(|key| !text(key, "issuer").is_empty());
    rows
}

pub async fn load(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    screen["rows"] = json!(outline(&saved(ctx).await?));
    Ok(())
}

fn label(key: &Value) -> &str {
    match text(key, "name") {
        "" => text(key, "key"),
        name => name,
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |key| format!("{} {}", text(key, "name"), text(key, "key")));
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|key| {
            let (number, issuer) = (text(key, "key"), text(key, "issuer"));
            let current = key["current"] == true;
            let mut ids = vec![];
            if !current {
                ids.push(view.action("Use This Key", "use-key", number));
            }
            ids.push(view.action("Add API Key", "add-key", Value::Null));
            ids.push(view.action("Rename", "rename-key", key.clone()));
            ids.push(kit::copy(view, "Copy Key ID", number, "Copied the Key ID"));
            ids.push(view.action("Open API Keys on the Web", "open", KEYS_PAGE));
            ids.push(kit::danger(view, "Remove from Tezbar", "remove-key", key.clone()));
            ids.push(kit::danger(view, "Remove All Keys from Tezbar", "remove-keys", Value::Null));
            let row = Row {
                id: number,
                title: label(key),
                subtitle: if text(key, "name").is_empty() { "" } else { number },
                icon: if current { kit::icon("check-circle", "green") } else { kit::icon("key", "secondarytext") },
                accessories: vec![kit::tag(if current { "In Use" } else { "" }, "green")],
                actions: ids,
            };
            ((if issuer.is_empty() { "Individual Keys" } else { "Team Keys" }).to_owned(), row.build())
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Add API Key", "add-key", Value::Null)];
        children.push(kit::nothing(screen, "No API Keys", "Add a key of App Store Connect.", &ids));
    }
    Page::new("API Keys", kit::searchable(screen, "Search keys", hidden, children))
}

/// The form for a new key. `locked` screens show it in place of their own content.
pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let person = screen["personal"] == true;
    let pick = view.callback("key-kind", Value::Null);
    let kind = if person { "person" } else { "team" };
    let mut fields = vec![
        kit::describe("App Store Connect", "The extension signs in with an API key. Create one under Users and Access, Integrations, and download its private key file. Tezbar keeps the key encrypted on this computer."),
        field("Dropdown", "kind", "Kind of Key", screen, json!(kind), json!({"value": kind, "actionId": pick, "options": [["team", "Team Key"], ["person", "Individual Key"]]})),
        field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Optional, to tell keys apart"})),
    ];
    if !person {
        fields.push(field("TextField", "issuer", "Issuer ID", screen, json!(""), json!({"placeholder": "57246542-96fe-1a63-e053-0824d011072a", "info": "It is shown above the list of team keys."})));
    }
    fields.push(field("TextField", "key", "Key ID", screen, json!(""), json!({"placeholder": "2X9R4HXF34"})));
    fields.push(field("FilePicker", "file", "Private Key File", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "info": "The downloaded file ends with .p8."})));
    let ids = vec![view.submit("Add Key", "save-key", Value::Null), view.action("Open API Keys on the Web", "open", KEYS_PAGE)];
    Page::new("Add API Key", kit::form(fields, ids))
}

pub fn draw_rename(screen: &Value, view: &mut View) -> Page {
    let key = &screen["key"];
    let fields = vec![kit::describe("Key ID", text(key, "key")), field("TextField", "name", "Name", screen, json!(text(key, "name")), json!({}))];
    let ids = vec![view.submit("Save Name", "save-key-name", Value::Null)];
    Page::new("Rename Key", kit::form(fields, ids))
}

fn valid_issuer(raw: &str) -> bool {
    raw.len() == 36 && raw.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && raw.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
}

fn valid_key(raw: &str) -> bool {
    (8..=20).contains(&raw.len()) && raw.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

async fn read_file(path: &str) -> Result<String, String> {
    let about = tokio::fs::metadata(path).await.map_err(|_| "This file cannot be read")?;
    if !about.is_file() || about.len() > FILE_LIMIT {
        return Err("This is not a private key file".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| "This file cannot be read")?;
    String::from_utf8(bytes).map_err(|_| "This is not a private key file".into())
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let person = given(payload, "kind") == "person";
    let (number, issuer) = (given(payload, "key").to_owned(), if person { "" } else { given(payload, "issuer") }.to_lowercase());
    let mut errors = vec![];
    if !person && !valid_issuer(&issuer) {
        errors.push(("issuer", "Enter the Issuer ID as App Store Connect shows it".to_owned()));
    }
    if !valid_key(&number) {
        errors.push(("key", "Enter the Key ID: capital letters and digits".into()));
    }
    let mut pem = String::new();
    match kit::chosen(payload, "file").first() {
        None => errors.push(("file", "Choose the private key file".into())),
        Some(path) => match read_file(path).await {
            Ok(text) => pem = text,
            Err(error) => errors.push(("file", error)),
        },
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    let key = json!({"key": number, "issuer": issuer, "name": ui::clean_line(given(payload, "name"), 100), "pem": pem});
    let Ok(apple) = Apple::new(&key) else {
        return Err(kit::invalid(screen, payload, &[("file", "This file holds no private key of App Store Connect".into())]));
    };
    kit::typed(screen, payload);
    let mut remark = format!("Key {number} is in use now");
    match apple.get("/apps", &[("limit", "1")]).await {
        Ok(_) => {}
        // The key is good, its role just does not include apps.
        Err(fault) if fault.title == "No Access" => remark.push_str(". Its role may not see apps, so some commands will not work"),
        Err(fault) if fault.title == "Key Not Accepted" => {
            return Err(Fault::titled("Key Not Accepted", "App Store Connect did not accept this combination of Issuer ID, Key ID and file. Nothing was saved."));
        }
        Err(fault) => return Err(Fault::titled(&fault.title, format!("{} The key was not saved.", fault.message))),
    }
    secrets::update(ctx, STORE, move |saved| {
        let mut keys = array(&saved["keys"]).to_vec();
        keys.retain(|old| old["key"] != key["key"]);
        saved["current"] = key["key"].clone();
        keys.push(key);
        saved["keys"] = json!(keys);
        Ok(())
    })
    .await?;
    if screen["locked"] == true {
        (screen["locked"], screen["values"]) = (json!(false), Value::Null);
        return kit::changed("Added the Key", remark);
    }
    kit::done("Added the Key", remark)
}

/// Changes the saved keys. The one named `number` must still be there.
async fn edit(ctx: &ExtensionContext, number: String, work: impl FnOnce(&mut Value, usize) + Send + 'static) -> Result<(), Fault> {
    secrets::update(ctx, STORE, move |saved| {
        let index = array(&saved["keys"]).iter().position(|key| key["key"] == number.as_str()).ok_or("This key is not saved any more")?;
        work(saved, index);
        Ok(())
    })
    .await
    .map_err(Fault::from)
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Option<Result<After, Fault>> {
    let number = data["key"].as_str().or(data.as_str()).unwrap_or_default().to_owned();
    Some(match verb {
        "add-key" => Ok(After::Push(json!({"kind": "add-key"}))),
        "key-kind" => {
            screen["personal"] = json!(text(&payload["formValues"], "value") == "person");
            Ok(After::Redraw)
        }
        "save-key" => save(ctx, payload, screen).await,
        "use-key" => {
            let name = number.clone();
            match edit(ctx, number.clone(), move |saved, _| saved["current"] = json!(number)).await {
                Ok(()) => kit::changed("Changed the Key", format!("Every command uses {name} now")),
                Err(fault) => Err(fault),
            }
        }
        "rename-key" => Ok(After::Push(json!({"kind": "rename-key", "key": data}))),
        "save-key-name" => {
            let (number, name) = (text(&screen["key"], "key").to_owned(), ui::clean_line(given(payload, "name"), 100));
            let renamed = edit(ctx, number, move |saved, index| {
                if let Some(key) = saved["keys"].get_mut(index) {
                    key["name"] = json!(name);
                }
            });
            match renamed.await {
                Ok(()) => kit::done("Renamed the Key", ""),
                Err(fault) => Err(fault),
            }
        }
        "remove-key" => remove(ctx, number, label(data)).await,
        "remove-keys" => remove_all(ctx).await,
        _ => return None,
    })
}

async fn remove(ctx: &ExtensionContext, number: String, name: &str) -> Result<After, Fault> {
    if !kit::confirm(ctx, &format!("Remove the key {name}?"), "Tezbar forgets this key. In App Store Connect it stays valid until you revoke it there.", "Remove Key").await? {
        return Ok(After::Stay);
    }
    edit(ctx, number, |saved, index| {
        if let Some(keys) = saved["keys"].as_array_mut() {
            keys.remove(index);
        }
    })
    .await?;
    kit::changed("Removed the Key", "")
}

async fn remove_all(ctx: &ExtensionContext) -> Result<After, Fault> {
    if !kit::confirm(ctx, "Remove all API keys?", "Tezbar forgets every saved key and the extension is signed out. In App Store Connect the keys stay valid until you revoke them there.", "Remove All Keys").await? {
        return Ok(After::Stay);
    }
    secrets::remove(ctx, STORE).await?;
    kit::changed("Removed All Keys", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_never_see_the_private_part() {
        let saved = json!({"current": "gone", "keys": [{"key": "TEAM", "issuer": "i", "name": "", "pem": "SECRET"}, {"key": "ME", "issuer": "", "name": "Мой", "pem": "SECRET"}]});
        let rows = outline(&saved);
        assert!(!json!(rows).to_string().contains("SECRET"));
        assert_eq!((label(&rows[0]), label(&rows[1]), &rows[1]["current"]), ("Мой", "TEAM", &json!(true)));
        assert!(outline(&json!({})).is_empty());
    }

    #[test]
    fn ids_are_checked() {
        assert!(valid_issuer("57246542-96fe-1a63-e053-0824d011072a") && valid_key("2X9R4HXF34"));
        for bad in ["", "57246542-96fe-1a63-e053-0824d011072", "57246542-96fe-1a63-e053-0824d01107я", "2X9R4HXF34"] {
            assert!(!valid_issuer(bad), "{bad}");
        }
        for bad in ["", "2x9r4hxf34", "ABC", "ABCDEFGHI J"] {
            assert!(!valid_key(bad), "{bad}");
        }
    }
}
