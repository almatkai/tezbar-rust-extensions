//! Lark Documents: recent documents and minutes of Feishu or Lark, and a search for more.
//!
//! The user signs in by scanning a QR code with the Lark app, as on the website. The session that
//! the site then gives is kept encrypted and is only ever sent to the site that gave it.
use crate::kit::{self, array, copy, danger, refresh, text, After, App, Fault, View};
use crate::secrets;
use base64::{engine::general_purpose::STANDARD, Engine};
use qrcodegen::{QrCode, QrCodeEcc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::{Arc, LazyLock, Mutex}, time::Duration};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SESSIONS: &str = "sessions";
const DOMAIN: &str = "Choose Feishu or Lark in the extension settings, or enter the domain of your own installation, such as mycompany.com.";
/// How often an outdated code is replaced before the user has to ask for it.
const RENEWALS: usize = 20;

/// The sign-ins that wait for the user's phone, by the id that is in the state of the session.
static WAITING: LazyLock<Mutex<HashMap<String, Arc<Mutex<Wait>>>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Default)]
struct Wait {
    token: String,
    scanned: bool,
    canceled: bool,
    signed_in: bool,
    failed: Option<String>,
}

struct Lark {
    domain: Result<String, Fault>,
    count: usize,
}

/// A code to scan: what it says and the key of the sign-in it belongs to.
struct Code {
    token: String,
    flow: String,
}

enum Step {
    Wait,
    Scanned,
    Canceled,
    Outdated,
    Done(String),
}

fn domain(preferences: &Value) -> Result<String, Fault> {
    let own = text(preferences, "selfHostedDomain").trim().trim_start_matches("https://").trim_end_matches('/').to_lowercase();
    let own = own.strip_prefix("www.").unwrap_or(&own);
    if own.is_empty() {
        return match text(preferences, "type") {
            "feishu" => Ok("feishu.cn".into()),
            "lark" => Ok("larksuite.com".into()),
            _ => Err(Fault::setup(DOMAIN)),
        };
    }
    let part = |part: &str| !part.is_empty() && !part.starts_with('-') && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let fine = own.contains('.') && own.len() <= 200 && own.split('.').all(part);
    fine.then(|| own.to_owned()).ok_or_else(|| Fault::setup(DOMAIN))
}

fn sign_in_request(domain: &str, step: &str, body: Value) -> web::Request {
    web::Request::post(format!("https://login.{domain}/accounts/qrlogin/{step}"), body)
        .header("x-api-version", "1.0.8")
        .header("x-app-id", "2")
        .header("x-device-info", "device_id=0;device_name=Tezbar;device_os=Mac")
        .header("x-locale", "en-US")
        .header("x-terminal-type", "2")
        // An answer without news comes after about eight seconds.
        .timeout(40)
}

async fn new_code(domain: &str) -> Result<Code, Fault> {
    let body = json!({"biz_type": null, "redirect_uri": format!("https://www.{domain}")});
    let reply = sign_in_request(domain, "init", body).send().await?.success()?;
    let flow = reply.header("x-flow-key").unwrap_or_default().to_owned();
    let token = text(&reply.json()?["data"]["step_info"], "token").to_owned();
    if flow.is_empty() || token.is_empty() || token.len() > 1000 {
        return Err("The site did not send a code to scan".into());
    }
    Ok(Code { token, flow })
}

/// The value of a cookie that an answer sets.
fn cookie(reply: &web::Reply, name: &str) -> Option<String> {
    let lines = reply.headers.get_all("set-cookie").iter().filter_map(|line| line.to_str().ok());
    let found = lines.filter_map(|line| line.split(';').next()?.trim().split_once('=')).filter(|(key, _)| *key == name);
    let value = found.map(|(_, value)| value).find(|value| !value.is_empty())?;
    value.bytes().all(|b| b.is_ascii_graphic() && b != b';' && b != b',').then(|| value.to_owned())
}

