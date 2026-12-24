//! Subnoto: workspaces, envelopes and uploads for electronic signature.
use crate::{kit::{self, array, number, Fault, After, App, Page, Row, View}, tunnel::Keys};
use chrono::DateTime;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

const SITE: &str = "https://app.subnoto.com/envelopes";
const KINDS: [&str; 5] = ["pdf", "doc", "docx", "odt", "rtf"];
const LARGEST: u64 = 50 * 1024 * 1024;
const PAGE: usize = 50;

struct Subnoto<'a> {
    command: &'a str,
    access: &'a str,
    secret: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let set = &payload["preferences"];
    let app = Subnoto { command, access: text(set, "apiAccessKey"), secret: text(set, "apiSecretKey") };
    kit::serve(&app, ctx, op, payload, state).await
}

/// Seconds or milliseconds.
fn time(raw: &Value) -> String {
    let millis = number(raw).filter(|n| *n > 0.0).map(|n| if n < 1e12 { n * 1000.0 } else { n });
    millis.and_then(|n| DateTime::from_timestamp_millis(n as i64)).map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn status_color(status: &str) -> &'static str {
    match status {
        "complete" => "green",
        "signing" | "approving" => "blue",
        "declined" | "canceled" => "red",
        "expired" => "orange",
        _ => "secondaryText",
    }
}

fn envelope_link(workspace: &str, envelope: &str) -> String {
    format!("{SITE}/{}/{}/edit", kit::enc(workspace), kit::enc(envelope))
}

/// Checks the chosen document before anything is sent.
fn check(path: &Path) -> Result<Vec<u8>, String> {
    let kind = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    if !KINDS.contains(&kind.as_str()) {
        return Err("Choose a PDF, Word, ODT or RTF document.".into());
    }
    let about = std::fs::metadata(path).map_err(|_| "This file cannot be read.")?;
    if !about.is_file() || about.len() == 0 {
        return Err("This file is empty or not a document.".into());
    }
    if about.len() > LARGEST {
        return Err("This file is larger than 50 MB.".into());
    }
    std::fs::read(path).map_err(|_| "This file cannot be read.".into())
}

fn multipart(boundary: &str, fields: &[(&str, &str)], document: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(document.len() + 1000);
    for (name, value) in fields {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    // The service looks into the file itself; its own client uses this name for every kind.
    out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"document.pdf\"\r\nContent-Type: application/pdf\r\n\r\n").as_bytes());
    out.extend_from_slice(document);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

impl Subnoto<'_> {
    async fn ask(&self, path: &str, body: Value) -> Result<Value, Fault> {
        Keys::new(self.access, self.secret)?.post(path, body.to_string().as_bytes(), None, false).await
    }

    async fn workspaces(&self) -> Result<Value, Fault> {
        Ok(self.ask("/public/workspace/list", json!({})).await?["workspaces"].clone())
    }

    async fn upload(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let chosen = form["file"][0].as_str().or(form["file"].as_str()).unwrap_or_default().to_owned();
        let workspace = kit::given(payload, "workspace").to_owned();
        if workspace.is_empty() {
            return Err(kit::invalid(screen, payload, &[("workspace", "Choose a workspace.".into())]));
        }
        if chosen.is_empty() {
            return Err(kit::invalid(screen, payload, &[("file", "Choose a document.".into())]));
        }
        let path = PathBuf::from(&chosen);
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let title = Some(kit::given(payload, "title")).filter(|s| !s.is_empty()).map_or(name, str::to_owned);
        let title = ui::clean_line(&title, 250);
        let read = tokio::task::spawn_blocking(move || check(&path)).await.map_err(|_| "The file could not be read")?;
        let document = match read {
            Ok(document) => document,
            Err(problem) => return Err(kit::invalid(screen, payload, &[("file", problem)])),
        };
        kit::typed(screen, payload);
        kit::remember(ctx, "upload-workspace", &json!(workspace)).await?;
        let boundary = format!("----TezbarForm{}", kit::unique()?);
        let body = multipart(&boundary, &[("workspaceUuid", &workspace), ("envelopeTitle", &title)], &document);
        let mime = format!("multipart/form-data; boundary={boundary}");
        let reply = Keys::new(self.access, self.secret)?.post("/public/envelope/create-from-file", &body, Some(&mime), true).await?;
        let envelope = text(&reply, "envelopeUuid");
        if envelope.is_empty() {
            return Err(Fault::titled("Unexpected Answer", "Subnoto did not name the new envelope. Look in Subnoto before trying again."));
        }
        let link = envelope_link(&workspace, envelope);
        // A form that stays open would invite a second upload.
        *screen = json!({"kind": "uploaded", "title": title, "id": envelope, "link": link});
        let opened = ui::open_url(ctx, &link).await.is_ok();
        Ok(After::Said("Document Uploaded".into(), if opened { "Opened in the browser" } else { "Open it from here" }.into()))
    }
}

