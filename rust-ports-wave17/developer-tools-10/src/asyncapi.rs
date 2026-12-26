//! AsyncAPI: checks documents against the published schema of their version, and opens them in
//! AsyncAPI Studio. A document itself is only sent anywhere when it is opened in Studio.
mod rules;
mod schema;

use crate::kit::{self, After, App, Fault, View};
use base64::Engine;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STUDIO: &str = "https://studio.asyncapi.com/";
/// Longer addresses are cut off or refused by Windows and by browsers.
const ADDRESS: usize = 30_000;
const LONGEST: usize = 1024 * 1024;
const PLACEHOLDER: &str = "asyncapi: '2.6.0'\ninfo:\n  title: Orders\n  version: 1.0.0\nchannels:\n  order/placed:\n    subscribe:\n      message:\n        name: OrderPlaced";

struct Documents;

/// A mistake: where it is, and what is wrong.
#[derive(Debug, Clone, PartialEq)]
pub struct Mistake {
    pub place: String,
    pub what: String,
}

/// YAML as JSON, with the limits that keep a hostile document harmless.
fn plain(node: serde_yaml::Value, depth: usize, count: &mut usize) -> Result<Value, String> {
    use serde_yaml::Value as Yaml;
    *count += 1;
    if depth > 64 || *count > 100_000 {
        return Err("The document is too large or nested too deeply to be checked".into());
    }
    Ok(match node {
        Yaml::Null => Value::Null,
        Yaml::Bool(value) => value.into(),
        Yaml::Number(number) => number.as_i64().map(Value::from).or(number.as_u64().map(Value::from)).or(number.as_f64().map(Value::from)).unwrap_or_default(),
        Yaml::String(text) => text.into(),
        Yaml::Sequence(entries) => entries.into_iter().map(|entry| plain(entry, depth + 1, count)).collect::<Result<Vec<_>, _>>()?.into(),
        Yaml::Mapping(entries) => {
            let mut map = serde_json::Map::new();
            for (key, value) in entries {
                let key = match plain(key, depth + 1, count)? {
                    Value::String(key) => key,
                    key @ (Value::Number(_) | Value::Bool(_) | Value::Null) => key.to_string(),
                    _ => return Err("A list or an object cannot be the name of a field".into()),
                };
                map.insert(key, plain(value, depth + 1, count)?);
            }
            map.into()
        }
        Yaml::Tagged(tagged) => plain(tagged.value, depth + 1, count)?,
    })
}

fn read(document: &str) -> Result<Value, String> {
    let mut yaml: serde_yaml::Value = serde_yaml::from_str(document.trim_start_matches('\u{feff}')).map_err(|why| ui::clean_line(&format!("This is neither YAML nor JSON: {why}"), 400))?;
    yaml.apply_merge().map_err(|why| ui::clean_line(&why.to_string(), 400))?;
    plain(yaml, 0, &mut 0)
}

/// The version that a document says it follows, for example 2.6.0.
fn version(document: &Value) -> Result<String, String> {
    if !document.is_object() {
        return Err("This is not an AsyncAPI document".into());
    }
    let version = document["asyncapi"].as_str().ok_or("The field \"asyncapi\" with the version, such as '2.6.0', is missing")?;
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() == 3 && parts.iter().all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())) {
        Ok(version.into())
    } else {
        Err("The field \"asyncapi\" must hold a version with three numbers, such as '2.6.0'".into())
    }
}