async fn ask_phone(domain: &str, flow: &str) -> Result<Step, Fault> {
    let reply = sign_in_request(domain, "polling", json!({"biz_type": null})).header("x-flow-key", flow).send().await?.success()?;
    let data = reply.json()?["data"].take();
    if data["next_step"] == "enter_app" {
        return Ok(Step::Done(cookie(&reply, "session").ok_or("The site confirmed the sign-in but sent no session")?));
    }
    Ok(match data["step_info"]["status"].as_u64() {
        Some(2) => Step::Scanned,
        Some(3) => Step::Canceled,
        Some(5) => Step::Outdated,
        _ => Step::Wait,
    })
}

/// Follows a sign-in until the phone confirms it.
async fn wait(ctx: ExtensionContext, domain: String, mut code: Code, id: String, wait: Arc<Mutex<Wait>>) {
    let set = |change: &dyn Fn(&mut Wait)| {
        change(&mut wait.lock().unwrap_or_else(|e| e.into_inner()));
        let _ = ctx.invalidate();
    };
    let (mut renewals, mut failures) = (0, 0);
    let ended = loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        // Another code took its place, or the user left.
        if !WAITING.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&id) {
            return;
        }
        match ask_phone(&domain, &code.flow).await {
            Ok(Step::Wait) => failures = 0,
            Ok(Step::Scanned) => {
                failures = 0;
                if !wait.lock().unwrap_or_else(|e| e.into_inner()).scanned {
                    set(&|now| now.scanned = true);
                }
            }
            Ok(Step::Canceled) => return set(&|now| now.canceled = true),
            Ok(Step::Outdated) if renewals < RENEWALS => match new_code(&domain).await {
                Ok(next) => {
                    renewals += 1;
                    code = next;
                    set(&|now| *now = Wait { token: code.token.clone(), ..Wait::default() });
                }
                Err(fault) => break fault.message,
            },
            Ok(Step::Outdated) => break "The code is too old".into(),
            Ok(Step::Done(session)) => {
                let saved = secrets::update(&ctx, SESSIONS, move |all| {
                    all[&domain] = json!(session);
                    Ok(())
                });
                match saved.await {
                    Ok(()) => return set(&|now| now.signed_in = true),
                    Err(why) => break why,
                }
            }
            Err(_) if failures < 3 => {
                failures += 1;
                tokio::time::sleep(Duration::from_secs(failures)).await;
            }
            Err(fault) => break fault.message,
        }
    };
    set(&|now| now.failed = Some(ended.clone()));
}

/// The code as a picture with the quiet zone that the standard asks for.
fn picture(token: &str) -> Result<String, String> {
    const QUIET: i32 = 4;
    let content = json!({"qrlogin": {"token": token}}).to_string();
    let failed = "The QR code could not be drawn";
    let code = QrCode::encode_text(&content, QrCodeEcc::Medium).map_err(|_| failed)?;
    let modules = usize::try_from(code.size() + 2 * QUIET).map_err(|_| failed)?;
    let scale = (300 / modules).max(2);
    let place = |pixel: usize| i32::try_from(pixel / scale).unwrap_or_default() - QUIET;
    let side = modules * scale;
    let dark = |at: usize| if code.get_module(place(at % side), place(at / side)) { 0u8 } else { 255 };
    let pixels: Vec<u8> = (0..side * side).map(dark).collect();
    let width = u32::try_from(side).map_err(|_| failed)?;
    let mut out = vec![];
    let mut encoder = png::Encoder::new(&mut out, width, width);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| failed)?;
    writer.write_image_data(&pixels).map_err(|_| failed)?;
    writer.finish().map_err(|_| failed)?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(out)))
}

/// The text of a title that the site sends with marks around the words that were searched for.
fn plain(raw: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(raw.len()), raw);
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        match after.split_once('>') {
            Some((_, after)) => rest = after,
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    kit::unescape(&(out + rest))
}

