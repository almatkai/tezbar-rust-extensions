//! WebBites: the user's bookmarks as pictures or as a list, and a way to save more.
//!
//! The service has no keys, only an account. The password goes to the sign-in address alone; the
//! session it returns is kept in the encrypted store.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use crate::secrets;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.webbites.io/v1";
const PER_PAGE: usize = 40;
const SECRET: &str = "session";
const VIEWS: [(&str, &str); 5] = [("grid", "Grid View"), ("list", "List View"), ("3", "Large Pictures"), ("5", "Medium Pictures"), ("8", "Small Pictures")];

struct WebBites {
    email: String,
    password: String,
}

/// Who is signed in.
#[derive(Clone)]
struct Session {
    token: String,
    user: String,
}

fn reason(body: &Value) -> String {
    ui::text(body, "message").to_owned()
}

/// Whether the text is an address, with or without `https://`.
fn is_address(text: &str) -> bool {
    let full = |raw: &str| url::Url::parse(raw).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| host.contains('.') || host == "localhost" || host.contains(':')));
    let bare = || text.contains('.') && !text.contains(char::is_whitespace) && !text.contains("://") && full(&format!("https://{text}")).is_some();
    full(text).is_some() || bare()
}

fn with_scheme(text: &str) -> String {
    if text.starts_with("http://") || text.starts_with("https://") { text.into() } else { format!("https://{text}") }
}