impl App for Subnoto<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": match self.command { "upload-document" => "upload", "list-workspaces" => "workspaces", _ => "envelopes" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "uploaded" => {}
            "workspaces" => screen["rows"] = self.workspaces().await?,
            "upload" => {
                screen["workspaces"] = self.workspaces().await?;
                screen["last"] = kit::recall(ctx, "upload-workspace").await;
            }
            _ => {
                let more = screen["appending"] == true;
                if !more {
                    if screen["workspace"].is_string() {
                        kit::remember(ctx, "envelopes-workspace", &screen["workspace"]).await?;
                    } else {
                        screen["workspace"] = json!(kit::recall(ctx, "envelopes-workspace").await.as_str().unwrap_or("all"));
                    }
                    screen["workspaces"] = self.workspaces().await?;
                    let known = array(&screen["workspaces"]).iter().any(|w| w["uuid"] == screen["workspace"]);
                    if !known {
                        screen["workspace"] = json!("all");
                    }
                }
                let page = if more { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
                let mut body = json!({"page": page});
                if screen["workspace"] != "all" {
                    body["workspaceUuid"] = screen["workspace"].clone();
                }
                let Value::Array(rows) = self.ask("/public/envelope/list", body).await?["envelopes"].clone() else {
                    return Err(Fault::titled("Unexpected Answer", "Subnoto did not answer with a list. Try again later."));
                };
                screen["page"] = json!(page);
                screen["more"] = json!(rows.len() == PAGE);
                kit::collect(screen, rows);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        let workspaces = array(&screen["workspaces"]);
        match text(screen, "kind") {
            "uploaded" => {
                let title = text(screen, "title");
                let actions = vec![
                    view.action("Open in Subnoto", "open", text(screen, "link")),
                    view.action("Upload Another Document", "again", Value::Null),
                    kit::copy(view, "Copy Envelope UUID", text(screen, "id"), "Copied Envelope UUID"),
                ];
                let markdown = format!("# Document Uploaded\n\n**{}** is a draft in Subnoto. Add the people who should sign it there.", ui::escape_markdown(title));
                Page::new("Document Uploaded", kit::detail(&markdown, &[("Envelope", text(screen, "id").to_owned())], actions))
            }
            "upload" => {
                if workspaces.is_empty() {
                    let actions = vec![kit::refresh(view), view.action("Open Subnoto", "open", "https://app.subnoto.com")];
                    return Page::new("Upload Document", kit::detail("# No Workspaces\n\nCreate a workspace in Subnoto first.", &[], actions));
                }
                let options: Vec<Value> = workspaces.iter().map(|w| json!([w["uuid"], ui::clean_line(text(w, "name"), 200)])).collect();
                let last = workspaces.iter().find(|w| w["uuid"] == screen["last"]).unwrap_or(&workspaces[0]);
                let fields = vec![
                    kit::field("Dropdown", "workspace", "Workspace", screen, last["uuid"].clone(), json!({"options": options})),
                    kit::field("FilePicker", "file", "Document", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true})),
                    kit::describe("", "PDF, DOC, DOCX, ODT or RTF, up to 50 MB."),
                    kit::field("TextField", "title", "Envelope Title", screen, json!(""), json!({"placeholder": "Left empty, the file name is used"})),
                    kit::describe("Privacy", "The document is encrypted on its way to Subnoto. Unlike Subnoto's own app, this extension does not check the proof that the server runs in a secure enclave."),
                ];
                Page::new("Upload Document", kit::form(fields, vec![view.submit("Upload Document", "upload", Value::Null), kit::refresh(view)]))
            }
            "workspaces" => {
                let again = kit::refresh(view);
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|workspace| {
                        let uuid = text(workspace, "uuid");
                        let members = workspace["membersCount"].as_u64().unwrap_or(0);
                        let actions = vec![view.action("Open in Subnoto", "open", format!("{SITE}/{}/all", kit::enc(uuid))), kit::copy(view, "Copy Workspace UUID", uuid, "Copied Workspace UUID"), again.clone()];
                        let subtitle = if members == 1 { "1 member".to_owned() } else { format!("{members} members") };
                        Row { id: uuid, title: text(workspace, "name"), subtitle: &subtitle, icon: kit::icon("Folder", "blue"), accessories: vec![kit::note(uuid)], actions, ..Row::default() }.build()
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("List.EmptyView", "No Workspaces", "Create a workspace in Subnoto first.", &[again]));
                }
                Page::new("Workspaces", kit::list(items, json!({"searchBarPlaceholder": "Search workspaces"})))
            }
            _ => {
                let again = kit::refresh(view);
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|envelope| {
                        let (uuid, status) = (text(envelope, "uuid"), text(envelope, "status"));
                        let actions = vec![view.action("Open in Subnoto", "open", envelope_link(text(envelope, "workspaceUuid"), uuid)), kit::copy(view, "Copy Envelope UUID", uuid, "Copied Envelope UUID"), again.clone()];
                        let count = |name: &str| envelope["metrics"][name].as_u64().unwrap_or(0);
                        let signed = format!("{}/{} signatures", count("signatureCount"), count("signatureRequiredCount"));
                        let mut keywords: Vec<String> = array(&envelope["tags"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
                        keywords.push(status.to_owned());
                        let accessories = vec![kit::tag(kit::title_case(status), status_color(status)), kit::note(signed), kit::date(&time(&envelope["updateDate"]))];
                        Row { id: uuid, title: text(envelope, "title"), icon: kit::icon("Document", "blue"), accessories, keywords, actions, ..Row::default() }.build()
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("List.EmptyView", "No Envelopes", "There are no envelopes here yet.", &[again]));
                }
                let mut options = vec![("all", "All Workspaces")];
                options.extend(workspaces.iter().map(|w| (text(w, "uuid"), text(w, "name"))).filter(|(uuid, _)| !uuid.is_empty()).take(200));
                let filter = kit::choice(view, "Workspace", "workspace", text(screen, "workspace"), true, &options);
                Page::new("Envelopes", kit::list(items, json!({"searchBarPlaceholder": "Search envelopes", "searchBarAccessory": filter})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "upload" => self.upload(ctx, payload, screen).await,
            "again" => {
                *screen = json!({"kind": "upload"});
                Ok(After::Reload)
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_seconds_and_milliseconds() {
        assert_eq!(time(&json!(1_700_000_000)), time(&json!(1_700_000_000_000_i64)));
        assert_eq!(time(&Value::Null), "");
    }

    #[test]
    fn documents_are_checked() {
        let folder = tempfile::tempdir().expect("a folder");
        let file = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).expect("a file");
            path
        };
        assert_eq!(check(&file("договор.PDF", b"%PDF")), Ok(b"%PDF".to_vec()));
        assert!(check(&file("empty.pdf", b"")).is_err_and(|e| e.contains("empty")));
        assert!(check(&file("app.txt", b"x")).is_err_and(|e| e.contains("Choose")));
        assert!(check(&folder.path().join("missing.pdf")).is_err_and(|e| e.contains("read")));
    }

    #[test]
    fn the_form_body_is_well_formed() {
        let body = multipart("B", &[("envelopeTitle", "Договор \u{1F600}")], b"%PDF\r\n");
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("--B\r\nContent-Disposition: form-data; name=\"envelopeTitle\"\r\n\r\nДоговор \u{1F600}\r\n--B\r\n"));
        assert!(text.ends_with("\r\n\r\n%PDF\r\n\r\n--B--\r\n"));
    }
}