/// The search answers with addresses of an old form.
fn current_address(raw: &str) -> String {
    let old = [("/space/doc/", "/docs/"), ("/space/sheet/", "/sheets/"), ("/space/bitable/", "/base/"), ("/space/mindnote/", "/mindnotes/"), ("/space/", "/")];
    old.iter().find(|(old, _)| raw.contains(old)).map_or_else(|| raw.to_owned(), |(old, new)| raw.replacen(old, new, 1))
}

fn kind(number: Option<u64>) -> (&'static str, &'static str) {
    match number {
        Some(2 | 22) => ("Document", "TextDocument"),
        Some(3) => ("Sheet", "Document"),
        Some(8) => ("Base", "Document"),
        Some(11) => ("Mindnote", "Document"),
        Some(12) => ("File", "Document"),
        Some(15) => ("Slides", "Document"),
        Some(16) => ("Wiki", "Globe"),
        _ => ("", "Document"),
    }
}

/// The emoji that the user chose for a document, from `{"type":1,"key":"1f600"}`.
fn emoji(info: &str) -> Option<String> {
    let info: Value = serde_json::from_str(info).ok()?;
    let codes = (info["type"] == 1).then(|| text(&info, "key"))?.split('-');
    let icon: Option<String> = codes.map(|code| u32::from_str_radix(code, 16).ok().and_then(char::from_u32)).collect();
    icon.filter(|icon| !icon.is_empty() && !icon.chars().any(|c| c.is_control() || c.is_ascii()))
}

fn seconds(time: &Value) -> String {
    let time = time.as_i64().or_else(|| time.as_str()?.parse().ok()).filter(|time| *time > 0);
    kit::local_time(time.and_then(|time| chrono::DateTime::from_timestamp(time, 0)).map(|time| time.into()))
}

/// The rows of a document answer, in the order the site gives.
fn documents(data: &Value, recent: bool) -> Vec<Value> {
    let (order, all) = if recent { (&data["node_list"], &data["entities"]["nodes"]) } else { (&data["tokens"], &data["entities"]["objs"]) };
    let rows = array(order).iter().filter_map(|id| {
        let item = &all[id.as_str()?];
        let wiki = &item["wiki_infos"][0];
        let address = Some(text(item, "url")).filter(|url| !url.is_empty()).unwrap_or(text(wiki, "wiki_url"));
        let address = if recent { address.to_owned() } else { current_address(address) };
        let url = web::safe_link(&address)?;
        let (name, about, time) = match recent {
            true => (text(item, "name"), text(&item["extra"], "parent_folder_name"), &item["activity_time"]),
            false => (text(item, "title"), text(item, "preview"), &item["edit_time"]),
        };
        let (kind, icon) = kind(if wiki.is_object() { Some(16) } else { item["type"].as_u64() });
        let owner = text(&data["entities"]["users"][text(item, "owner_id")], "name");
        Some(json!({"id": id, "name": ui::clean_line(&plain(name), 300), "about": ui::clean_line(&plain(about), 300), "url": url, "kind": kind,
                    "icon": emoji(text(item, "icon_info")).unwrap_or_else(|| icon.to_owned()), "time": seconds(time), "owner": ui::clean_line(owner, 100)}))
    });
    rows.collect()
}

fn minutes(data: &Value, recent: bool) -> Vec<Value> {
    let rows = array(if recent { &data["list"] } else { &data["meetings"] }).iter().filter_map(|item| {
        let url = web::safe_link(text(item, "url"))?;
        let start = item["start_time"].as_i64().map(|time| json!(time / 1000)).unwrap_or_default();
        Some(json!({"id": text(item, "object_token"), "name": ui::clean_line(&plain(text(item, "topic")), 300), "about": "", "url": url, "kind": "",
                    "icon": "Clock", "time": seconds(&start), "owner": ui::clean_line(&plain(text(item, "owner_name")), 100)}))
    });
    rows.collect()
}

