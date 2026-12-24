//! Short.io: create, find, edit and delete short links on your own domains.
use crate::shared::{self, list, ACTION, MORE, RUN};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.short.io";
const SITE: &str = "https://short.io";
const CONNECT: &str = "https://app.short.io/domains/connect";
const TITLE: &str = "Short.io";
const STORE: &str = "settings";
const TRAY: &str = "links";
/// The most that Short.io returns at once.
const PAGE: usize = 150;
const MAX_LINKS: usize = 450;
/// The app allows 128 menu entries; each link needs seven.
const MENU_LINKS: usize = 15;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(key) = shared::api_key(payload, "apiKey") else {
        return if op == ACTION {
            shared::open_settings(ctx).await
        } else {
            let text = "Create a secret key at app.short.io under Integrations & API, leave \"public key\" off, \
                        and paste it into the extension settings.";
            Ok(shared::setup(state, TITLE, text))
        };
    };
    match op {
        RUN if command == "search-links-menu-bar" => {
            show_menu(ctx, &key).await?;
            Ok(sdk::no_view("Your short links are in the menu bar"))
        }
        RUN => {
            *state = json!({});
            match command {
                "shorten-link" => open_shorten(ctx, &key, payload, state, None).await,
                "search-links" => open_links(ctx, &key, state, None).await,
                _ => open_domains(ctx, &key, state).await,
            }
            Ok(render(state))
        }
        MORE if state["screen"] == "links" => more_links(&key, state).await,
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &key, payload, state, &verb, data).await,
            None => Ok(render(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

async fn act(
    ctx: &ExtensionContext,
    key: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
    data: Value,
) -> CoreResult {
    let text = data.as_str().unwrap_or_default();
    let form = &payload["formValues"];
    match verb {
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "paste" => return shared::paste(ctx, text).await.map(|_| sdk::unchanged()),
        "settings" => return shared::open_settings(ctx).await,
        "links" => {
            let domain = state["domain"].clone();
            open_links(ctx, key, state, Some(domain)).await;
        }
        "pick" => {
            let picked = ui::text(form, "value");
            let domain = list(&state["domains"]).iter().find(|d| id_text(d) == picked).cloned();
            if let Some(domain) = domain {
                let id = domain["id"].clone();
                sdk::update_store(ctx, STORE, move |s| {
                    s["searchDomain"] = id;
                    Ok(())
                })
                .await?;
                open_links(ctx, key, state, Some(domain)).await;
            }
        }
        "domains" => open_domains(ctx, key, state).await,
        "shorten-form" => {
            let domain = (!data.is_null()).then_some(data);
            open_shorten(ctx, key, payload, state, domain).await;
        }
        "shorten" => {
            for name in ["link", "slug", "title"] {
                state[name] = json!(ui::text(form, name).trim());
            }
            return shorten(ctx, key, state).await;
        }
        "default" => {
            save_default(ctx, &data).await?;
            state["default"] = data["hostname"].clone();
            let note = format!("{} is now used for new links", ui::text(&data, "hostname"));
            return Ok(shared::with_toast(render(state), "Default domain set", &note, true));
        }
        "domain-form" => {
            state["back"] = state["screen"].clone();
            state["screen"] = json!("add-domain");
            state["error"] = Value::Null;
        }
        "add-domain" => {
            let host = ui::text(form, "hostname").trim().to_owned();
            state["hostname"] = json!(host);
            state["hideReferer"] = json!(form["hideReferer"] != false);
            let named = shared::web_url(&host).filter(|u| u.path() == "/" && u.port().is_none() && u.query().is_none());
            let Some(named) = named.as_ref().and_then(Url::host_str) else {
                state["error"] = json!("Enter only a domain name, for example go.example.com");
                return Ok(render(state));
            };
            let body = json!({"hostname": named, "hideReferer": state["hideReferer"]});
            if let Err(reason) = call(key, Method::POST, "/domains", Some(body)).await {
                state["error"] = json!(reason);
                return Ok(render(state));
            }
            if state["back"] == "shorten" {
                open_shorten(ctx, key, payload, state, None).await;
            } else {
                open_domains(ctx, key, state).await;
            }
            let note = "Point its DNS records to Short.io to finish the setup";
            return Ok(shared::with_toast(render(state), "Domain added", note, true));
        }
        "edit-form" => {
            state["editing"] = data;
            state["screen"] = json!("edit");
            state["error"] = Value::Null;
        }
        "update" => return update(ctx, key, form, state).await,
        "delete" => return delete(ctx, key, &data, state).await,
        "back" => {
            let target = if state["screen"] == "edit" { json!("links") } else { state["back"].clone() };
            state["error"] = Value::Null;
            state["screen"] = target;
        }
        // Refresh: whichever list is on screen.
        _ => match state["screen"].as_str() {
            Some("links") => {
                let domain = state["domain"].clone();
                open_links(ctx, key, state, Some(domain)).await;
            }
            Some("domains") => open_domains(ctx, key, state).await,
            _ => open_shorten(ctx, key, payload, state, None).await,
        },
    }
    Ok(render(state))
}

// --- Service --------------------------------------------------------------------------------

async fn call(key: &str, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let mut request = web::Request::new(method, format!("{API}{path}"))
        .header("Authorization", key)
        .header("Accept", "application/json");
    if let Some(body) = body {
        request = request.body(web::Body::Json(body));
    }
    let reply = request.send().await?;
    if !reply.ok() {
        // Short.io explains refused input ("this path is taken") in the body.
        let explained = matches!(reply.status, 400 | 402 | 404 | 409 | 422).then(|| reply.json().ok()).flatten();
        if let Some(text) = explained.and_then(|body| complaint(&body)) {
            return Err(text.replace(key, "***"));
        }
        return match reply.success() {
            Err(reason) => Err(reason),
            Ok(_) => Err("Short.io refused the request".into()),
        };
    }
    let data = reply.json()?;
    match complaint(&data) {
        Some(text) if data["shortURL"].is_null() => Err(text.replace(key, "***")),
        _ => Ok(data),
    }
}

fn complaint(body: &Value) -> Option<String> {
    let text = body["message"].as_str().or_else(|| body["error"].as_str())?;
    let text = ui::clean_line(text, 300);
    (!text.is_empty()).then_some(text)
}

fn pick(source: &Value, names: &[&str]) -> Value {
    names.iter().map(|name| ((*name).to_owned(), source[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

fn id_text(domain: &Value) -> String {
    domain["id"].as_i64().map(|id| id.to_string()).unwrap_or_default()
}

async fn domains(key: &str) -> Result<Vec<Value>, String> {
    let reply = call(key, Method::GET, "/api/domains", None).await?;
    let all = reply.as_array().ok_or("Short.io sent an unexpected answer")?;
    let names = ["id", "hostname", "title", "TeamId", "linkType", "setupType", "createdAt", "updatedAt"];
    Ok(all.iter().filter(|d| d["id"].is_i64() && d["hostname"].is_string()).take(100).map(|d| pick(d, &names)).collect())
}

/// One page of links, and the token of the next page.
async fn links(key: &str, domain: &Value, token: &str) -> Result<(Vec<Value>, Value), String> {
    let id = id_text(domain);
    let mut path = format!("/api/links?domain_id={id}&limit={PAGE}");
    if token.is_empty() {
        path.push_str("&offset=0");
    } else {
        path.push_str(&format!("&pageToken={}", sdk::encode_component(token)));
    }
    let reply = call(key, Method::GET, &path, None).await?;
    let all = reply["links"].as_array().ok_or("Short.io sent an unexpected answer")?;
    let names = ["idString", "id", "shortURL", "originalURL", "title", "path", "source", "createdAt", "updatedAt"];
    let rows = all.iter().filter(|l| l["shortURL"].is_string()).map(|l| pick(l, &names)).collect();
    Ok((rows, reply["nextPageToken"].clone()))
}

fn link_id(link: &Value) -> Option<&str> {
    let id = link["idString"].as_str().or_else(|| link["id"].as_str())?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))).then_some(id)
}

async fn saved_default(ctx: &ExtensionContext) -> Option<Value> {
    let store = sdk::read_store(ctx, STORE).await.ok()?;
    store["defaultDomain"]["hostname"].is_string().then(|| store["defaultDomain"].clone())
}

async fn save_default(ctx: &ExtensionContext, domain: &Value) -> Result<(), String> {
    let domain = pick(domain, &["id", "hostname"]);
    sdk::update_store(ctx, STORE, move |store| {
        store["defaultDomain"] = domain;
        Ok(())
    })
    .await
    .map(|_| ())
}

/// The chosen default domain, or the account's first one, which becomes the default.
async fn default_domain(ctx: &ExtensionContext, key: &str) -> Result<Option<Value>, String> {
    if let Some(saved) = saved_default(ctx).await {
        return Ok(Some(saved));
    }
    let Some(first) = domains(key).await?.into_iter().next() else { return Ok(None) };
    save_default(ctx, &first).await?;
    Ok(Some(first))
}

// --- Screens: loading -----------------------------------------------------------------------

async fn open_shorten(ctx: &ExtensionContext, key: &str, payload: &Value, state: &mut Value, domain: Option<Value>) {
    let back = if state["screen"] == "domains" { json!("domains") } else { Value::Null };
    let found = match domain {
        Some(domain) => Ok(Some(domain)),
        None => default_domain(ctx, key).await,
    };
    let mut link = String::new();
    if payload["preferences"]["authFetchLink"] != false {
        let selected = shared::selected_text(ctx).await.and_then(|text| shared::web_url(&text));
        let url = match selected {
            Some(url) => Some(url),
            None => shared::clipboard_text(ctx).await.and_then(|text| shared::web_url(&text)),
        };
        link = url.map(String::from).unwrap_or_default();
    }
    let kept = state["domains"].take();
    let default = state["default"].take();
    *state = json!({
        "screen": "shorten", "back": back, "link": link, "slug": "", "title": "", "domains": kept, "default": default,
    });
    match found {
        Ok(domain) => state["domain"] = domain.unwrap_or_default(),
        Err(reason) => state["failure"] = json!(reason),
    }
}

async fn open_domains(ctx: &ExtensionContext, key: &str, state: &mut Value) {
    *state = json!({"screen": "domains"});
    match domains(key).await {
        Ok(all) => {
            let saved = saved_default(ctx).await.unwrap_or_default();
            let first = all.first().map(|d| d["hostname"].clone()).unwrap_or_default();
            state["default"] = if saved["hostname"].is_string() { saved["hostname"].clone() } else { first };
            state["domains"] = json!(all);
        }
        Err(reason) => state["failure"] = json!(reason),
    }
}

async fn open_links(ctx: &ExtensionContext, key: &str, state: &mut Value, domain: Option<Value>) {
    let mut known = list(&state["domains"]).to_vec();
    *state = json!({"screen": "links", "links": []});
    if known.is_empty() {
        match domains(key).await {
            Ok(all) => known = all,
            Err(reason) => {
                state["failure"] = json!(reason);
                return;
            }
        }
    }
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let by_id = |id: &Value| known.iter().find(|d| !id.is_null() && d["id"] == *id).cloned();
    let chosen = domain
        .filter(|d| d["id"].is_i64())
        .or_else(|| by_id(&store["searchDomain"]))
        .or_else(|| by_id(&store["defaultDomain"]["id"]))
        .or_else(|| known.first().cloned());
    state["domains"] = json!(known);
    let Some(chosen) = chosen else { return };
    state["domain"] = chosen.clone();
    match links(key, &chosen, "").await {
        Ok((rows, next)) => {
            // The menu lists the same domain, so give it the fresh rows too.
            if menu().domain.as_ref() == Some(&chosen["id"]) {
                let _ = publish_menu(ctx, &chosen["id"], &rows, Some(key)).await;
            }
            state["links"] = json!(rows);
            state["next"] = next;
        }
        Err(reason) => state["failure"] = json!(reason),
    }
}

async fn more_links(key: &str, state: &mut Value) -> CoreResult {
    let token = ui::text(state, "next").to_owned();
    if token.is_empty() {
        return Ok(sdk::unchanged());
    }
    match links(key, &state["domain"], &token).await {
        Ok((rows, next)) => {
            let mut all = list(&state["links"]).to_vec();
            all.extend(rows);
            state["next"] = if all.len() < MAX_LINKS { next } else { Value::Null };
            all.truncate(MAX_LINKS);
            state["links"] = json!(all);
            Ok(render(state))
        }
        Err(reason) => Ok(ui::toast("Could not load more links", &reason, false)),
    }
}

// --- Changes --------------------------------------------------------------------------------

async fn shorten(ctx: &ExtensionContext, key: &str, state: &mut Value) -> CoreResult {
    let Some(link) = shared::web_url(ui::text(state, "link")) else {
        state["error"] = json!("Enter a web address, for example https://example.com/page");
        return Ok(render(state));
    };
    let slug = ui::text(state, "slug").to_owned();
    let mut body = json!({"domain": state["domain"]["hostname"], "originalURL": link.as_str()});
    if !slug.is_empty() {
        body["path"] = json!(slug);
    }
    if !ui::text(state, "title").is_empty() {
        body["title"] = state["title"].clone();
    }
    let reply = match call(key, Method::POST, "/links", Some(body)).await {
        Ok(reply) => reply,
        Err(reason) => {
            state["error"] = json!(reason);
            return Ok(render(state));
        }
    };
    let Some(short) = reply["shortURL"].as_str().map(str::to_owned) else {
        state["error"] = json!("Short.io did not return the new link. Check Search Links before trying again.");
        return Ok(render(state));
    };
    state["screen"] = json!("done");
    state["short"] = json!(short);
    state["original"] = json!(link.as_str());
    // Short.io answers with the existing link when the address was shortened before.
    state["reused"] = json!(reply["duplicate"] == true || (!slug.is_empty() && reply["path"].as_str().is_some_and(|p| p != slug)));
    let copied = sdk::copy(ctx, &short).await.and_then(|r| ui::checked(r, "")).is_ok();
    let reply = render(state);
    Ok(if copied {
        shared::with_toast(reply, "Link created", "Copied to the clipboard", true)
    } else {
        shared::with_toast(reply, "Link created", "It could not be copied. Use Copy Short Link.", false)
    })
}

async fn update(ctx: &ExtensionContext, key: &str, form: &Value, state: &mut Value) -> CoreResult {
    let (link, slug, title) = (ui::text(form, "link").trim(), ui::text(form, "slug").trim(), ui::text(form, "title").trim());
    state["editing"]["originalURL"] = json!(link);
    let previous = ui::text(&state["editing"], "path").to_owned();
    state["editing"]["path"] = json!(slug);
    state["editing"]["title"] = json!(title);
    let Some(url) = shared::web_url(link) else {
        state["error"] = json!("Enter a web address, for example https://example.com/page");
        return Ok(render(state));
    };
    let Some(id) = link_id(&state["editing"]).map(str::to_owned) else {
        return Err("This link has no usable id. Refresh the list and try again.".into());
    };
    let path = if slug.is_empty() { previous.as_str() } else { slug };
    let body = json!({"allowDuplicates": false, "originalURL": url.as_str(), "path": path, "title": title});
    if let Err(reason) = call(key, Method::POST, &format!("/links/{id}"), Some(body)).await {
        state["error"] = json!(reason);
        return Ok(render(state));
    }
    let domain = state["domain"].clone();
    open_links(ctx, key, state, Some(domain)).await;
    Ok(shared::with_toast(render(state), "Link updated", "", true))
}

async fn delete(ctx: &ExtensionContext, key: &str, link: &Value, state: &mut Value) -> CoreResult {
    let id = link_id(link).ok_or("This link has no usable id. Refresh the list and try again.")?;
    let note = format!("{} will stop working. This cannot be undone.", shared::brief(ui::text(link, "shortURL")));
    if !shared::confirm(ctx, "Delete this short link?", &note, "Delete Link").await? {
        return Ok(sdk::unchanged());
    }
    match call(key, Method::DELETE, &format!("/links/{id}"), None).await {
        Ok(reply) if reply["success"] != false => {
            let domain = state["domain"].clone();
            open_links(ctx, key, state, Some(domain)).await;
            Ok(shared::with_toast(render(state), "Link deleted", "", true))
        }
        Ok(_) => Ok(ui::toast("Could not delete the link", "Short.io refused the request", false)),
        Err(reason) => Ok(ui::toast("Could not delete the link", &reason, false)),
    }
}

// --- Screens: drawing -----------------------------------------------------------------------

fn render(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let data = state.clone();
    let root = match data["screen"].as_str() {
        _ if data["failure"].is_string() => failure(&mut view, &data),
        Some("links") => links_view(&mut view, &data),
        Some("domains") => domains_view(&mut view, &data),
        Some("done") => done_view(&mut view, &data),
        Some("edit") => edit_form(&mut view, &data),
        Some("add-domain") => domain_form(&mut view, &data),
        _ => shorten_form(&mut view, &data),
    };
    shared::finish(view, state, TITLE, root)
}

fn general(view: &mut ui::View) -> Vec<String> {
    vec![view.action("Go to Short.io", "open", SITE), view.action("Open Settings", "settings", Value::Null)]
}

fn failure(view: &mut ui::View, data: &Value) -> Value {
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    ids.extend(general(view));
    let empty = ui::empty("List.EmptyView", "Could not load from Short.io", ui::text(data, "failure"), &ids);
    ui::node("List", json!({"actionIds": ids}), vec![empty])
}

fn field(id: &str, title: &str, value: &str, placeholder: &str, required: bool) -> Value {
    let props = json!({"id": id, "title": title, "value": value, "placeholder": placeholder, "required": required});
    ui::node("Form.TextField", props, vec![])
}

fn form(ids: Vec<String>, back: Option<String>, mut fields: Vec<Value>, data: &Value) -> Value {
    if let Some(error) = data["error"].as_str() {
        fields.push(ui::node("Form.Description", json!({"title": "Problem", "text": error}), vec![]));
        if let Some(first) = fields.iter_mut().find(|f| f["type"] == "Form.TextField") {
            first["props"]["error"] = json!(error);
        }
    }
    let mut props = json!({"actionIds": ids});
    if let Some(back) = back {
        props["backActionId"] = json!(back);
    }
    ui::node("Form", props, fields)
}

fn shorten_form(view: &mut ui::View, data: &Value) -> Value {
    let Some(host) = data["domain"]["hostname"].as_str() else {
        let mut ids = vec![
            view.action("Add Domain", "domain-form", Value::Null),
            view.action("Connect a Domain on Short.io", "open", CONNECT),
            view.action("Refresh", "refresh", Value::Null),
        ];
        ids.extend(general(view));
        let empty = ui::empty("List.EmptyView", "Your account has no domain", "Short links need one. Add it first.", &ids);
        return ui::node("List", json!({"actionIds": ids}), vec![empty]);
    };
    let mut ids = vec![view.submit("Shorten Link", "shorten", Value::Null)];
    ids.extend(general(view));
    let back = (data["back"] == "domains").then(|| view.callback("domains", Value::Null));
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Domain", "text": host}), vec![]),
        field("link", "Original link", ui::text(data, "link"), "https://example.com/page", true),
        field("slug", "Slug", ui::text(data, "slug"), "Optional", false),
        field("title", "Title", ui::text(data, "title"), "Optional", false),
    ];
    form(ids, back, fields, data)
}

fn done_view(view: &mut ui::View, data: &Value) -> Value {
    let short = ui::text(data, "short");
    let ids = vec![
        view.action("Copy Short Link", "copy", short),
        view.action("Paste Short Link", "paste", short),
        view.action("Open Short Link", "open", short),
        view.action("Shorten Another Link", "shorten-form", data["domain"].clone()),
    ];
    let note = if data["reused"] == true {
        "\n\nThis address already had a short link, so Short.io returned the existing one."
    } else {
        ""
    };
    let markdown = format!(
        "# {}\n\nLeads to {}{note}",
        ui::escape_markdown(short),
        ui::escape_markdown(&shared::brief(ui::text(data, "original"))),
    );
    let mut props = json!({"markdown": markdown, "actionIds": ids});
    if data["back"] == "domains" {
        props["backActionId"] = json!(view.callback("domains", Value::Null));
    }
    ui::node("Detail", props, vec![])
}

fn edit_form(view: &mut ui::View, data: &Value) -> Value {
    let link = &data["editing"];
    let mut ids = vec![view.submit("Update Link", "update", Value::Null)];
    ids.extend(general(view));
    let back = view.callback("back", Value::Null);
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Short link", "text": ui::text(link, "shortURL")}), vec![]),
        field("link", "Original link", ui::text(link, "originalURL"), "https://example.com/page", true),
        field("slug", "Slug", ui::text(link, "path"), "Leave empty to keep it", false),
        field("title", "Title", ui::text(link, "title"), "Optional", false),
    ];
    form(ids, Some(back), fields, data)
}

fn domain_form(view: &mut ui::View, data: &Value) -> Value {
    let mut ids = vec![view.submit("Add Domain", "add-domain", Value::Null)];
    ids.extend(general(view));
    let back = view.callback("back", Value::Null);
    let hide = json!({
        "id": "hideReferer", "title": "Privacy", "label": "Hide where visitors came from",
        "value": data["hideReferer"] != false,
    });
    let fields = vec![
        field("hostname", "Domain", ui::text(data, "hostname"), "go.example.com", true),
        ui::node("Form.Checkbox", hide, vec![]),
    ];
    form(ids, Some(back), fields, data)
}

fn moment(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// The panel beside a row; empty values are left out.
fn panel(rows: &[(&str, String)]) -> Value {
    let labels = rows
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| {
            let props = json!({"title": title, "text": ui::clean_line(text, 2000)});
            ui::node("List.Item.Detail.Metadata.Label", props, vec![])
        })
        .collect();
    let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), labels);
    detail
}