/// What is wrong with a document; nothing when it is valid. An `Err` means it was not checked.
async fn check(text: String) -> Result<Vec<Mistake>, Fault> {
    if text.len() > LONGEST {
        return Err(Fault::titled("Document Too Long", "Documents of at most 1 MB can be checked."));
    }
    let first = |what: String| vec![Mistake { place: String::new(), what }];
    let document = match kit::blocking(move || Ok(read(&text))).await? {
        Ok(document) => document,
        Err(why) => return Ok(first(why)),
    };
    let version = match version(&document) {
        Ok(version) => version,
        Err(why) => return Ok(first(why)),
    };
    let url = format!("https://asyncapi.com/schema-store/{version}.json");
    let schema = match kit::fetch(&url, "AsyncAPI").await {
        Err(fault) if fault.status == 404 => return Ok(first(format!("AsyncAPI has published no version {version}"))),
        answer => answer?,
    };
    if !schema["definitions"].is_object() {
        return Err(kit::unreadable("AsyncAPI"));
    }
    kit::blocking(move || {
        // Schemas refer to each other, so a deep document needs more stack than usual.
        let work = move || {
            let mut found = schema::check(&schema, &document)?;
            found.extend(rules::check(&schema, &document)?);
            Ok(found)
        };
        let thread = std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(work).map_err(|why| Fault::from(why.to_string()))?;
        thread.join().map_err(|_| Fault::from("The check was interrupted"))?.map_err(|why: String| Fault::titled("Not Checked", why))
    })
    .await
}

fn studio_address(document: &str) -> Result<String, Fault> {
    // The address has no room for more; this also bounds the work.
    if document.len() < ADDRESS {
        let encoded = base64::engine::general_purpose::STANDARD.encode(document);
        let address = format!("{STUDIO}?base64={}", encode_component(&encoded));
        if address.len() <= ADDRESS {
            return Ok(address);
        }
    }
    Err(Fault::titled("Document Too Long", "It does not fit into the address of AsyncAPI Studio. Open Studio and paste the document there.").link("Open Studio", STUDIO))
}

async fn open_studio(ctx: &ExtensionContext, document: &str) -> Result<(), Fault> {
    // `web::safe_link` stops at 4096 bytes; everything but the encoded part is fixed here.
    let reply = sdk::open(ctx, &studio_address(document)?).await?;
    ui::checked(reply, "Tezbar could not open the browser")?;
    Ok(())
}

/// All mistakes on one line, as far as they fit into a notice.
fn summary(mistakes: &[Mistake]) -> String {
    let mut lines: Vec<String> = mistakes.iter().take(3).map(sentence).collect();
    if mistakes.len() > 3 {
        lines.push(format!("and {} more", mistakes.len() - 3));
    }
    lines.join("; ")
}

fn sentence(mistake: &Mistake) -> String {
    if mistake.place.is_empty() { mistake.what.clone() } else { format!("{}: {}", mistake.place, mistake.what) }
}

impl App for Documents {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": "form", "command": command})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "mistakes" {
            let mistakes = kit::array(&screen["mistakes"]);
            let mut markdown = "# Your AsyncAPI document is invalid\n".to_owned();
            for mistake in mistakes {
                let (place, what) = (kit::text(mistake, "place"), ui::escape_markdown(kit::text(mistake, "what")));
                let place = if place.is_empty() { String::new() } else { format!("**{}**: ", ui::escape_markdown(place)) };
                markdown.push_str(&format!("\n- {place}{what}"));
            }
            if mistakes.len() >= schema::MOST {
                markdown.push_str("\n\n*There may be more mistakes.*");
            }
            let actions = vec![view.action("Open in AsyncAPI Studio", "studio", screen["document"].clone()), kit::copy(view, "Copy Errors", kit::text(screen, "all"), "Errors copied")];
            return ("Validation Errors".into(), kit::detail(&markdown, vec![], actions));
        }
        let mut field = kit::field("TextArea", "document", "YAML/JSON AsyncAPI document", "", PLACEHOLDER);
        if let Some(error) = screen["error"].as_str() {
            field["props"]["error"] = json!(error);
        }
        let studio = screen["command"] == "open-in-studio";
        let (title, button) = if studio { ("Open in AsyncAPI Studio", "Open in AsyncAPI Studio") } else { ("Validate AsyncAPI Document", "Validate") };
        let mut actions = vec![view.submit(button, "submit", Value::Null)];
        if screen["document"].is_string() {
            actions.push(view.action("Open Checked Document in AsyncAPI Studio", "studio", screen["document"].clone()));
        }
        (title.into(), kit::form(vec![field], actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "studio" {
            open_studio(ctx, data.as_str().unwrap_or_default()).await?;
            return Ok(After::Stay);
        }
        let document = kit::text(&payload["formValues"], "document").to_owned();
        if document.trim().is_empty() {
            let why = "You must provide an AsyncAPI document";
            screen["error"] = json!(why);
            return Err(Fault::titled(why, ""));
        }
        screen["error"] = Value::Null;
        if screen["command"] == "open-in-studio" {
            open_studio(ctx, &document).await?;
            return Ok(After::Redraw);
        }
        screen["document"] = json!(document);
        let mistakes = check(document.clone()).await?;
        if mistakes.is_empty() {
            return Ok(After::Said("Your AsyncAPI document is valid".into()));
        }
        let all: Vec<String> = mistakes.iter().map(sentence).collect();
        let shown: Vec<Value> = mistakes.iter().map(|mistake| json!({"place": mistake.place, "what": mistake.what})).collect();
        Ok(After::Push(json!({"kind": "mistakes", "document": document, "mistakes": shown, "all": all.join("\n")})))
    }
}

