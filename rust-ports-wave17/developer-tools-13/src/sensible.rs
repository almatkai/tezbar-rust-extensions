//! Data out of a document with Sensible: choose a type and a file, send it once, wait for the result.
use crate::{files, kit::{self, text, After, App, Fault, Page, View}};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const API: &str = "https://api.sensible.so/v0";
const SERVICE: &str = "Sensible";
const LIMIT: u64 = 50 * 1024 * 1024;
/// Questions for the result, five seconds apart, before the screen waits for the user.
const ASKED: u64 = 120;

struct Sensible {
    key: Result<String, Fault>,
}

fn size(bytes: usize) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        1024..=1_048_575 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// What the screen keeps of a finished extraction.
fn result(answer: &Value) -> Value {
    let summary = &answer["validation_summary"];
    let count = |value: &Value| kit::array(value).len();
    let data = serde_json::to_string_pretty(&answer["parsed_document"]).unwrap_or_default();
    json!({
        "present": summary["fields_present"].as_u64(), "fields": summary["fields"].as_u64(),
        "data": ui::bounded(&data, 390_000), "cut": data.len() > 390_000,
        "type": ui::clean_line(text(answer, "type"), 300), "configuration": ui::clean_line(text(answer, "configuration"), 300),
        "errors": count(&answer["errors"]), "validations": count(&answer["validations"]),
    })
}

