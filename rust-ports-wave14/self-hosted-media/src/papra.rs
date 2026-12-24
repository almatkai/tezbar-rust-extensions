//! Papra: organizations with their documents and tags.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use reqwest::{
    multipart::{Form, Part},
    Method,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const NAME: &str = "Papra";
const PAGE: u64 = 100;
const FILE_LIMIT: u64 = 200 * 1024 * 1024;
/// The colors Papra itself offers.
const COLORS: [(&str, &str); 10] = [
    ("#D8FF75", "Lime"),
    ("#7FFF7A", "Green"),
    ("#7AFFCE", "Mint"),
    ("#7AD7FF", "Sky"),
    ("#7A7FFF", "Blue"),
    ("#CE7AFF", "Purple"),
    ("#FF7AD7", "Pink"),
    ("#FF7A7F", "Red"),
    ("#FFCE7A", "Orange"),
    ("#FFFFFF", "White"),
];

struct Server {
    web: String,
    api: String,
    token: String,
}

struct Papra {
    server: Result<Server, Fault>,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let web = kit::base_address(text(&payload["preferences"], "papra_url"), NAME)?;
        // The hosted service answers its interface under another name.
        let api = if web == "https://dashboard.papra.app" { "https://api.papra.app".to_owned() } else { web.clone() };
        Ok(Self { web, api, token: kit::credential(payload, "api_token", "API token", NAME)? })
    }

    fn ask(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}/api/organizations{path}", self.api)).allow_http().bearer(&self.token).header("Accept", "application/json")
    }

    async fn list(&self, path: &str, key: &str) -> Result<Vec<Value>, Fault> {
        kit::listed(&kit::json(self.ask(Method::GET, path), NAME, &[&self.token]).await?, key, NAME)
    }

    async fn send(&self, request: Request) -> Result<(), Fault> {
        kit::call(request, NAME, &[&self.token]).await.map(|_| ())
    }
}

fn organization(screen: &Value) -> String {
    kit::part(text(&screen["organization"], "id"))
}

fn slim(raw: &Value, keys: &[&str]) -> Option<Value> {
    let mut row: Value = keys.iter().map(|key| ((*key).to_owned(), raw[*key].clone())).collect();
    if raw["tags"].is_array() {
        row["tags"] = kit::array(&raw["tags"]).iter().take(20).map(|t| json!({"name": t["name"], "color": t["color"]})).collect();
    }
    (!text(&row, "id").is_empty()).then_some(row)
}

fn read_file(path: PathBuf) -> Result<(String, Vec<u8>), String> {
    let info = std::fs::metadata(&path).map_err(|_| "The file could not be read. Is it still there?")?;
    if !info.is_file() {
        return Err("Choose a file, not a folder.".into());
    }
    if info.len() > FILE_LIMIT {
        return Err("Files over 200 MB cannot be uploaded here.".into());
    }
    let bytes = std::fs::read(&path).map_err(|_| "The file could not be read.")?;
    Ok((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), bytes))
}

