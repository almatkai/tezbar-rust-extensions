//! Finds Quip documents and shows them with their pictures.
use crate::{
    kit::{self, After, App, Fault, Page, Row},
    markup::{self, Doc},
    times,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, text, View},
    web::{self, Request},
};

const STORE: &str = "searched-threads";
const SERVICE: &str = "Quip";
/// The app refuses a view of more than two megabytes, and pictures are part of it.
const PICTURES: usize = 1_000_000;

#[derive(Clone)]
struct Api {
    server: String,
    token: String,
}

impl Api {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let server = kit::server(preferences, "endpoint", "https://platform.quip.com")?;
        Ok(Self { server, token: kit::key(preferences, "personalAccessToken", "Quip Access Token")? })
    }

    async fn get(&self, path: &str) -> Result<web::Reply, Fault> {
        let reply = kit::read(|| {
            let mut request = Request::get(format!("{}{path}", self.server)).bearer(&self.token);
            request.allow_http = self.server.starts_with("http://");
            request
        });
        kit::accepted(reply.await?, SERVICE)
    }

    async fn search(&self, query: &str, titles: bool) -> Result<Vec<Value>, Fault> {
        let pairs = [("query", query), ("only_match_titles", if titles { "true" } else { "false" })];
        let answer = kit::judge(self.get(&kit::address("/1/threads/search", &pairs)).await?, SERVICE)?;
        let found = answer.as_array().ok_or("Quip sent an answer without a list of documents.")?;
        let threads = found.iter().map(|one| &one["thread"]).filter(|thread| !text(thread, "id").is_empty());
        let brief = |thread: &Value| json!({"id": thread["id"], "title": thread["title"], "link": thread["link"], "updated": thread["updated_usec"]});
        Ok(threads.take(100).map(brief).collect())
    }

    /// The document as markdown. A picture that cannot be loaded is left out.
    async fn preview(&self, id: &str) -> Result<String, Fault> {
        let answer = kit::judge(self.get(&format!("/2/threads/{}/html", sdk::encode_component(id))).await?, SERVICE)?;
        let doc = Doc::html(text(&answer, "html"));
        let mut sources: Vec<String> = doc.images().into_iter().filter(|src| blob(src)).map(str::to_owned).collect();
        sources.dedup();
        sources.truncate(30);
        let loaded = kit::fan_out(sources, 4, |src| {
            let api = self.clone();
            async move { Some((picture(&api.get(&format!("/1{src}")).await.ok()?.body)?, src)) }
        });
        let mut room = PICTURES;
        let mut pictures = HashMap::new();
        for (data, src) in loaded.await.into_iter().flatten() {
            if data.len() <= room {
                room -= data.len();
                pictures.insert(src, data);
            }
        }
        let whole = doc.markdown(&|src| pictures.get(src).cloned().or_else(|| markup::public(src)));
        // A document this long is shown without its own pictures, and only its beginning.
        Ok(if whole.len() < 1_800_000 { whole } else { ui::bounded(&doc.markdown(&markup::public), 1_500_000) })
    }
}

/// `/blob/<document>/<picture>`, the only kind of address that is asked for with the token.
fn blob(src: &str) -> bool {
    let part = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    src.strip_prefix("/blob/").and_then(|rest| rest.split_once('/')).is_some_and(|(document, picture)| part(document) && part(picture))
}

/// The app reads these kinds of pictures. What the bytes say counts, not what the server says.
fn picture(bytes: &[u8]) -> Option<String> {
    let kind = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return None,
    };
    Some(format!("data:image/{kind};base64,{}", STANDARD.encode(bytes)))
}

/// With the settings of this call.
struct Search<'a>(&'a Value);

impl App for Search<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "search", "server": true, "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = Api::new(self.0)?;
        if screen["kind"] == "preview" {
            screen["markdown"] = json!(api.preview(text(screen, "id")).await?);
            return Ok(());
        }
        let query = text(screen, "query").trim().to_owned();
        if query.is_empty() {
            // As before typing: what the last search found.
            screen["threads"] = sdk::read_store(ctx, STORE).await?["threads"].take();
            return Ok(());
        }
        let threads = api.search(&query, self.0["onlyMatchTitles"] != false).await?;
        screen["threads"] = json!(threads);
        Ok(kit::change(ctx, STORE, move |store| {
            *store = json!({"threads": threads});
            Ok(())
        })
        .await?)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "preview" {
            let mut ids = view.link_actions("Open in Browser", "Copy Link to Clipboard", text(screen, "link"));
            ids.push(kit::refresh(view));
            let body = text(screen, "markdown");
            let body = if body.is_empty() { "*This document is empty.*" } else { body };
            // `detail` cuts long text, and a cut inside a picture would show its letters.
            let root = ui::node("Detail", json!({"markdown": body, "actionIds": ids}), vec![]);
            return Page::new("Preview Quip Document", root);
        }
        let refresh = kit::refresh(view);
        let query = text(screen, "query");
        let mut rows = vec![];
        for thread in kit::array(&screen["threads"]) {
            let (id, link) = (text(thread, "id"), text(thread, "link"));
            let mut actions = vec![view.action("Preview Document", "push", json!({"kind": "preview", "id": id, "link": link}))];
            actions.extend(view.link_actions("Open in Browser", "Copy Link to Clipboard", link));
            actions.push(refresh.clone());
            let updated = kit::number(&thread["updated"]).map(|usec| times::ago(usec / 1e6)).unwrap_or_default();
            rows.push(Row { id, title: text(thread, "title"), accessories: vec![kit::note(updated)], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let (title, hint) = match query.trim() {
                "" => ("Search Quip", "Type words from the title of a document."),
                _ => ("No Documents Found", "Try other words, or turn off \"Only Match Titles\" in the settings."),
            };
            rows.push(ui::empty("List.EmptyView", title, hint, &[refresh]));
        }
        Page::new("Quip", kit::list(rows, kit::searching(query, "Search Quip documents")))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Search(&payload["preferences"]), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_only_to_pictures() {
        assert!(blob("/blob/AbC123/x_-9"));
        for bad in ["", "/blob/", "/blob/a", "/blob/a/", "/blob/a/../../users", "/blob/a/b?x", "https://a.example/blob/a/b", "/2/threads/a/b"] {
            assert!(!blob(bad), "{bad}");
        }
        assert_eq!(picture(&[0x89, b'P', b'N', b'G', 1]).as_deref(), Some("data:image/png;base64,iVBORwE="));
        assert!(picture(b"<svg/>").is_none() && picture(&[]).is_none());
    }
}