/// What the site says went wrong. `None` means that the session has ended.
fn unpack(reply: web::Reply) -> Result<Option<Value>, Fault> {
    let body = reply.json();
    let code = body.as_ref().ok().and_then(|body| body["code"].as_i64());
    if matches!(code, Some(5 | 99991641)) || reply.status == 401 {
        return Ok(None);
    }
    if !reply.ok() {
        return Err(reply.success().err().unwrap_or_default().into());
    }
    let mut body = body?;
    if code != Some(0) {
        let said = ui::clean_line(text(&body, "msg"), 200);
        return Err(format!("The site refused this: {}", if said.is_empty() { "no reason was given" } else { &said }).into());
    }
    Ok(Some(body["data"].take()))
}

/// Whether `url` belongs to the site the session is from.
fn own(url: &Url, domain: &str) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(|host| host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.')))
}

impl Lark {
    fn domain(&self) -> Result<&str, Fault> {
        self.domain.as_deref().map_err(Clone::clone)
    }

    async fn session(&self, ctx: &ExtensionContext) -> Result<String, Fault> {
        Ok(text(&secrets::load(ctx, SESSIONS).await?, self.domain()?).to_owned())
    }

    async fn forget(&self, ctx: &ExtensionContext) -> Result<(), Fault> {
        let domain = self.domain()?.to_owned();
        let forget = move |all: &mut Value| {
            if let Some(all) = all.as_object_mut() {
                all.remove(&domain);
            }
            Ok(())
        };
        Ok(secrets::update(ctx, SESSIONS, forget).await?)
    }

    fn rows_request(&self, screen: &Value) -> Result<web::Request, Fault> {
        let (domain, query, count) = (self.domain()?, enc(text(screen, "query").trim()), self.count);
        let site = if screen["kind"] == "minutes" { format!("https://tenant.{domain}") } else { format!("https://www.{domain}") };
        let path = match (screen["kind"] == "minutes", query.is_empty()) {
            (false, true) => format!("space/api/explorer/recent/list/?length={count}"),
            (false, false) => format!("space/api/search/refine_search/?offset=0&count=15&query={query}"),
            (true, true) => format!("minutes/api/space/list?space_name=1&rank=1&asc=false&language=en_us&size={count}"),
            (true, false) => format!("minutes/api/search?suggestion_limit=5&size=15&offset=0&total_limit=true&language=en_us&query={query}"),
        };
        Ok(web::Request::get(format!("{site}/{path}")).header("Referer", site))
    }

