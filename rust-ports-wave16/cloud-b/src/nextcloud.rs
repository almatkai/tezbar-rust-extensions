//! Nextcloud: files, favorites, activity, Deck boards and notes of a server of its own.
use crate::kit::{self, array, copy, icon, note, refresh, show, stamp, tag, text, After, Api, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const FILES: &str = "/remote.php/dav/files/";
const ACTIVITY: &str = "/ocs/v2.php/apps/activity/api/v2/activity";
const PROPS: &str = "<d:prop><oc:fileid/><d:displayname/><d:getcontenttype/><oc:size/></d:prop>";

struct Nextcloud {
    command: String,
    preferences: Value,
}

struct Server {
    api: Api,
    user: String,
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // XML knows no other control characters.
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn search_body(owner: &str, scope: &str, query: &str) -> String {
    let folder = escape_xml(&format!("/files/{owner}/{}", scope.trim().trim_matches('/')));
    let wanted = escape_xml(&query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><d:searchrequest xmlns:d=\"DAV:\" xmlns:oc=\"http://owncloud.org/ns\"><d:basicsearch>\
         <d:select>{PROPS}</d:select>\
         <d:from><d:scope><d:href>{folder}</d:href><d:depth>infinity</d:depth></d:scope></d:from>\
         <d:where><d:like><d:prop><d:displayname/></d:prop><d:literal>%{wanted}%</d:literal></d:like></d:where>\
         <d:orderby/></d:basicsearch></d:searchrequest>"
    )
}

fn favorites_body() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><oc:filter-files xmlns:d=\"DAV:\" xmlns:oc=\"http://owncloud.org/ns\">\
         {PROPS}<oc:filter-rules><oc:favorite>1</oc:favorite></oc:filter-rules></oc:filter-files>"
    )
}