fn links_view(view: &mut ui::View, data: &Value) -> Value {
    let mut common = vec![view.action("Refresh", "refresh", Value::Null)];
    common.extend(general(view));
    let mut children = vec![];
    let options: Vec<(String, &str)> =
        list(&data["domains"]).iter().map(|d| (id_text(d), ui::text(d, "hostname"))).collect();
    if !options.is_empty() {
        let selected = id_text(&data["domain"]);
        children.push(view.dropdown("Domain", &selected, "pick", options.iter().map(|(id, name)| (id.as_str(), *name))));
    }
    let rows = list(&data["links"]);
    for (index, link) in rows.iter().enumerate() {
        let (short, original) = (ui::text(link, "shortURL"), ui::text(link, "originalURL"));
        let mut ids = vec![view.action("Copy Link", "copy", short), view.action("Open Link", "open", short)];
        if link_id(link).is_some() {
            ids.push(view.action("Edit Link", "edit-form", link.clone()));
            ids.push(view.action("Delete Link", "delete", link.clone()));
        }
        let id = link_id(link).map_or_else(|| format!("row-{index}"), str::to_owned);
        let mut row = ui::list_item(&id, short, "", None, ids);
        row["props"]["keywords"] = json!([original, ui::text(link, "title")]);
        row["children"] = json!([panel(&[
            ("Title", ui::text(link, "title").into()),
            ("Short link", short.into()),
            ("Original link", original.into()),
            ("Source", ui::text(link, "source").into()),
            ("Created", moment(ui::text(link, "createdAt"))),
            ("Updated", moment(ui::text(link, "updatedAt"))),
        ])]);
        children.push(row);
    }
    if rows.is_empty() {
        let (title, note) = if options.is_empty() {
            ("Your account has no domain", "Add one with the command Shorten Link with Domain")
        } else {
            ("No links yet", "This domain has no short links")
        };
        children.push(ui::empty("List.EmptyView", title, note, &common));
    }
    let props = json!({
        "searchBarPlaceholder": "Search links", "isShowingDetail": !rows.is_empty(), "actionIds": common,
        "pagination": {"hasMore": data["next"].is_string(), "pageSize": PAGE},
    });
    ui::node("List", props, children)
}