impl Papra {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    fn draw_organizations(&self, screen: &Value, view: &mut View) -> Page {
        let new = json!({"view": "new-organization"});
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    view.action("Documents", "push", json!({"view": "documents", "server": true, "organization": row})),
                    view.action("Tags", "push", json!({"view": "tags", "organization": row})),
                    kit::button(view, "Open in Papra", "web", json!({"organization": row["id"], "rest": ""}), "o"),
                    kit::button(view, "Create Organization", "push", new.clone(), "n"),
                    kit::danger(view, "Delete Organization", "delete-organization", row.clone()),
                    kit::refresh(view),
                ];
                Row { id: text(row, "id"), title: text(row, "name"), icon: kit::icon("Folder", "SecondaryText"), actions: ids, ..Row::default() }.build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("Create Organization", "push", new), kit::refresh(view)];
            rows.push(kit::nothing("No Organizations", "Papra keeps documents in organizations. Create your first one.", &ids));
        }
        Page::new("Organizations", kit::list(rows, json!({"searchBarPlaceholder": "Search organizations"})))
    }

    fn draw_documents(&self, screen: &Value, view: &mut View) -> Page {
        let owner = &screen["organization"];
        let import = json!({"view": "import", "organization": owner});
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    view.action("Show Details", "push", json!({"view": "document", "organization": owner, "id": row["id"], "name": row["name"]})),
                    kit::button(view, "Import Document", "push", import.clone(), "n"),
                    kit::button(view, "Open in Papra", "web", json!({"organization": owner["id"], "rest": format!("/documents/{}", kit::part(text(row, "id")))}), "o"),
                    kit::danger(view, "Delete Document", "delete-document", row.clone()),
                    kit::refresh(view),
                ];
                let mut accessories: Vec<Value> = kit::array(&row["tags"]).iter().map(|t| kit::tag(ui::clean_line(text(t, "name"), 60), text(t, "color"))).collect();
                accessories.push(kit::note(kit::stamp(text(row, "createdAt"))));
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: &row["originalSize"].as_f64().map(kit::size).unwrap_or_default(),
                    icon: kit::icon("Document", "SecondaryText"),
                    accessories,
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("Import Document", "push", import), kit::refresh(view)];
            let searched = !text(screen, "query").trim().is_empty();
            rows.push(kit::nothing(if searched { "Nothing Found" } else { "No Documents" }, "Import a file to keep it here.", &ids));
        }
        Page::new(format!("Documents of {}", text(owner, "name")), kit::paged(kit::list(rows, kit::server_search("Search documents")), screen))
    }

    fn draw_document(&self, screen: &Value, view: &mut View) -> Page {
        let document = &screen["document"];
        let content = text(document, "content");
        let link = json!({"organization": screen["organization"]["id"], "rest": format!("/documents/{}", kit::part(text(screen, "id")))});
        let open = view.action("Open in Papra", "web", link);
        let refresh = kit::refresh(view);
        let mut info = Row { id: "info", title: "Info", actions: vec![open.clone(), refresh.clone()], ..Row::default() }.build();
        let rows = [
            ("Name", kit::show(&document["name"])),
            ("Type", kit::show(&document["mimeType"])),
            ("Size", document["originalSize"].as_f64().map(kit::size).unwrap_or_default()),
            ("Added", kit::stamp(text(document, "createdAt"))),
            ("ID", kit::show(&document["id"])),
        ];
        kit::aside(&mut info, "", &rows);
        let mut actions = vec![open, refresh];
        let shown = if content.trim().is_empty() {
            "Papra found no text in this document.".to_owned()
        } else {
            actions.insert(0, kit::copy(view, "Copy Text", content, "Text copied"));
            let cut = ui::bounded(content, 100_000);
            let more = if cut.len() < content.len() && content.len() > 100_000 { "\n\nOnly the first part is shown." } else { "" };
            format!("{}{more}", ui::escape_markdown(&cut).replace('\n', "  \n"))
        };
        let mut body = Row { id: "content", title: "Text", actions, ..Row::default() }.build();
        kit::aside(&mut body, &shown, &[]);
        Page::new(text(screen, "name"), kit::list(vec![info, body], json!({"isShowingDetail": true})))
    }

    fn draw_tags(&self, screen: &Value, view: &mut View) -> Page {
        let owner = &screen["organization"];
        let new = json!({"view": "new-tag", "organization": owner});
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    view.action("Open in Papra", "web", json!({"organization": owner["id"], "rest": "/tags"})),
                    kit::button(view, "Create Tag", "push", new.clone(), "n"),
                    kit::danger(view, "Delete Tag", "delete-tag", row.clone()),
                    kit::refresh(view),
                ];
                let documents = row["documentsCount"].as_u64().map(|n| kit::count(n, "document")).unwrap_or_default();
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: text(row, "description"),
                    icon: kit::icon("Circle", text(row, "color")),
                    accessories: vec![kit::note(documents), kit::note(kit::stamp(text(row, "createdAt")))],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("Create Tag", "push", new), kit::refresh(view)];
            rows.push(kit::nothing("No Tags", "Tags group the documents of an organization.", &ids));
        }
        Page::new(format!("Tags of {}", text(owner, "name")), kit::list(rows, json!({"searchBarPlaceholder": "Search tags"})))
    }
}