    /// Shows a code and starts to wait for the phone.
    async fn show_code(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let domain = self.domain()?;
        let code = new_code(domain).await?;
        let id = kit::new_id()?;
        let state = Arc::new(Mutex::new(Wait { token: code.token.clone(), ..Wait::default() }));
        WAITING.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), state.clone());
        self.stop_waiting(screen);
        ctx.spawn(wait(ctx.clone(), domain.to_owned(), code, id.clone(), state))?;
        screen["wait"] = json!(id);
        screen["polls"] = json!(true);
        screen["server"] = json!(false);
        self.look(screen);
        Ok(())
    }

    fn stop_waiting(&self, screen: &mut Value) {
        WAITING.lock().unwrap_or_else(|e| e.into_inner()).remove(text(screen, "wait"));
        screen["wait"] = Value::Null;
        screen["polls"] = json!(false);
        screen["server"] = json!(true);
    }

    /// Copies the state of the sign-in into the screen.
    fn look(&self, screen: &mut Value) -> Option<Wait> {
        let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner()).get(text(screen, "wait")).cloned()?;
        let now = waiting.lock().unwrap_or_else(|e| e.into_inner()).clone();
        screen["token"] = json!(now.token);
        screen["said"] = json!(match &now {
            Wait { failed: Some(why), .. } => format!("{} Refresh the code to try again.", ui::escape_markdown(why)),
            Wait { canceled: true, .. } => "The sign-in was canceled on the phone. Refresh the code to try again.".into(),
            Wait { scanned: true, .. } => "Scanned. Confirm the sign-in on your phone.".into(),
            _ => "Open Lark or Feishu on your phone and scan this code.".into(),
        });
        Some(now)
    }

    async fn fetch(&self, ctx: &ExtensionContext, screen: &mut Value, session: &str) -> Result<(), Fault> {
        let reply = self.rows_request(screen)?.header("Cookie", format!("session={session}")).timeout(20).send().await?;
        let Some(data) = unpack(reply)? else {
            self.forget(ctx).await?;
            screen["ended"] = json!(true);
            return self.show_code(ctx, screen).await;
        };
        let recent = text(screen, "query").trim().is_empty();
        screen["rows"] = json!(if screen["kind"] == "minutes" { minutes(&data, recent) } else { documents(&data, recent) });
        screen["recent"] = json!(recent);
        screen["ended"] = Value::Null;
        Ok(())
    }

    /// The cookies that a change to the minutes needs: the page of the user sets them, after it
    /// has sent the browser on once or twice.
    async fn minutes_cookies(&self, session: &str) -> Result<(String, String), Fault> {
        let domain = self.domain()?;
        let mut url = Url::parse(&format!("https://tenant.{domain}/minutes/me")).map_err(|_| "Invalid address")?;
        let mut kept = vec![("session".to_owned(), session.to_owned())];
        for _ in 0..5 {
            let header = kept.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
            let reply = web::Request::get(url.as_str()).header("Cookie", header.as_str()).send().await?;
            for name in ["bv_csrf_token", "m_e09b70"] {
                if let Some(value) = cookie(&reply, name) {
                    kept.retain(|(known, _)| known != name);
                    kept.push((name.to_owned(), value));
                }
            }
            if let Some((_, token)) = kept.iter().find(|(name, _)| name == "bv_csrf_token") {
                let header = kept.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
                return Ok((header, token.clone()));
            }
            let next = reply.header("location").and_then(|place| url.join(place).ok()).filter(|next| own(next, domain));
            let Some(next) = next else { break };
            url = next;
        }
        Err("The site did not allow this change. Open the minutes in the browser once, then try again.".into())
    }

    async fn remove(&self, ctx: &ExtensionContext, screen: &Value, id: &str) -> Result<(), Fault> {
        let (domain, session) = (self.domain()?, self.session(ctx).await?);
        let request = if screen["kind"] == "minutes" {
            let (cookies, token) = self.minutes_cookies(&session).await?;
            let site = format!("https://tenant.{domain}");
            let fields = vec![("object_tokens".into(), id.into()), ("space_name".into(), "1".into())];
            let request = web::Request::new(Method::POST, format!("{site}/minutes/api/space/remove")).body(web::Body::Form(fields));
            request.header("Referer", site).header("Bv-Csrf-Token", token).header("Cookie", cookies)
        } else {
            let site = format!("https://www.{domain}");
            let fields = vec![("obj_token".into(), id.into())];
            let request = web::Request::new(Method::POST, format!("{site}/space/api/explorer/recent/delete/")).body(web::Body::Form(fields));
            request.header("Referer", site).header("Cookie", format!("session={session}"))
        };
        // The list is loaded again afterwards and shows the sign-in if the session has ended.
        unpack(request.send().await?)?.ok_or("Your session has ended. Press Refresh to sign in again.")?;
        Ok(())
    }

    fn draw_code(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = if screen["ended"] == true { "Your Session Has Ended" } else { "Sign In" };
        let code = match picture(text(screen, "token")) {
            Ok(code) => format!("![QR code]({code})"),
            Err(why) => why,
        };
        let actions = vec![view.action("Refresh QR Code", "code", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        ("Sign In".into(), kit::page(&format!("# {title}\n\n{}\n\n{code}", text(screen, "said")), actions))
    }

    fn draw_rows(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let minutes = screen["kind"] == "minutes";
        let again = refresh(view);
        let leave = view.action("Sign Out", "leave", Value::Null);
        let mut rows = vec![];
        for (index, row) in array(&screen["rows"]).iter().enumerate() {
            let url = text(row, "url");
            let mut actions = vec![view.action("Open in Browser", "open", url), copy(view, "Copy URL", url, "Address copied")];
            if screen["recent"] == true && !text(row, "id").is_empty() {
                let title = if minutes { "Remove from Recent Minutes" } else { "Remove from Recent Documents" };
                actions.push(danger(view, title, "remove", json!({"id": row["id"], "name": row["name"]})));
            }
            actions.extend([again.clone(), leave.clone()]);
            let notes = vec![kit::tag(text(row, "kind"), "blue"), kit::note(text(row, "owner")), kit::note(text(row, "time"))];
            let mut item = kit::row(&format!("r{index}"), text(row, "name"), text(row, "about"), notes, actions);
            item["props"]["icon"] = row["icon"].clone();
            rows.push(item);
        }
        let recent = screen["recent"] == true;
        let children = if rows.is_empty() {
            let (title, body) = match recent {
                true => ("Nothing Recent", "What you open in Lark appears here. Type to search."),
                false => ("Nothing Found", "Try other words."),
            };
            vec![ui::empty("List.EmptyView", title, body, &[again, leave])]
        } else {
            let title = match (recent, minutes) {
                (true, true) => "Recent Minutes",
                (true, false) => "Recent Documents",
                _ => "Search Results",
            };
            vec![ui::section(title, rows)]
        };
        let (title, hint) = if minutes { ("Search Minutes", "Search minutes") } else { ("Search Documents", "Search documents") };
        (title.into(), kit::list(children, kit::searched(hint, false)))
    }
}

impl App for Lark {
    fn home(&self, command: &str) -> Value {
        json!({"kind": if command == "search-minutes" { "minutes" } else { "docs" }, "server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.domain()?;
        if screen["wait"].is_string() {
            let now = self.look(screen);
            if now.as_ref().is_some_and(|now| !now.signed_in) {
                return Ok(());
            }
            self.stop_waiting(screen);
        }
        let session = self.session(ctx).await?;
        match session.is_empty() {
            true => self.show_code(ctx, screen).await,
            false => self.fetch(ctx, screen, &session).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["wait"].is_string() { self.draw_code(screen, view) } else { self.draw_rows(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "code" => {
                self.show_code(ctx, screen).await?;
                Ok(After::Redraw)
            }
            "remove" => {
                let question = format!("\"{}\" leaves the recent list of your account on every device. It is not deleted.", text(&data, "name"));
                if !kit::confirm(ctx, "Remove from the recent list?", &question, "Remove").await? {
                    return Ok(After::Redraw);
                }
                self.remove(ctx, screen, text(&data, "id")).await?;
                Ok(After::Changed("Removed from the recent list".into()))
            }
            "leave" => {
                if !kit::confirm(ctx, "Sign out of Lark?", "Tezbar forgets your session. You sign in again with a QR code.", "Sign Out").await? {
                    return Ok(After::Redraw);
                }
                self.forget(ctx).await?;
                Ok(After::Changed("Signed out".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if op == "extension:dispose-session" {
        let ids: Vec<&str> = array(&state["stack"]).iter().map(|screen| text(screen, "wait")).collect();
        WAITING.lock().unwrap_or_else(|e| e.into_inner()).retain(|id, _| !ids.contains(&id.as_str()));
    }
    let count = text(preferences, "recentListCount").trim().parse().ok().filter(|count| *count > 0).unwrap_or(15);
    let lark = Lark { domain: domain(preferences), count: count.min(100) };
    kit::serve(&lark, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_domain_wins_and_must_be_one() {
        let of = |kind: &str, own: &str| domain(&json!({"type": kind, "selfHostedDomain": own})).ok();
        assert_eq!(of("lark", "").as_deref(), Some("larksuite.com"));
        assert_eq!(of("feishu", " https://www.MyCompany.com/ ").as_deref(), Some("mycompany.com"));
        for bad in ["localhost", "a.b/c", "a..b", "a.b:80", "x@a.b", "-a.b", "a b.c"] {
            assert_eq!(of("lark", bad), None, "{bad}");
        }
        assert_eq!(of("self-hosted", ""), None);
        assert_eq!(of("", ""), None);
    }

    #[test]
    fn a_session_only_goes_to_its_own_site() {
        let own = |url: &str| own(&Url::parse(url).unwrap(), "feishu.cn");
        assert!(own("https://tenant.feishu.cn/x") && own("https://feishu.cn/"));
        assert!(!own("https://evilfeishu.cn/") && !own("http://www.feishu.cn/") && !own("https://feishu.cn.example.com/"));
    }

    #[test]
    fn titles_lose_marks_but_not_text() {
        assert_eq!(plain("<em>Plan</em> A &lt;b&gt; &amp; 1 &#x41;"), "Plan A <b> & 1 A");
        assert_eq!(plain("a < b"), "a < b");
        assert_eq!(plain("a <b"), "a <b");
    }

    #[test]
    fn old_addresses_are_rewritten_once() {
        assert_eq!(current_address("https://a.feishu.cn/space/doc/x"), "https://a.feishu.cn/docs/x");
        assert_eq!(current_address("https://a.feishu.cn/space/docx/x"), "https://a.feishu.cn/docx/x");
        assert_eq!(current_address("https://a.feishu.cn/wiki/x"), "https://a.feishu.cn/wiki/x");
    }

    #[test]
    fn emoji_are_read_from_their_codes() {
        assert_eq!(emoji(r#"{"type":1,"key":"1f468-200d-1f4bb"}"#).as_deref(), Some("\u{1f468}\u{200d}\u{1f4bb}"));
        for bad in ["", "{}", r#"{"type":2,"key":"1f600"}"#, r#"{"type":1,"key":"zz"}"#, r#"{"type":1,"key":"41"}"#, r#"{"type":1,"key":""}"#] {
            assert_eq!(emoji(bad), None, "{bad}");
        }
    }

    #[test]
    fn documents_keep_the_order_of_the_site() {
        let node = |name: &str, url: &str| json!({"name": name, "url": url, "type": 3, "owner_id": "u", "activity_time": 1700000000, "extra": {"parent_folder_name": "F"}});
        let data = json!({"node_list": ["b", "a", "bad", "gone", 1], "entities": {
            "nodes": {"a": node("", "https://x.example/a"), "b": node("B", "https://x.example/b"), "bad": node("C", "file:///x")}, "users": {"u": {"name": "Someone"}}}});
        let rows = documents(&data, true);
        assert_eq!(rows.iter().map(|row| text(row, "id")).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!((text(&rows[0], "kind"), text(&rows[0], "owner"), text(&rows[0], "about")), ("Sheet", "Someone", "F"));
        let wiki = json!({"tokens": ["a"], "entities": {"objs": {"a": {"title": "<em>T</em>", "url": "", "type": 2, "wiki_infos": [{"wiki_url": "https://x.example/wiki/1"}]}}}});
        let rows = documents(&wiki, false);
        assert_eq!((text(&rows[0], "name"), text(&rows[0], "kind"), text(&rows[0], "url")), ("T", "Wiki", "https://x.example/wiki/1"));
        assert!(documents(&json!(null), true).is_empty());
    }

    #[test]
    fn answers_say_when_a_session_ended() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        assert_eq!(unpack(reply(200, r#"{"code":0,"data":{"a":1}}"#)), Ok(Some(json!({"a": 1}))));
        assert_eq!(unpack(reply(200, r#"{"code":5,"msg":"Login Required"}"#)), Ok(None));
        assert_eq!(unpack(reply(401, r#"{"code":99991641}"#)), Ok(None));
        assert!(unpack(reply(200, r#"{"code":7,"msg":"No"}"#)).unwrap_err().message.ends_with("No"));
        assert!(unpack(reply(500, "")).is_err() && unpack(reply(200, "<html>")).is_err());
    }

    #[test]
    fn the_code_is_a_picture() {
        let data = picture("token").unwrap();
        let bytes = STANDARD.decode(data.trim_start_matches("data:image/png;base64,")).unwrap();
        assert!(bytes.starts_with(b"\x89PNG") && bytes.len() < 20_000);
    }
}