fn domains_view(view: &mut ui::View, data: &Value) -> Value {
    let mut common =
        vec![view.action("Add Domain", "domain-form", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    common.extend(general(view));
    let rows = list(&data["domains"]);
    let mut children = vec![];
    for domain in rows {
        let host = ui::text(domain, "hostname");
        let ids = vec![
            view.action("Shorten Link", "shorten-form", domain.clone()),
            view.action("Set Default Domain", "default", domain.clone()),
        ];
        let mark = (data["default"] == host).then_some("Default");
        let mut row = ui::list_item(&id_text(domain), host, "", mark, ids);
        row["children"] = json!([panel(&[
            ("Title", ui::text(domain, "title").into()),
            ("Domain", host.into()),
            ("Domain ID", id_text(domain)),
            ("Team ID", domain["TeamId"].as_i64().map(|id| id.to_string()).unwrap_or_default()),
            ("Link type", ui::text(domain, "linkType").into()),
            ("Setup type", ui::text(domain, "setupType").into()),
            ("Created", moment(ui::text(domain, "createdAt"))),
            ("Updated", moment(ui::text(domain, "updatedAt"))),
        ])]);
        children.push(row);
    }
    if rows.is_empty() {
        children.push(ui::empty("List.EmptyView", "Your account has no domain", "Add one to start shortening links", &common));
    }
    let props = json!({
        "searchBarPlaceholder": "Search domains", "isShowingDetail": !rows.is_empty(), "actionIds": common,
    });
    ui::node("List", props, children)
}

// --- Menu bar -------------------------------------------------------------------------------

/// What the menu shows. The key stays in memory only, so it is gone after a restart.
struct Menu {
    domain: Option<Value>,
    links: Vec<Value>,
    key: Option<String>,
}

fn menu() -> MutexGuard<'static, Menu> {
    static MENU: Mutex<Menu> = Mutex::new(Menu { domain: None, links: vec![], key: None });
    MENU.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn show_menu(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let domain = default_domain(ctx, key).await?.ok_or("Your Short.io account has no domain yet. Add one first.")?;
    let (rows, _) = links(key, &domain, "").await?;
    publish_menu(ctx, &domain["id"], &rows, Some(key)).await
}

async fn publish_menu(ctx: &ExtensionContext, domain: &Value, rows: &[Value], key: Option<&str>) -> Result<(), String> {
    let shown: Vec<Value> = rows.iter().take(MENU_LINKS).cloned().collect();
    let items = menu_items(&shown, key.is_some());
    let tray = json!({"resourceId": TRAY, "tooltip": "Short.io links", "icon": "resources/icon.png", "items": items});
    ui::checked(ctx.host("host.tray.set", tray).await?, "Tezbar did not show the menu")?;
    let saved = json!({"domain": domain, "links": shown});
    sdk::update_store(ctx, "menu", move |store| {
        *store = saved;
        Ok(())
    })
    .await?;
    *menu() = Menu { domain: Some(domain.clone()), links: shown, key: key.map(str::to_owned) };
    let lease = ctx.host("host.background.retain", json!({"key": TRAY, "durable": true, "data": {}})).await?;
    if lease["retained"] == false {
        return Err("Tezbar could not keep the menu open".into());
    }
    Ok(())
}

fn menu_items(links: &[Value], can_refresh: bool) -> Vec<Value> {
    let item = |id: String, title: &str| json!({"id": id, "title": ui::clean_line(title, 120)});
    let mut items: Vec<Value> = links
        .iter()
        .take(MENU_LINKS)
        .enumerate()
        .map(|(i, link)| {
            let short = ui::text(link, "shortURL");
            let title = ui::text(link, "title");
            let name = if title.is_empty() { short.to_owned() } else { format!("{short} ({title})") };
            let about = [moment(ui::text(link, "createdAt")), ui::text(link, "source").to_owned()];
            let about: Vec<_> = about.into_iter().filter(|s| !s.is_empty()).collect();
            let mut inner = vec![
                item(format!("copy:{i}"), &format!("Copy {short}")),
                item(format!("open:{i}"), "Open Short Link"),
                item(format!("copy-original:{i}"), &format!("Copy {}", ui::text(link, "originalURL"))),
                item(format!("open-original:{i}"), "Open Original Link"),
            ];
            if !about.is_empty() {
                let mut note = item(format!("about:{i}"), &format!("Created {}", about.join(", ")));
                note["kind"] = json!("section");
                inner.push(note);
            }
            let mut entry = item(format!("link:{i}"), &name);
            entry["kind"] = json!("submenu");
            entry["items"] = json!(inner);
            entry
        })
        .collect();
    if items.is_empty() {
        items.push(json!({"id": "none", "title": "No links", "kind": "section"}));
    }
    items.push(json!({"id": "line", "title": "-", "kind": "separator"}));
    items.push(json!({"id": "search", "title": "Search Links", "commandName": "search-links"}));
    if can_refresh {
        items.push(item("refresh".into(), "Refresh"));
    }
    items.push(item("settings".into(), "Settings"));
    items.push(item("remove".into(), "Remove from Menu Bar"));
    items
}

/// Tezbar started again: show the saved links until a command brings the key and fresh ones.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != TRAY {
        return Err("Unknown Short.io background task".into());
    }
    let saved = sdk::read_store(ctx, "menu").await?;
    publish_menu(ctx, &saved["domain"], list(&saved["links"]), None).await?;
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != TRAY {
        return Err("Unknown Short.io menu".into());
    }
    let action = ui::text(params, "actionId");
    match action {
        "refresh" => {
            let key = menu().key.clone().ok_or("Open Search Links once to refresh this menu")?;
            show_menu(ctx, &key).await?;
        }
        "settings" => return shared::open_settings(ctx).await,
        "remove" => {
            ctx.host("host.tray.remove", json!({"resourceId": TRAY})).await?;
            *menu() = Menu { domain: None, links: vec![], key: None };
            ctx.host("host.background.release", json!({"key": TRAY})).await?;
        }
        _ => {
            let (verb, index) = action.split_once(':').ok_or("Unknown Short.io menu entry")?;
            let link = index.parse().ok().and_then(|i: usize| menu().links.get(i).cloned());
            let link = link.ok_or("This link is no longer in the menu")?;
            match verb {
                "copy" => ui::copy_text(ctx, ui::text(&link, "shortURL"), "").await?,
                "open" => ui::open_url(ctx, ui::text(&link, "shortURL")).await?,
                "copy-original" => ui::copy_text(ctx, ui::text(&link, "originalURL"), "").await?,
                "open-original" => ui::open_url(ctx, ui::text(&link, "originalURL")).await?,
                _ => Value::Null,
            };
        }
    }
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(items: &[Value]) -> usize {
        items.iter().map(|i| 1 + count(list(&i["items"]))).sum()
    }

    #[test]
    fn a_full_menu_fits_the_limit() {
        let link = json!({
            "shortURL": "https://go.example/x", "originalURL": "https://example.com/".to_owned() + &"я".repeat(900),
            "title": "Заголовок 😀", "source": "website", "createdAt": "2026-01-02T03:04:05.000Z",
        });
        let items = menu_items(&vec![link; 400], true);
        assert!(count(&items) <= 128, "{}", count(&items));
        assert_eq!(items[0]["kind"], "submenu");
        assert_eq!(count(&menu_items(&[], false)), 5);
    }

    #[test]
    fn ids_that_could_change_the_request_path_are_refused() {
        assert_eq!(link_id(&json!({"idString": "lnk_1a-B"})), Some("lnk_1a-B"));
        for bad in ["", "../domains", "a/b", "a?b"] {
            assert!(link_id(&json!({"idString": bad})).is_none(), "{bad}");
        }
    }

    #[test]
    fn broken_dates_are_left_out() {
        assert_eq!(moment("yesterday 😀"), "");
        let panel = panel(&[("Created", moment("")), ("Title", "T".into())]);
        assert_eq!(list(&panel["metadata"]["children"]).len(), 1);
    }
}