/// The commands without a window take the document from the clipboard.
async fn from_clipboard(ctx: &ExtensionContext, command: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let document = kit::text(&reply, "text").to_owned();
    if document.trim().is_empty() {
        return Err("Your clipboard is empty".into());
    }
    let told = |fault: Fault| format!("{}: {}", fault.title, fault.message);
    if command == "open-in-studio-clipboard" {
        open_studio(ctx, &document).await.map_err(told)?;
        return Ok(sdk::no_view("Opened in AsyncAPI Studio"));
    }
    let mistakes = check(document).await.map_err(told)?;
    if mistakes.is_empty() {
        return Ok(sdk::no_view("Your AsyncAPI document is valid"));
    }
    Err(format!("Your AsyncAPI document is invalid: {}", summary(&mistakes)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !command.ends_with("-clipboard") {
        return kit::serve(&Documents, ctx, command, op, payload, state).await;
    }
    // The session is also called when it closes, and must not act again then.
    if op == "extension:run-command" { from_clipboard(ctx, command).await } else { Ok(sdk::unchanged()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_read() {
        let document = read("asyncapi: '2.6.0'\nx: &a {k: 1}\ny:\n  <<: *a\n  200: да 🚀\n").unwrap();
        assert_eq!(document, json!({"asyncapi": "2.6.0", "x": {"k": 1}, "y": {"k": 1, "200": "да 🚀"}}));
        assert_eq!(read("{\"asyncapi\": \"3.0.0\"}").unwrap(), json!({"asyncapi": "3.0.0"}));
        for bad in ["a: b: c", "{", "? [1]\n: 2", &format!("{}1{}", "[".repeat(80), "]".repeat(80))] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_version_is_checked_before_it_is_used() {
        assert_eq!(version(&json!({"asyncapi": "2.6.0"})).as_deref(), Ok("2.6.0"));
        for bad in [json!(null), json!([]), json!({}), json!({"asyncapi": 2}), json!({"asyncapi": "2.6"}), json!({"asyncapi": "../a.b.c"}), json!({"asyncapi": "2.6.x"})] {
            assert!(version(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn studio_gets_the_whole_document_or_nothing() {
        assert_eq!(studio_address("a: >?").unwrap(), "https://studio.asyncapi.com/?base64=YTogPj8%3D");
        assert!(studio_address(&"ж".repeat(9_000)).unwrap().len() <= ADDRESS);
        assert!(studio_address(&"ж".repeat(12_000)).is_err() && studio_address(&"a".repeat(1 << 20)).is_err());
    }
}
