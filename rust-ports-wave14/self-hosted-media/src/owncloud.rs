//! ownCloud: finds files and folders through the server's WebDAV search.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    xml,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const NAME: &str = "ownCloud";
const PAGE: usize = 100;

struct Server {
    base: String,
    user: String,
    password: String,
}

struct OwnCloud {
    server: Result<Server, Fault>,
}

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn question(pattern: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<oc:search-files xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
<d:prop><oc:fileid/><d:getcontenttype/><d:resourcetype/><oc:size/><d:getlastmodified/></d:prop>
<oc:search><oc:pattern>{}</oc:pattern><oc:limit>{PAGE}</oc:limit></oc:search>
</oc:search-files>"#,
        escape(pattern)
    )
}

/// `/cloud/remote.php/dav/files/anna/Docs/a.txt` as `/Docs/a.txt`
fn path_of(href: &str) -> Option<String> {
    let (_, rest) = href.split_once("/dav/files/")?;
    let (_, path) = rest.split_once('/')?;
    let bytes: Vec<u8> = percent_decode(path.trim_end_matches('/'));
    Some(format!("/{}", String::from_utf8_lossy(&bytes)))
}

fn percent_decode(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = raw.get(at + 1..at + 3).filter(|_| bytes[at] == b'%').and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(bytes[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    out
}

fn results(document: &str) -> Option<Vec<Value>> {
    let root = xml::parse(document)?;
    let list = root.child("multistatus")?;
    let rows = list.children.iter().filter(|c| c.name == "response").filter_map(|response| {
        let path = path_of(response.value("href"))?;
        let mut props = vec![];
        response.all("prop", &mut props);
        let prop = props.first()?;
        let folder = prop.child("resourcetype").is_some_and(|kind| kind.child("collection").is_some());
        let (parent, name) = path.rsplit_once('/')?;
        let time = chrono::DateTime::parse_from_rfc2822(prop.value("getlastmodified")).map(|t| t.timestamp()).ok();
        (!name.is_empty()).then(|| {
            json!({
                "id": prop.value("fileid"), "name": name, "path": path, "parent": if parent.is_empty() { "/" } else { parent },
                "folder": folder, "size": prop.value("size").parse::<f64>().ok(), "type": prop.value("getcontenttype"), "time": time,
            })
        })
    });
    Some(rows.collect())
}

/// ownCloud explains errors in XML: `<d:error><s:message>`.
fn reason(reply: &Reply) -> Option<String> {
    let root = xml::parse(&reply.text())?;
    let said = root.child("error")?.value("message");
    Some(kit::clip(&ui::clean_line(said, 1000), 200)).filter(|said| !said.is_empty())
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        Ok(Self {
            base: kit::base_address(text(&payload["preferences"], "url"), NAME)?,
            user: kit::required(payload, "username", "user name", NAME)?,
            password: kit::required(payload, "password", "password", NAME)?,
        })
    }

    async fn search(&self, pattern: &str) -> Result<Vec<Value>, Fault> {
        let method = Method::from_bytes(b"REPORT").map_err(|_| "The request could not be made.")?;
        let account = STANDARD.encode(format!("{}:{}", self.user, self.password));
        let reply = Request::new(method, format!("{}/remote.php/dav/files/{}", self.base, kit::part(&self.user)))
            .allow_http()
            .header("Authorization", format!("Basic {account}"))
            .body(Body::Bytes(question(pattern).into_bytes(), "text/xml; charset=utf-8".into()))
            .send()
            .await
            .map_err(|message| Fault::titled("Could Not Reach ownCloud", message.replace("the service", NAME).replace("The service", NAME)))?;
        if !reply.ok() {
            let said = reason(&reply).map(|said| format!(" ownCloud said: {}", said.replace(self.password.as_str(), "***")));
            // The body is XML, so the general explanation is made without it.
            let mut fault = kit::explain(&Reply { body: vec![], ..reply }, NAME, &[]);
            if let Some(said) = said {
                fault.message.push_str(&said);
            }
            return Err(fault);
        }
        results(&reply.text()).ok_or_else(|| kit::unreadable(NAME))
    }

    fn folder(&self, path: &str) -> String {
        format!("{}/index.php/apps/files/?dir={}", self.base, kit::part(path))
    }
}

impl App for OwnCloud {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "search", "server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        let query = text(screen, "query").trim().to_owned();
        screen["rows"] = if query.is_empty() { json!([]) } else { json!(server.search(&query).await?) };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let Ok(server) = &self.server else { return Page::new(NAME, kit::list(vec![], json!({}))) };
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .take(PAGE)
            .map(|row| {
                let folder = row["folder"] == true;
                let mut ids = vec![];
                if folder {
                    ids.push(view.action("Open Folder", "open", server.folder(text(row, "path"))));
                }
                ids.push(view.action("Open Containing Folder", "open", server.folder(text(row, "parent"))));
                if !folder && text(row, "id").bytes().all(|b| b.is_ascii_digit()) && !text(row, "id").is_empty() {
                    ids.push(kit::button(view, "Open File", "open", format!("{}/index.php/f/{}", server.base, text(row, "id")), "o"));
                }
                ids.push(kit::copy(view, "Copy Path", text(row, "path"), "Path copied"));
                ids.push(kit::refresh(view));
                Row {
                    id: text(row, "path"),
                    title: text(row, "name"),
                    subtitle: text(row, "parent"),
                    icon: kit::icon(if folder { "Folder" } else { "Document" }, "SecondaryText"),
                    accessories: vec![
                        kit::note(row["size"].as_f64().map(kit::size).unwrap_or_default()),
                        kit::note(row["time"].as_i64().map(kit::from_unix).unwrap_or_default()),
                    ],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            let (title, message) = if text(screen, "query").trim().is_empty() {
                ("Search Your Files", "Type a part of a file or folder name.")
            } else {
                ("Nothing Found", "No file or folder matches.")
            };
            rows.push(kit::nothing(title, message, &[refresh]));
        }
        Page::new("Search Files", kit::list(rows, kit::server_search("Search files and folders")))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&OwnCloud { server: Server::new(payload) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
<d:response><d:href>/cloud/remote.php/dav/files/anna/%D0%94%D0%BE%D0%BC/a%20%26%20b.txt</d:href><d:propstat><d:prop><oc:fileid>7</oc:fileid><d:getcontenttype>text/plain</d:getcontenttype><d:resourcetype/><oc:size>1536</oc:size><d:getlastmodified>Tue, 06 Jan 2026 10:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
<d:response><d:href>/cloud/remote.php/dav/files/anna/Docs/</d:href><d:propstat><d:prop><oc:fileid>8</oc:fileid><d:resourcetype><d:collection/></d:resourcetype><oc:size>0</oc:size></d:prop></d:propstat></d:response>
<d:response><d:href>/other</d:href></d:response></d:multistatus>"#;

    #[test]
    fn answers_become_rows() {
        let rows = results(ANSWER).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((text(&rows[0], "name"), text(&rows[0], "parent"), rows[0]["size"].as_f64()), ("a & b.txt", "/Дом", Some(1536.0)));
        assert_eq!((text(&rows[1], "path"), text(&rows[1], "parent"), &rows[1]["folder"]), ("/Docs", "/", &json!(true)));
        assert_eq!(results("<d:multistatus xmlns:d=\"DAV:\"/>"), Some(vec![]));
        assert_eq!(results("<html><body>Sign in</body></html>"), None);
    }

    #[test]
    fn a_pattern_cannot_leave_its_place() {
        let text = question("a</oc:pattern><x>& \u{1F600}");
        assert!(text.contains("a&lt;/oc:pattern&gt;&lt;x&gt;&amp; \u{1F600}</oc:pattern>") && xml::parse(&text).is_some());
    }

    #[test]
    fn odd_percent_signs_are_kept() {
        assert_eq!(percent_decode("100%"), b"100%");
        assert_eq!(percent_decode("%zz%41"), b"%zzA");
        assert_eq!(percent_decode("%ж"), "%ж".as_bytes());
    }
}