impl Sensible {
    /// Sends the document and gives the id of the extraction.
    async fn send(&self, kind: &str, bytes: Vec<u8>) -> Result<String, Fault> {
        let url = format!("{API}/generate_upload_url/{}?environment=production", sdk::encode_component(kind));
        let request = Request::post(url, json!({})).bearer(&self.key.clone()?).timeout(30);
        let answer = kit::judge(kit::write(request).await?, SERVICE)?;
        let (id, target) = (kit::id(&answer["id"]), text(&answer, "upload_url").to_owned());
        if id.is_empty() || !target.starts_with("https://") {
            return Err(kit::unreadable(SERVICE));
        }
        // The address itself is the permission. An empty type fits every way it can be signed.
        let mut upload = Request::new(reqwest::Method::PUT, target).timeout(150);
        upload.body = Body::Bytes(bytes, String::new());
        let unsure = |why: String| Fault::titled("No Clear Answer", format!("{why} The document may still have arrived as extraction {id}. Look at app.sensible.so before sending it again."));
        let reply = upload.send().await.map_err(unsure)?;
        if !reply.ok() {
            return Err(Fault::titled("Document Not Sent", format!("The storage of Sensible refused the document (HTTP {}).", reply.status)));
        }
        Ok(id)
    }

    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let kind = kit::given(payload, "documentType").to_owned();
        let files = kit::chosen(payload, "filePaths");
        let mut errors = vec![];
        if !kit::array(&screen["types"]).iter().any(|known| *known == *kind) {
            errors.push(("documentType", "Choose a document type".to_owned()));
        }
        let path = match files.as_slice() {
            [one] => PathBuf::from(one),
            [] => PathBuf::new(),
            _ => {
                errors.push(("filePaths", "Choose only one document".to_owned()));
                PathBuf::new()
            }
        };
        let name = ui::clean_line(&path.file_name().unwrap_or_default().to_string_lossy(), 200);
        if name.is_empty() && errors.iter().all(|(field, _)| *field != "filePaths") {
            errors.push(("filePaths", "Choose a document".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let bytes = match kit::blocking(move || files::read_bytes(&path, LIMIT)).await? {
            Ok(bytes) if bytes.is_empty() => Err("The file is empty".to_owned()),
            other => other,
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(why) => return Err(kit::invalid(screen, payload, &[("filePaths", why)])),
        };
        kit::typed(screen, payload);
        let question = format!("“{name}” ({}) is uploaded to Sensible (api.sensible.so) and read there as “{kind}”. The extraction counts towards your Sensible plan and stays in your account there.", size(bytes.len()));
        if !kit::confirm(ctx, "Send This Document to Sensible?", &question, "Send Document").await? {
            return Ok(After::Stay);
        }
        let id = self.send(&kind, bytes).await?;
        Ok(After::Push(json!({"kind": "extraction", "id": id, "live": true})))
    }
}

impl App for Sensible {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let key = self.key.clone()?;
        if screen["kind"] != "extraction" {
            let url = format!("{API}/document_types");
            let answer = kit::judge(kit::read(|| Request::get(&url).bearer(&key)).await?, SERVICE)?;
            let types = kit::listed(answer, SERVICE)?;
            let names: Vec<&str> = types.iter().map(|one| text(one, "name")).filter(|name| !name.is_empty()).take(1000).collect();
            screen["types"] = json!(names);
            return Ok(());
        }
        if screen["result"].is_object() {
            return Ok(());
        }
        let asked = screen["asked"].as_u64().unwrap_or(0) + 1;
        screen["asked"] = json!(asked);
        // Set before the question, so that a missed answer does not end the waiting.
        let waiting = !asked.is_multiple_of(ASKED);
        if waiting {
            kit::again(ctx, Duration::from_secs(5));
        }
        let url = format!("{API}/documents/{}", sdk::encode_component(text(screen, "id")));
        let answer = kit::judge(kit::read(|| Request::get(&url).bearer(&key).limit(16 * 1024 * 1024)).await?, SERVICE)?;
        match text(&answer, "status") {
            "COMPLETE" => screen["result"] = result(&answer),
            "FAILED" => screen["failed"] = json!(true),
            _ if answer.is_object() => {}
            _ => return Err(kit::unreadable(SERVICE)),
        }
        screen["live"] = json!(waiting && screen["result"].is_null() && screen["failed"] != true);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] != "extraction" {
            let submit = view.submit("Submit", "submit", Value::Null);
            let types = kit::array(&screen["types"]);
            let options: Vec<Value> = types.iter().map(|name| json!([name, name])).collect();
            let first = types.first().cloned().unwrap_or(json!(""));
            let fields = vec![
                kit::field("Dropdown", "documentType", "Document Type", screen, first, json!({"options": options})),
                kit::field("FilePicker", "filePaths", "Document (PDF)", screen, json!([]), json!({"allowMultipleSelection": false})),
                ui::node("Form.Separator", json!({}), vec![]),
                kit::describe("Instructions", "Document types are set up at Sensible.so. A type can have several configurations, each with its own fields; Sensible picks the one that fits the document.\n\nOnly configurations that are published to production are used."),
            ];
            let refresh = kit::refresh(view);
            return Page::new("Run Extraction", kit::form(fields, vec![submit, refresh]));
        }
        let link = format!("https://app.sensible.so/extraction/?e={}", sdk::encode_component(text(screen, "id")));
        let open = view.action("Open in Sensible", "open", link.clone());
        let found = &screen["result"];
        if !found.is_object() {
            let (title, body) = match (screen["failed"] == true, screen["live"] == true) {
                (true, _) => ("Extraction Failed", "Sensible could not read this document. Its page says more."),
                (_, true) => ("Extracting...", "Sensible is reading the document. This page shows the result by itself."),
                _ => ("Still Extracting", "Sensible has not finished yet. Refresh asks again; the document is not sent a second time."),
            };
            let refresh = kit::refresh(view);
            return Page::new(title, kit::detail(&format!("### {title}\n\n{body}"), vec![], vec![open, refresh]));
        }
        let number = |name: &str| found[name].as_u64().map_or("?".to_owned(), |n| n.to_string());
        let title = match found["present"].as_u64() {
            None | Some(0) => "Extraction".to_owned(),
            Some(1) => "Extracted 1 Field".to_owned(),
            Some(n) => format!("Extracted {n} Fields"),
        };
        let data = text(found, "data");
        let note = if found["cut"] == true { "\n\nOnly the beginning is shown. Open the extraction in Sensible for the rest." } else { "" };
        let markdown = format!("### Fields Extracted: {} of {}{note}\n\n{}", number("present"), number("fields"), kit::fenced("json", data));
        let mut actions = vec![];
        if found["cut"] != true {
            actions.push(kit::copy(view, "Copy Extracted Data", data, "Copied to Clipboard"));
        }
        actions.push(open);
        let facts = vec![
            kit::fact("Document Type", text(found, "type")),
            kit::fact("Configuration Used", text(found, "configuration")),
            kit::linked("Extraction", "View on Sensible.so", &link),
            kit::fact("Errors", number("errors")),
            kit::fact("Validations", number("validations")),
        ];
        Page::new(title, kit::detail(&markdown, facts, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "submit" => self.submit(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = kit::secret(&payload["preferences"], "sensible_api_key", "Sensible API Key");
    kit::serve(&Sensible { key }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_read_with_care() {
        let full = json!({"type": "invoice", "configuration": "acme", "parsed_document": {"total": {"value": 5}}, "validation_summary": {"fields": 4, "fields_present": 3}, "errors": [], "validations": [{}, {}]});
        let one = result(&full);
        assert_eq!((&one["present"], &one["fields"], &one["validations"], &one["cut"]), (&json!(3), &json!(4), &json!(2), &json!(false)));
        assert!(text(&one, "data").contains("\"value\": 5"));
        assert_eq!(result(&json!("x"))["data"], "null");
        assert_eq!((size(5), size(2048), size(3 * 1024 * 1024)), ("5 bytes".into(), "2 KB".into(), "3.0 MB".into()));
    }
}