/// Undoes percent encoding. What is no valid code stays as it is.
fn decode(raw: &str) -> String {
    let (bytes, mut out, mut at) = (raw.as_bytes(), vec![], 0);
    let digit = |place: usize| bytes.get(place).and_then(|b| char::from(*b).to_digit(16)).and_then(|d| u8::try_from(d).ok());
    while let Some(byte) = bytes.get(at) {
        match (byte, digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push(high * 16 + low);
                at += 3;
            }
            _ => {
                out.push(*byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The place of a file below the folder of its owner, such as `/Documents/a.txt`.
fn place(href: &str) -> Option<String> {
    let (_, rest) = href.split_once(FILES)?;
    let (_, path) = rest.split_once('/')?;
    let path = path.trim_matches('/');
    (!path.is_empty()).then(|| format!("/{}", decode(path)))
}

/// The files of a WebDAV answer.
fn files(xml: &str) -> Option<Vec<Value>> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "multistatus" {
        return None;
    }
    let mut found = vec![];
    for response in root.children().filter(|n| n.tag_name().name() == "response") {
        let inner = |node: roxmltree::Node, name: &str| {
            node.descendants().find(|n| n.tag_name().name() == name).and_then(|n| n.text()).unwrap_or_default().trim().to_owned()
        };
        let Some(path) = place(&inner(response, "href")) else { continue };
        let good = response
            .children()
            .filter(|n| n.tag_name().name() == "propstat")
            .find(|n| inner(*n, "status").split_whitespace().nth(1) == Some("200"));
        let get = |name: &str| good.map(|n| inner(n, name)).unwrap_or_default();
        found.push(json!({"path": path, "id": get("fileid"), "type": get("getcontenttype"), "size": get("size").parse::<f64>().ok()}));
    }
    Some(found)
}

/// The words of a WebDAV error.
fn error_message(xml: &str) -> String {
    let document = roxmltree::Document::parse(xml).ok();
    let said = document.as_ref().and_then(|d| d.descendants().find(|n| n.tag_name().name() == "message")).and_then(|n| n.text());
    ui::clean_line(said.unwrap_or_default(), 500)
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(pair) => pair,
        None => ("/", path),
    }
}

fn file_icon(kind: &str) -> Value {
    let (group, name) = match kind.split_once('/') {
        None => return icon("folder", "blue"),
        Some(pair) => pair,
    };
    icon(
        match (group, name) {
            ("image", _) => "image",
            ("video", _) => "video",
            ("audio", _) => "music",
            ("text", _) | (_, "pdf") => "text-document",
            _ => "document",
        },
        "secondarytext",
    )
}

fn activity_icon(kind: &str) -> Value {
    let (name, color) = match kind {
        "file_changed" => ("arrow-clockwise", "blue"),
        "file_created" => ("plus", "green"),
        "file_deleted" => ("trash", "red"),
        "calendar_todo" => ("checkmark", "secondarytext"),
        "calendar_event" => ("calendar", "secondarytext"),
        "security" => ("binoculars", "yellow"),
        "card" => ("person", "secondarytext"),
        "deck" | "deck_card_description" => ("list", "secondarytext"),
        "public_links" | "shared" => ("link", "secondarytext"),
        "group_settings" => ("two-people", "secondarytext"),
        _ => ("circle", "secondarytext"),
    };
    icon(name, color)
}

/// The query of the address of the next page. The place itself is known.
fn next_query(header: Option<&str>) -> Option<String> {
    let address = kit::next_link(header?)?;
    url::Url::parse(&address).ok()?.query().map(str::to_owned)
}

fn board(raw: &Value) -> Value {
    json!({"id": raw["id"], "title": raw["title"], "owner": raw["owner"]["displayname"], "archived": raw["archived"]})
}

fn card(raw: &Value, stack: &str) -> Value {
    let labels: Vec<String> = array(&raw["labels"]).iter().map(|l| show(&l["title"])).filter(|l| !l.is_empty()).collect();
    json!({
        "id": raw["id"], "title": raw["title"], "description": ui::clean_line(text(raw, "description"), 300), "stack": stack,
        "labels": labels.join(", "), "due": raw["duedate"], "late": raw["overdue"].as_i64().is_some_and(|n| n > 0),
    })
}

impl Nextcloud {
    /// Where the server is. `https://` is assumed without a scheme.
    fn base(&self) -> Result<String, Fault> {
        let raw = text(&self.preferences, "hostname").trim();
        let full = if raw.is_empty() || raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
        kit::server(&json!({"hostname": full}), "hostname", "Nextcloud address")
    }

    fn server(&self) -> Result<Server, Fault> {
        let base = self.base()?;
        let (user, password) = (text(&self.preferences, "username").trim(), text(&self.preferences, "password").trim());
        if user.is_empty() || password.is_empty() {
            let message = "Enter your user name and an app password in the extension settings. Nextcloud makes app passwords under Settings, Security.";
            return Err(Fault::setup("Nextcloud Sign-in Needed", message, None));
        }
        let pair = STANDARD.encode(format!("{user}:{password}"));
        let api = Api::at(base).signed("Authorization", "Basic ", &pair).hiding(password).with("OCS-APIRequest", "true");
        Ok(Server { api, user: user.to_owned() })
    }

    async fn dav(&self, server: &Server, method: &'static str, path: &str, body: String) -> Result<Vec<Value>, Fault> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| "This request cannot be sent")?;
        let ask = || {
            let body = Body::Bytes(body.clone().into_bytes(), "text/xml; charset=utf-8".into());
            server.api.request(method.clone(), path).body(body)
        };
        let reply = kit::read(ask).await?;
        let said = if reply.ok() { String::new() } else { server.api.censored(&error_message(&reply.text())) };
        if matches!(reply.status, 400 | 404) && !said.is_empty() {
            return Err(Fault::setup("Nextcloud Could Not Search", format!("{said}. Check the user name, the files owner and the search scope in the extension settings."), None));
        }
        let reply = server.api.accepted(reply)?;
        files(&reply.text()).ok_or_else(|| Fault::setup("Unexpected Answer", "This does not look like a Nextcloud server. Check the address in the extension settings.", None))
    }

    async fn load_activity(server: &Server, screen: &mut Value) -> Result<(), Fault> {
        let appending = screen["appending"] == true;
        let query = if appending { text(screen, "next") } else { "limit=200" };
        let path = format!("{ACTIVITY}?{query}{}", if query.contains("format=json") { "" } else { "&format=json" });
        let reply = kit::read(|| server.api.request(Method::GET, &path)).await?;
        // 304 and 204 say that there is nothing to tell.
        let (mut new, mut next) = (vec![], None);
        if !matches!(reply.status, 204 | 304) {
            let reply = server.api.accepted(reply)?;
            next = next_query(reply.header("link")).filter(|n| n != query);
            let body = server.api.json(&reply)?;
            if body["ocs"]["meta"]["status"] == "failure" {
                return Err(server.api.censored(&show(&body["ocs"]["meta"]["message"])).into());
            }
            let list = body["ocs"]["data"].as_array().ok_or("Nextcloud answered without a list of activities")?;
            new = list
                .iter()
                .map(|a| json!({"id": a["activity_id"], "subject": a["subject"], "kind": a["object_type"], "type": a["type"], "link": a["link"], "when": a["datetime"], "name": a["object_name"]}))
                .collect();
        }
        (screen["more"], screen["next"]) = (json!(next.is_some() && !new.is_empty()), json!(next));
        kit::keep(screen, new);
        Ok(())
    }

    fn draw_files(&self, screen: &Value, view: &mut View) -> Page {
        let (again, searching) = (refresh(view), self.command == "search");
        let query = text(screen, "query");
        let window = kit::window(screen, array(&screen["rows"]), |f| if searching { query.to_owned() } else { text(f, "path").to_owned() });
        let mut rows = vec![];
        for file in &window.rows {
            let (path, id, kind) = (text(file, "path"), text(file, "id"), text(file, "type"));
            let (folder, name) = split(path);
            let base = text(screen, "base");
            let url = if kind.is_empty() || id.is_empty() {
                let shown = if kind.is_empty() { path } else { folder };
                format!("{base}/index.php/apps/files/?dir={}&view=files", enc(shown))
            } else {
                format!("{base}/index.php/apps/files/files/{}?dir={}&editing=false&openfile=true", enc(id), enc(folder))
            };
            let actions = vec![view.action("Open in Browser", "open", url.as_str()), copy(view, "Copy Address", &url, "Address copied"), copy(view, "Copy Path", path, "Path copied"), again.clone()];
            let accessories = vec![note(file["size"].as_f64().map(kit::size).unwrap_or_default())];
            rows.push(Row { id: path, title: name, subtitle: folder, icon: file_icon(kind), accessories, actions, ..Row::default() }.build());
        }
        let count = rows.len();
        let children = if count > 0 {
            vec![kit::section(if searching { "Results" } else { "Favorites" }, count, rows)]
        } else if searching && query.trim().is_empty() {
            vec![ui::empty("List.EmptyView", "Search Your Files", "Type a part of a file name.", &[again])]
        } else {
            vec![window.nothing("No Favorites", "Files that you mark with a star in Nextcloud appear here.", &[again])]
        };
        let (title, hint) = if searching { ("Search Files", "File name") } else { ("Favorites", "Search favorites") };
        Page::new(title, window.list(hint, children, json!({})))
    }

    fn draw_activity(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |a| ["subject", "name"].map(|f| text(a, f)).join(" "));
        let mut rows = vec![];
        for entry in &window.rows {
            let (link, id) = (text(entry, "link"), kit::id(&entry["id"]));
            let mut actions = vec![];
            if !link.is_empty() {
                actions.push(view.action("Open in Browser", "open", link));
                actions.push(copy(view, "Copy Address", link, "Address copied"));
            }
            actions.push(again.clone());
            let accessories = vec![note(stamp(text(entry, "when")))];
            rows.push(Row { id: &id, title: text(entry, "subject"), subtitle: text(entry, "name"), icon: activity_icon(text(entry, "type")), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Activity", "Changes in your Nextcloud appear here.", &[again]));
        }
        Page::new("Activity", window.list("Search activity", rows, json!({})))
    }

    fn draw_boards(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |b| text(b, "title").to_owned());
        let mut rows = vec![];
        for board in &window.rows {
            let id = kit::id(&board["id"]);
            let url = format!("{}/index.php/apps/deck/#/board/{}", text(screen, "base"), enc(&id));
            let actions = vec![view.action("Show Tasks", "push", json!({"name": "stacks", "board": board})), view.action("Open in Browser", "open", url), again.clone()];
            let accessories = vec![note(if board["archived"] == true { "Archived" } else { "" }), note(show(&board["owner"]))];
            rows.push(Row { id: &id, title: text(board, "title"), icon: icon("list", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Boards", "Boards of the Deck app appear here.", &[again]));
        }
        Page::new("Deck", window.list("Search boards", rows, json!({})))
    }

    fn draw_cards(screen: &Value, view: &mut View) -> Page {
        let (again, board) = (refresh(view), &screen["board"]);
        let window = kit::window(screen, array(&screen["rows"]), |c| ["title", "description", "stack", "labels"].map(|f| text(c, f)).join(" "));
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for card in &window.rows {
            let id = kit::id(&card["id"]);
            let url = format!("{}/index.php/apps/deck/#/board/{}/card/{}", text(screen, "base"), enc(&kit::id(&board["id"])), enc(&id));
            let actions = vec![view.action("Open in Browser", "open", url.as_str()), copy(view, "Copy Address", &url, "Address copied"), again.clone()];
            let due = stamp(text(card, "due"));
            let accessories = vec![note(show(&card["labels"])), if card["late"] == true { tag(due, "red") } else { note(due) }];
            let row = Row { id: &id, title: text(card, "title"), subtitle: text(card, "description"), icon: icon("circle", "secondarytext"), accessories, actions, ..Row::default() }.build();
            match sections.last_mut().filter(|(name, _)| *name == text(card, "stack")) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((text(card, "stack"), vec![row])),
            }
        }
        let mut children: Vec<Value> = sections.into_iter().map(|(name, rows)| kit::section(name, rows.len(), rows)).collect();
        if children.is_empty() {
            children.push(window.nothing("No Tasks", "This board has no open tasks.", &[again]));
        }
        Page::new(show(&board["title"]), window.list("Search tasks", children, json!({})))
    }

    fn draw_notes(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |n| ["title", "category"].map(|f| text(n, f)).join(" "));
        let mut rows = vec![];
        for entry in &window.rows {
            let id = kit::id(&entry["id"]);
            let url = format!("{}/index.php/apps/notes/note/{}", text(screen, "base"), enc(&id));
            let actions = vec![view.action("Show Note", "push", json!({"name": "note", "id": id, "title": entry["title"]})), view.action("Open in Browser", "open", url), again.clone()];
            let changed = entry["modified"].as_i64().and_then(|s| chrono::DateTime::from_timestamp(s, 0)).map(|t| stamp(&t.to_rfc3339()));
            let accessories = vec![note(if entry["favorite"] == true { "Favorite" } else { "" }), note(changed.unwrap_or_default())];
            rows.push(Row { id: &id, title: text(entry, "title"), subtitle: text(entry, "category"), icon: icon("document", "yellow"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Notes", "Notes of the Notes app appear here.", &[again]));
        }
        Page::new("Notes", window.list("Search notes", rows, json!({})))
    }

    fn draw_note(screen: &Value, view: &mut View) -> Page {
        let content = text(screen, "content");
        let url = format!("{}/index.php/apps/notes/note/{}", text(screen, "base"), enc(text(screen, "id")));
        let actions = vec![view.action("Open in Browser", "open", url), copy(view, "Copy Note", content, "Note copied"), refresh(view)];
        let markdown = if content.trim().is_empty() { "This note is empty." } else { content };
        Page::new(show(&screen["title"]), kit::detail(markdown, &[], actions))
    }
}

impl App for Nextcloud {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "name") == "search"
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        let Server { api, user } = &server;
        screen["base"] = json!(api.base);
        let list = |body: Value| match body {
            Value::Array(rows) => Ok(rows),
            _ => Err(Fault::from("Nextcloud answered without a list")),
        };
        let rows = match text(screen, "name") {
            "search" => {
                let query = text(screen, "query").trim();
                if query.is_empty() {
                    vec![]
                } else {
                    let owner = Some(text(&self.preferences, "files_owner").trim()).filter(|o| !o.is_empty()).unwrap_or(user);
                    self.dav(&server, "SEARCH", "/remote.php/dav/", search_body(owner, text(&self.preferences, "scope"), query)).await?
                }
            }
            "favorites" => self.dav(&server, "REPORT", &format!("{FILES}{}", kit::part(user)?), favorites_body()).await?,
            "activity" => return Self::load_activity(&server, screen).await,
            "deck" => {
                let boards = list(api.get("/index.php/apps/deck/api/v1.1/boards").await?)?;
                boards.iter().filter(|b| b["deletedAt"].as_i64().unwrap_or(0) == 0).map(board).collect()
            }
            "stacks" => {
                let id = kit::part(&kit::id(&screen["board"]["id"]))?;
                let stacks = list(api.get(&format!("/index.php/apps/deck/api/v1.1/boards/{id}/stacks")).await?)?;
                stacks.iter().flat_map(|s| array(&s["cards"]).iter().map(|c| card(c, text(s, "title")))).collect()
            }
            "note" => {
                let body = api.get(&format!("/index.php/apps/notes/api/v1/notes/{}", kit::part(text(screen, "id"))?)).await?;
                screen["content"] = json!(body["content"].as_str().ok_or("Nextcloud answered without a note")?);
                return Ok(());
            }
            _ => list(api.get("/index.php/apps/notes/api/v1/notes?exclude=content").await?)?,
        };
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "activity" => Self::draw_activity(screen, view),
            "deck" => Self::draw_boards(screen, view),
            "stacks" => Self::draw_cards(screen, view),
            "notes" => Self::draw_notes(screen, view),
            "note" => Self::draw_note(screen, view),
            _ => self.draw_files(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Nextcloud { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_of_the_server_are_read() {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
            <d:response><d:href>/cloud/remote.php/dav/files/ann/%D0%94%D0%BE%D0%BA/a%2Bb%20c.txt</d:href>
              <d:propstat><d:prop><oc:nothing/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
              <d:propstat><d:prop><oc:fileid>7</oc:fileid><d:getcontenttype>text/plain</d:getcontenttype><oc:size>12</oc:size></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
            <d:response><d:href>/remote.php/dav/files/ann/Folder/</d:href></d:response>
            <d:response><d:href>/remote.php/dav/files/ann/</d:href></d:response></d:multistatus>"#;
        let found = files(xml).unwrap();
        assert_eq!(found[0], json!({"path": "/Док/a+b c.txt", "id": "7", "type": "text/plain", "size": 12.0}));
        assert_eq!((found[1]["path"].as_str(), found.len()), (Some("/Folder"), 2));
        assert!(files("<html/>").is_none() && files("no xml").is_none());
        assert_eq!(files("<d:multistatus xmlns:d=\"DAV:\"/>"), Some(vec![]));
        assert_eq!(error_message("<d:error xmlns:d=\"DAV:\" xmlns:s=\"x\"><s:message>Нет папки</s:message></d:error>"), "Нет папки");
    }

    #[test]
    fn bad_codes_stay() {
        assert_eq!((decode("100%"), decode("%zz%4"), decode("%F0%9F%98%80"), decode("")), ("100%".into(), "%zz%4".into(), "😀".into(), String::new()));
    }

    #[test]
    fn a_search_cannot_break_out_of_its_xml() {
        let body = search_body("ann", "/Мои & файлы/", "50%_<b>\u{1}");
        assert!(body.contains("<d:href>/files/ann/Мои &amp; файлы</d:href>") && body.contains("%50\\%\\_&lt;b&gt; %"), "{body}");
        for body in [body, favorites_body()] {
            assert!(roxmltree::Document::parse(&body).is_ok(), "{body}");
        }
    }

    #[test]
    fn addresses_and_folders() {
        let app = |hostname: &str| Nextcloud { command: "search".into(), preferences: json!({"hostname": hostname}) };
        assert_eq!(app("cloud.example.com/").base().as_deref(), Ok("https://cloud.example.com"));
        assert_eq!(app("http://10.0.0.2/nc").base().as_deref(), Ok("http://10.0.0.2/nc"));
        assert!(app(" ").base().is_err() && app("a b").base().is_err());
        assert_eq!((split("/a"), split("/a/b")), (("/", "a"), ("/a", "b")));
        assert_eq!(next_query(Some("<https://other.example/x?since=5&limit=200>; rel=\"next\"")).as_deref(), Some("since=5&limit=200"));
        assert_eq!((next_query(None), next_query(Some("nonsense"))), (None, None));
    }
}