/// Text of a note without its HTML tags.
fn plain(html: &str) -> String {
    let (mut out, mut tag) = (String::with_capacity(html.len()), false);
    for (index, c) in html.char_indices() {
        match c {
            '<' if html[index..].contains('>') => tag = true,
            '>' if tag => {
                tag = false;
                out.push(' ');
            }
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Pictures that a user uploaded come without the dot before the ending.
fn repaired(address: &str) -> String {
    let ending = address.rsplit_once('.').map(|(_, ending)| ending).unwrap_or_default();
    if !ending.is_empty() && ending.chars().all(|c| c.is_ascii_alphanumeric()) {
        return address.into();
    }
    match address.char_indices().rev().nth(2) {
        Some((at, _)) if at > 0 => format!("{}.{}", &address[..at], &address[at..]),
        _ => address.into(),
    }
}

/// The picture of a bookmark; one of the colorful ones of WebBites when it has none.
fn picture(hit: &Value) -> String {
    let own = [ui::text(&hit["siteScreenshot"], "url"), ui::text(hit, "OGImage"), ui::text(hit, "siteLogo")];
    let found = own.into_iter().enumerate().find(|(_, address)| !address.is_empty());
    let address = found.map(|(index, address)| if index == 1 && hit["type"] == "image" { repaired(address) } else { address.into() });
    address.and_then(|address| web::safe_link(&address)).unwrap_or_else(|| {
        let sum = kit::id(&hit["objectId"]).bytes().fold(0u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
        format!("https://webbites.io/gradients/gradient{}.jpg", sum % 29 + 1)
    })
}

fn glyph(kind: &str) -> &'static str {
    match kind {
        "textNote" => "📝",
        "image" => "🏞️",
        "game" => "🎮",
        "movie" => "🎬",
        "music" => "🎵",
        _ => "🔗",
    }
}

fn title(hit: &Value) -> String {
    if hit["type"] == "textNote" { plain(ui::text(hit, "textNote")) } else { ui::clean_line(ui::text(hit, "siteTitle"), 300) }
}

fn page_of(hit: &Value) -> String {
    let id: String = url::form_urlencoded::byte_serialize(kit::id(&hit["objectId"]).as_bytes()).collect();
    format!("https://www.webbites.io/app?bookmarkId={id}")
}

impl WebBites {
    async fn log_in(&self, ctx: &ExtensionContext) -> Result<Session, Fault> {
        let (email, password) = (self.email.trim(), self.password.as_str());
        if email.is_empty() || password.is_empty() {
            return Err(Fault::setup("Not Signed In", "Enter the e-mail address and the password of your WebBites account in the settings."));
        }
        let body = json!({"username": email, "password": password});
        let reply = web::Request::post(format!("{API}/auth/login"), body).timeout(20).send().await?;
        let refused = (400..=404).contains(&reply.status);
        let judged = kit::judge_with(reply, "WebBites", &[password], reason);
        let answer = judged.map_err(|fault| Fault { title: "Sign-In Failed".into(), settings: refused, ..fault })?;
        let session = Session { token: kit::id(&answer["sessionToken"]), user: kit::id(&answer["user"]["id"]) };
        if answer["success"] != true || session.token.is_empty() || session.user.is_empty() {
            let said = kit::redact(&ui::clean_line(ui::text(&answer, "message"), 300), &[password]);
            return Err(Fault::setup("Sign-In Failed", if said.is_empty() { "WebBites did not accept the account. Check it in the settings.".into() } else { format!("WebBites says: {said}") }));
        }
        let kept = json!({"email": email, "token": session.token, "user": session.user});
        secrets::save(ctx, SECRET, &kept.to_string()).await?;
        Ok(session)
    }

    /// The saved session of this account, if there is one.
    async fn known(&self, ctx: &ExtensionContext) -> Option<Session> {
        // A file that cannot be read is as good as none: signing in replaces it.
        let kept: Value = serde_json::from_str(&secrets::load(ctx, SECRET).await.ok()?).ok()?;
        let session = Session { token: kit::id(&kept["token"]), user: kit::id(&kept["user"]) };
        (kept["email"] == *self.email.trim() && !self.password.is_empty() && !session.token.is_empty() && !session.user.is_empty()).then_some(session)
    }

    /// Asks with the saved session. When it has run out, signs in once more and asks again; a
    /// refused request did nothing, so nothing happens twice.
    async fn ask(&self, ctx: &ExtensionContext, path: &str, change: bool, body: impl Fn(&Session) -> Value) -> Result<Value, Fault> {
        let saved = self.known(ctx).await;
        let fresh = saved.is_none();
        let session = match saved {
            Some(session) => session,
            None => self.log_in(ctx).await?,
        };
        let send = |session: Session| {
            let request = web::Request::post(format!("{API}/{path}"), body(&session)).bearer(&session.token).timeout(20);
            async move { if change { kit::write(request).await } else { request.send().await } }
        };
        let mut reply = send(session).await?;
        if reply.status == 401 && !fresh {
            reply = send(self.log_in(ctx).await?).await?;
        }
        kit::judge_with(reply, "WebBites", &[&self.password], reason)
    }

    async fn save(&self, ctx: &ExtensionContext, text: &str) -> Result<bool, Fault> {
        let address = is_address(text);
        let id = format!("raycast-bookmark-{}", chrono::Utc::now().timestamp_millis());
        let answer = self
            .ask(ctx, "content/startSaveProcess", true, |_| {
                let mut body = json!({"title": text, "description": "", "tags": [], "siteNotes": "", "customId": id});
                if address {
                    body["url"] = json!(with_scheme(text));
                } else {
                    let short: String = text.chars().take(50).collect();
                    body["title"] = json!(if short == text { short } else { short + "..." });
                    body["textNote"] = json!(text);
                }
                body
            })
            .await?;
        if answer["success"] == false {
            let said = ui::clean_line(ui::text(&answer, "message"), 300);
            return Err(Fault::titled("Not Saved", if said.is_empty() { "WebBites refused to save this.".into() } else { format!("WebBites says: {said}") }));
        }
        Ok(address)
    }

    fn actions(&self, screen: &Value, view: &mut View, hit: Option<&Value>) -> Vec<String> {
        let mut ids = vec![];
        if let Some(hit) = hit {
            let (page, address) = (page_of(hit), ui::text(hit, "url"));
            kit::link(view, &mut ids, "Open in Browser", if hit["type"] == "textNote" { &page } else { address });
            if !address.is_empty() {
                ids.push(kit::copy(view, "Copy URL", address, "URL Copied"));
            }
            ids.push(view.action("View on WebBites", "open", page));
        }
        let query = ui::text(screen, "query");
        if !query.is_empty() {
            ids.push(view.action(&format!("Save “{}” to WebBites", ui::clean_line(query, 80)), "save", query));
            kit::key(view, &["cmd"], "s");
        }
        ids.push(kit::refresh(view));
        ids.push(view.action("Open Settings", "settings", Value::Null));
        ids.push(view.action("Sign Out", "logout", Value::Null));
        ids
    }
}

impl App for WebBites {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "bookmarks", "server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"].is_null() {
            let kept = kit::saved(ctx, "view").await.unwrap_or_default();
            screen["view"] = json!(VIEWS.iter().map(|(value, _)| *value).find(|value| kept["mode"] == **value && *value != "grid").unwrap_or("3"));
        }
        let appending = screen["appending"] == true;
        let page = if appending { screen["page"].as_u64().unwrap_or(0) + 1 } else { 0 };
        let query = ui::text(screen, "query").to_owned();
        let body = |session: &Session| json!({"query": query, "acl": session.user, "orderBy": "newFirst", "page": page, "hitsPerPage": PER_PAGE, "filters": null});
        let answer = self.ask(ctx, "search", false, body).await?;
        let Some(hits) = answer["search"]["hits"].as_array() else {
            return Err(Fault::titled("Unreadable Answer", "WebBites sent something unexpected. Try again later."));
        };
        let mut all = if appending { kit::array(&screen["hits"]).to_vec() } else { vec![] };
        for hit in hits.iter().filter(|hit| hit.is_object()) {
            let id = kit::id(&hit["objectId"]);
            if id.is_empty() || !all.iter().any(|known| kit::id(&known["objectId"]) == id) {
                let mut kept = json!({});
                for name in ["objectId", "type", "url", "siteTitle", "siteLogo", "OGImage", "createdAt"] {
                    kept[name] = hit[name].clone();
                }
                kept["textNote"] = json!(ui::bounded(ui::text(hit, "textNote"), 4000));
                kept["siteScreenshot"] = json!({"url": ui::text(&hit["siteScreenshot"], "url")});
                all.push(kept);
            }
        }
        // A view has room for a limited number of rows.
        screen["more"] = json!(hits.len() == PER_PAGE && all.len() < 1000);
        screen["page"] = json!(page);
        screen["hits"] = json!(all);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mode = ui::text(screen, "view");
        let hits = kit::array(&screen["hits"]);
        let mut children = vec![];
        for (index, hit) in hits.iter().enumerate() {
            let actions = self.actions(screen, view, Some(hit));
            let (kind, name) = (ui::text(hit, "type"), title(hit));
            let id = format!("{index}-{}", kit::id(&hit["objectId"]));
            if mode == "list" {
                let logo = web::safe_link(ui::text(hit, "siteLogo")).filter(|_| matches!(kind, "" | "website"));
                let accessories = vec![kit::note(kit::moment(&created(hit), kit::DAY)), kit::note(glyph(kind))];
                children.push(Row { id: &id, title: &name, subtitle: ui::text(hit, "url"), icon: json!(logo.unwrap_or_else(|| glyph(kind).into())), accessories, actions }.build());
            } else {
                let mark = if matches!(kind, "" | "website") { String::new() } else { format!("{} ", glyph(kind)) };
                children.push(kit::tile(&id, &format!("{mark}{name}"), "", &picture(hit), &actions));
            }
        }
        let grid = mode != "list" && !children.is_empty();
        if children.is_empty() {
            let ids = self.actions(screen, view, None);
            children.push(kit::nothing(screen, "No Bookmarks Yet", "Type an address here and save it, or add bookmarks on webbites.io.", &ids));
        }
        children.extend(self.menu(screen, view));
        let mut props = kit::search_props(screen, "Search your WebBites, or type an address to save it", false);
        let kind = if grid { "Grid" } else { "List" };
        if grid {
            props = kit::with(props, json!({"columns": mode.parse::<u8>().unwrap_or(3), "aspectRatio": "16/9", "inset": "zero", "fit": "fill"}));
        }
        Page::new("WebBites", ui::node(kind, props, children))
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let mode = ui::text(screen, "view");
        // While pictures are shown, their size is the choice that is marked.
        Some(view.dropdown("View Options", if mode.is_empty() { "3" } else { mode }, "view", VIEWS.into_iter()))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "view" => {
                let wanted = kit::given(payload, "value");
                let Some((mode, _)) = VIEWS.iter().find(|(value, _)| *value == wanted) else { return Ok(After::Redraw) };
                // "Grid View" goes back to pictures; the size is a choice of its own.
                let mode = if *mode == "grid" { "3" } else { *mode };
                screen["view"] = json!(mode);
                kit::change(ctx, "view", move |store| {
                    store["mode"] = json!(mode);
                    Ok(())
                })
                .await?;
                Ok(After::Redraw)
            }
            "save" => {
                let text = data.as_str().unwrap_or_default().trim();
                if !is_address(text) {
                    return Err(Fault::titled("Not an Address", "Only web addresses can be saved here. Use “Save to Webbites” for a note."));
                }
                let address = with_scheme(text);
                self.save(ctx, &address).await?;
                kit::changed("Saved to WebBites", address)
            }
            "logout" => {
                let session = self.known(ctx).await;
                secrets::remove(ctx, SECRET).await?;
                if let Some(session) = session {
                    // The session is forgotten here in any case.
                    let _ = web::Request::post(format!("{API}/auth/logout"), json!({})).bearer(&session.token).send().await;
                }
                screen["hits"] = json!([]);
                screen["fault"] = Fault::setup("Signed Out", "Also remove the e-mail address and the password in the settings; otherwise WebBites signs in again.").json();
                kit::said("Signed Out", "")
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// A date as text; the database behind the service also writes `{"iso": …}`.
fn created(hit: &Value) -> String {
    let at = &hit["createdAt"];
    if let Some(at) = at.as_i64().and_then(chrono::DateTime::from_timestamp_millis) {
        return at.to_rfc3339();
    }
    at.as_str().or(at["iso"].as_str()).unwrap_or_default().to_owned()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let get = |name: &str| ui::text(&payload["preferences"], name).to_owned();
    let app = WebBites { email: get("email"), password: get("password") };
    if command != "save-to-webbites" {
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let text = ui::bounded(ui::text(&payload["argumentValues"], "content").trim(), 100_000);
    if text.is_empty() {
        return Err("Type an address or a note to save".into());
    }
    let address = app.save(ctx, &text).await.map_err(|fault| fault.message)?;
    Ok(sdk::no_view(if address { "Bookmark saved to WebBites" } else { "Note saved to WebBites" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_from_notes() {
        for yes in ["https://a.example", "a.example/x?y=1", "http://localhost:3000", "пример.рф"] {
            assert!(is_address(yes), "{yes}");
        }
        for no in ["", "hello", "see a.example today", "javascript:alert(1)", "ftp://a.example", "note:"] {
            assert!(!is_address(no), "{no}");
        }
        assert_eq!(with_scheme("a.example"), "https://a.example");
    }

    #[test]
    fn notes_lose_their_tags() {
        assert_eq!(plain("<p>Привет&nbsp;<b>мир</b></p><p>1 &lt; 2</p>"), "Привет мир 1 < 2");
        assert_eq!(plain("a < b"), "a < b");
    }

    #[test]
    fn every_bookmark_has_a_picture() {
        assert_eq!(picture(&json!({"type": "image", "OGImage": "https://a.example/pic123png"})), "https://a.example/pic123.png");
        assert_eq!(picture(&json!({"type": "image", "OGImage": "https://a.example/pic.png"})), "https://a.example/pic.png");
        assert!(picture(&json!({"objectId": "x", "OGImage": "javascript:1"})).starts_with("https://webbites.io/gradients/gradient"));
        assert_eq!((repaired("яя"), repaired("")), ("яя".into(), String::new()));
    }
}