impl App for Papra {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "organizations"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        let owner = organization(screen);
        match text(screen, "view") {
            "organizations" => {
                let rows = server.list("", "organizations").await?;
                screen["rows"] = rows.iter().filter_map(|raw| slim(raw, &["id", "name"])).collect();
            }
            "documents" => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(0) + 1 } else { 0 };
                let mut path = format!("/{owner}/documents?pageIndex={page}&pageSize={PAGE}");
                let query = text(screen, "query").trim();
                if !query.is_empty() {
                    path.push_str(&format!("&searchQuery={}", kit::part(query)));
                }
                let raw = server.list(&path, "documents").await?;
                screen["page"] = json!(page);
                screen["more"] = json!(raw.len() as u64 >= PAGE);
                kit::collect(screen, raw.iter().filter_map(|d| slim(d, &["id", "name", "originalSize", "createdAt"])).collect());
            }
            "document" => {
                let path = format!("/{owner}/documents/{}", kit::part(text(screen, "id")));
                let reply = kit::json(server.ask(Method::GET, &path), NAME, &[&server.token]).await?;
                screen["document"] = slim(&reply["document"], &["id", "name", "mimeType", "originalSize", "createdAt", "content"]).ok_or_else(|| kit::unreadable(NAME))?;
            }
            "tags" => {
                let rows = server.list(&format!("/{owner}/tags"), "tags").await?;
                screen["rows"] = rows.iter().filter_map(|raw| slim(raw, &["id", "name", "color", "description", "documentsCount", "createdAt"])).collect();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "documents" => self.draw_documents(screen, view),
            "document" => self.draw_document(screen, view),
            "tags" => self.draw_tags(screen, view),
            "new-organization" => {
                let submit = view.submit("Create Organization", "create-organization", Value::Null);
                let fields = vec![
                    kit::describe("", "Keep separate things apart, for example home and work."),
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Home"})),
                ];
                Page::new("Create Organization", kit::form(fields, vec![submit]))
            }
            "new-tag" => {
                let submit = view.submit("Create Tag", "create-tag", Value::Null);
                let options: Vec<Value> = COLORS.iter().map(|(value, title)| json!([value, title])).collect();
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Invoices"})),
                    kit::field("Dropdown", "color", "Color", screen, json!(COLORS[0].0), json!({"options": options})),
                    kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Optional"})),
                ];
                Page::new("Create Tag", kit::form(fields, vec![submit]))
            }
            "import" => {
                let submit = view.submit("Upload Document", "import", Value::Null);
                let props = json!({"allowMultipleSelection": false, "canChooseDirectories": false});
                Page::new("Import Document", kit::form(vec![kit::field("FilePicker", "files", "File", screen, json!([]), props)], vec![submit]))
            }
            _ => self.draw_organizations(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        let owner = organization(screen);
        let name = kit::given(payload, "name");
        if verb.starts_with("create") {
            if name.is_empty() {
                return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
            }
            kit::typed(screen, payload);
        }
        match verb {
            "web" => {
                ui::open_url(ctx, &format!("{}/organizations/{}{}", server.web, kit::part(text(&data, "organization")), text(&data, "rest"))).await?;
                Ok(After::Stay)
            }
            "create-organization" => {
                server.send(server.ask(Method::POST, "").body(Body::Json(json!({"name": name})))).await?;
                Ok(After::Done("Organization Created".into(), name))
            }
            "create-tag" => {
                let color = kit::given(payload, "color");
                let color = COLORS.iter().map(|(value, _)| *value).find(|value| *value == color).unwrap_or(COLORS[0].0);
                let body = json!({"name": name, "color": color, "description": kit::given(payload, "description")});
                server.send(server.ask(Method::POST, &format!("/{owner}/tags")).body(Body::Json(body))).await?;
                Ok(After::Done("Tag Created".into(), name))
            }
            "import" => {
                let Some(path) = kit::picked(payload, "files").into_iter().next() else {
                    return Err(kit::invalid(screen, payload, &[("files", "Choose a file".into())]));
                };
                kit::typed(screen, payload);
                let (name, bytes) = kit::blocking(move || read_file(path.into())).await?;
                let form = Form::new().part("file", Part::bytes(bytes).file_name(name.clone()));
                server.send(server.ask(Method::POST, &format!("/{owner}/documents")).body(Body::Multipart(form)).timeout(280)).await?;
                Ok(After::Done("Document Uploaded".into(), name))
            }
            "delete-organization" | "delete-document" | "delete-tag" => {
                let id = kit::part(text(&data, "id"));
                let (kind, message, path) = match verb {
                    "delete-organization" => ("Organization", "Papra deletes it with all its documents after 30 days. Until then you can restore it on the Papra website.", format!("/{id}")),
                    "delete-document" => ("Document", "Papra moves it to the trash of the organization.", format!("/{owner}/documents/{id}")),
                    _ => ("Tag", "It is removed from every document. The documents stay.", format!("/{owner}/tags/{id}")),
                };
                let name = text(&data, "name");
                if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), message, &format!("Delete {kind}")).await? {
                    return Ok(After::Stay);
                }
                server.send(server.ask(Method::DELETE, &path)).await?;
                Ok(After::Changed(format!("{kind} Deleted"), name.into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Papra { server: Server::new(payload) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hosted_service_has_a_second_address() {
        let server = |url: &str| Server::new(&json!({"preferences": {"papra_url": url, "api_token": "t"}})).map(|s| (s.web, s.api)).ok();
        assert_eq!(server("https://dashboard.papra.app/"), Some(("https://dashboard.papra.app".into(), "https://api.papra.app".into())));
        assert_eq!(server("http://nas:1221/papra/"), Some(("http://nas:1221/papra".into(), "http://nas:1221/papra".into())));
    }

    #[test]
    fn a_folder_or_a_missing_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_file(dir.path().into()).unwrap_err().contains("not a folder"));
        assert!(read_file(dir.path().join("none")).is_err());
        std::fs::write(dir.path().join("Счёт.pdf"), b"x").unwrap();
        assert_eq!(read_file(dir.path().join("Счёт.pdf")), Ok(("Счёт.pdf".into(), b"x".to_vec())));
    }

    #[test]
    fn rows_without_an_id_are_left_out() {
        assert!(slim(&json!({"name": "x"}), &["id", "name"]).is_none());
        let row = slim(&json!({"id": "1", "tags": [{"name": "a", "color": "#fff", "more": 1}]}), &["id"]).unwrap();
        assert_eq!(row, json!({"id": "1", "tags": [{"name": "a", "color": "#fff"}]}));
    }
}
