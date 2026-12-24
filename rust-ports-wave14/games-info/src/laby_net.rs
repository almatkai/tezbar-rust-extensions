//! Laby.net: Minecraft players, skins and capes.
//!
//! laby.net currently wants a browser check ("Challenge token required", HTTP 428) before it
//! answers questions about players. This client does not try to pass that check. It asks Mojang's
//! public service instead, which knows exact names and the current skin and cape.
use crate::shared::{self, Step};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://laby.net/api/v3";
const SITE: &str = "https://laby.net";
const MOJANG: &str = "https://api.mojang.com/users/profiles/minecraft";
const SESSIONS: &str = "https://sessionserver.mojang.com/session/minecraft/profile";
const HISTORY: usize = 15;

/// `Null` means that laby.net wants a browser.
async fn laby(path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{API}/{path}");
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        if reply.status == 428 {
            return Ok(Value::Null);
        }
        reply.success()?.json()
    };
    shared::cached(&url, shared::age(fresh), load).await
}

/// A UUID with dashes, whichever way it was written.
fn uuid(raw: &Value) -> Option<String> {
    let hex: String = raw.as_str()?.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]).to_lowercase())
}

// ---- Search history ----

async fn searches(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, "searches").await.map_err(|_| "The search history cannot be read")?;
    Ok(shared::list(&store["entries"]).to_vec())
}

async fn change_searches(ctx: &ExtensionContext, uuid: &str, add: Option<Value>) -> Result<(), String> {
    let uuid = uuid.to_owned();
    let change = move |store: &mut Value| {
        let mut entries: Vec<Value> = shared::list(&store["entries"]).iter().filter(|entry| entry["uuid"] != uuid.as_str()).cloned().collect();
        if let Some(entry) = add {
            entries.insert(0, entry);
        }
        entries.truncate(HISTORY);
        store["entries"] = json!(entries);
        Ok(())
    };
    sdk::update_store(ctx, "searches", change).await.map(drop).map_err(|_| "The search history could not be saved".into())
}

// ---- Players ----

/// Players as `{uuid, name}`, and whether only Mojang could be asked.
async fn find(query: &str, fresh: bool) -> Result<(Vec<Value>, bool), String> {
    let data = laby(&format!("search/names/{}", sdk::encode_component(query)), fresh).await?;
    if !data.is_null() {
        let found = shared::list(&data["results"]);
        let known = found.iter().filter_map(|entry| Some(json!({"uuid": uuid(&entry["uuid"])?, "name": shared::show(&entry["name"])})));
        return Ok((known.take(100).collect(), false));
    }
    if !query.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Ok((vec![], true));
    }
    let url = format!("{MOJANG}/{query}");
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        if matches!(reply.status, 204 | 404) {
            return Ok(Value::Null);
        }
        reply.success()?.json()
    };
    let player = shared::cached(&url, shared::age(fresh), load).await?;
    let found = uuid(&player["id"]).map(|id| json!({"uuid": id, "name": shared::show(&player["name"])}));
    Ok((found.into_iter().collect(), true))
}

async fn profiles(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let length = query.chars().count();
    let mut view = ui::View::default();
    let website = view.action("Open laby.net", "open", SITE);
    let (found, heading) = if query.is_empty() {
        let entries = searches(ctx).await?;
        if entries.is_empty() {
            let text = "Type a Minecraft name. Players you open appear here.";
            return Ok(shared::notice(state, view, "Search for a player", text, &[website], None));
        }
        (entries, "Latest Searches".to_owned())
    } else if !(3..=21).contains(&length) {
        return Ok(shared::notice(state, view, "Search for a player", "Names have 3 to 21 characters.", &[website], None));
    } else {
        shared::settle_typing().await;
        let (found, exact) = find(query, fresh).await?;
        let refresh = view.action("Refresh", "refresh", Value::Null);
        if found.is_empty() {
            let text = if exact {
                "laby.net only lets browsers search by part of a name right now, and Mojang knows no player with exactly this name."
            } else {
                "laby.net knows no player with this name."
            };
            let there = view.action("Search on laby.net", "open", format!("{SITE}/@{}", sdk::encode_component(query)));
            return Ok(shared::notice(state, view, "No player found", text, &[refresh, there], None));
        }
        let heading = if exact { "Exact match from Mojang".into() } else { shared::count(found.len(), "result") };
        (found, heading)
    };
    let rows = found
        .iter()
        .filter_map(|entry| {
            let (id, name) = (uuid(&entry["uuid"])?, shared::first(&[shared::show(&entry["name"]), "Unknown name".into()]));
            let mut actions = vec![
                view.action("Show Profile", "push", json!({"v": "profile", "uuid": id, "name": name})),
                view.action("Copy UUID", "copy", id.as_str()),
                view.action("Open on laby.net", "open", format!("{SITE}/@{id}")),
            ];
            if query.is_empty() {
                actions.push(view.action("Remove from Search History", "forget", id.as_str()));
            }
            Some(shared::row(&id, &name, &id, &format!("{SITE}/texture/profile/head/{id}.png?size=32"), &[], &actions))
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search for a username", "actionIds": [website]}), vec![ui::section(&heading, rows)]);
    Ok(shared::finish(state, view, "Minecraft Profiles", root))
}

/// The day of a name change. Old ones are known only by year.
fn changed(entry: &Value) -> String {
    let raw = ui::text(entry, "changed_at");
    let when = shared::utc(raw).map(|time| time.format("%-d %b %Y").to_string()).unwrap_or_else(|| ui::clean_line(raw, 40));
    match when {
        when if when.is_empty() => "first known name".into(),
        when if entry["accurate"] == false => format!("around {when}"),
        when => when,
    }
}

fn gallery(title: &str, textures: &Value, one: impl Fn(&str) -> String) -> String {
    let hashes: Vec<String> = shared::list(textures).iter().map(|texture| shared::id(&texture["image_hash"])).filter(|hash| !hash.is_empty()).collect();
    if hashes.is_empty() {
        return format!("\n### {title}\n\nNone\n");
    }
    // Long collections would make the page slow; the website shows all.
    let shown: Vec<String> = hashes.iter().take(24).map(|hash| one(hash)).collect();
    format!("\n### {title} ({})\n\n{}\n", hashes.len(), shown.join("\n"))
}

fn laby_markdown(profile: &Value, id: &str) -> String {
    let mut out = String::from("### Name History\n\n");
    for entry in shared::list(&profile["name_history"]).iter().rev().take(100) {
        out.push_str(&format!("- {}, {}\n", ui::escape_markdown(&shared::show(&entry["name"])), ui::escape_markdown(&changed(entry))));
    }
    let textures = &profile["textures"];
    out.push_str(&gallery("Skins", &textures["SKIN"], |hash| {
        format!("[![]({API}/render/skin/{hash}.png?shadowBlur=true&width=135&height=120)]({SITE}/skin/{hash})")
    }));
    out.push_str(&gallery("Capes", &textures["CAPE"], |hash| {
        format!("[![]({API}/render/cape/{hash}.png?height=120&user={id})]({SITE}/cape/{hash})")
    }));
    out.push_str(&gallery("Cloaks", &textures["CLOAK"], |hash| format!("[![]({SITE}/texture/{hash}.png)]({SITE}/cloak/{hash})")));
    out
}

/// Skin and cape addresses from Mojang's profile, which hides them in encoded JSON.
fn mojang_textures(profile: &Value) -> Vec<(&'static str, String)> {
    let encoded = shared::list(&profile["properties"]).iter().find(|p| p["name"] == "textures").map(|p| ui::text(p, "value"));
    let textures: Value = encoded
        .and_then(|value| STANDARD.decode(value).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    [("Skin", "SKIN"), ("Cape", "CAPE")]
        .into_iter()
        .map(|(title, key)| (title, shared::picture(&textures["textures"][key]["url"])))
        .filter(|(_, url)| url.starts_with("https://textures.minecraft.net/texture/") && !url.contains(['(', ')']))
        .collect()
}

async fn mojang_markdown(id: &str, fresh: bool) -> Result<(String, String), String> {
    let url = format!("{SESSIONS}/{}", id.replace('-', ""));
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        if matches!(reply.status, 204 | 404) {
            return Err("Mojang knows no player with this ID".into());
        }
        reply.success()?.json()
    };
    let profile = shared::cached(&url, shared::age(fresh), load).await?;
    let mut out = String::from(
        "laby.net only shows name history, older skins, views and badges to browsers right now. \
         This is what Mojang knows. Use Open in Browser for the rest.\n",
    );
    for (title, url) in mojang_textures(&profile) {
        out.push_str(&format!("\n### Current {title}\n\n![]({url})\n"));
    }
    Ok((shared::show(&profile["name"]), out))
}

async fn profile(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let id = uuid(&screen["uuid"]).ok_or("This player has no valid ID")?;
    let data = laby(&format!("user/{id}/profile"), fresh).await?;
    let mut rows = vec![];
    let (name, text) = if data.is_null() {
        mojang_markdown(&id, fresh).await?
    } else {
        let paths = ["views", "badges", "socials"].map(|part| format!("user/{id}/{part}"));
        let (views, badges, socials) = tokio::join!(laby(&paths[0], fresh), laby(&paths[1], fresh), laby(&paths[2], fresh));
        // The profile is the page; these may be missing.
        let (views, badges, socials) = (views.unwrap_or_default(), badges.unwrap_or_default(), socials.unwrap_or_default());
        rows.extend(shared::labels("Detail", &[("Views", shared::int(&views["views"]).map(shared::grouped).unwrap_or_default())]));
        let badges: Vec<(String, &str)> = shared::list(&badges).iter().take(100).map(|badge| (shared::show(&badge["name"]), "blue")).collect();
        rows.extend(shared::tags("Detail", "Badges", &badges));
        for social in shared::list(&socials).iter().take(30) {
            let service = shared::first(&[shared::show(&social["service_name"]), shared::show(&social["service"])]);
            let account = shared::first(&[shared::show(&social["name"]), service.clone()]);
            match shared::link("Detail", &service, &account, ui::text(social, "url")) {
                Some(link) => rows.push(link),
                None => rows.extend(shared::labels("Detail", &[(&service, account)])),
            }
        }
        (shared::show(&data["name"]), laby_markdown(&data, &id))
    };
    let name = shared::first(&[name, shared::show(&screen["name"]), "Unknown name".into()]);
    // The page is worth showing even when the history cannot be saved.
    let kept = change_searches(ctx, &id, Some(json!({"uuid": id, "name": name}))).await;
    let mut view = ui::View::default();
    let actions = [
        view.action("Open in Browser", "open", format!("{SITE}/@{id}")),
        view.action("Copy UUID", "copy", id.as_str()),
        view.action("Open Mojang API", "open", format!("{SESSIONS}/{}", id.replace('-', ""))),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut markdown = format!("# {}\n\nUUID: `{id}`\n\n{text}", ui::escape_markdown(&name));
    if let Err(reason) = kept {
        markdown.push_str(&format!("\n---\n\n{reason}\n"));
    }
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

// ---- Skins and capes ----

async fn textures(state: &mut Value, screen: &Value, kind: &str, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let mut parameters = vec![("order", "most_used")];
    if !query.is_empty() {
        shared::settle_typing().await;
        parameters.push(("input", query));
    }
    let url = shared::address(&format!("{API}/search/textures/{kind}"), &parameters);
    let data = shared::get("laby.net", &url, shared::age(fresh)).await?;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let cells: Vec<Value> = shared::list(&data["results"])
        .iter()
        .take(100)
        .filter_map(|texture| {
            let hash = shared::id(&texture["image_hash"]);
            if hash.is_empty() {
                return None;
            }
            let users = shared::count(shared::int(&texture["use_count"]).unwrap_or(0).max(0) as usize, "user");
            let tags: Vec<String> = shared::list(&texture["top_tags"]).iter().map(shared::show).collect();
            let title = shared::first(&[shared::show(&texture["name"]), tags.join(", "), users.clone()]);
            let page = format!("{SITE}/{kind}/{hash}");
            let actions = [view.action("Open in Browser", "open", page.as_str()), view.action("Copy URL to Clipboard", "copy", page), refresh.clone()];
            let props = json!({
                "id": hash, "title": title, "subtitle": if title == users { "" } else { &users },
                "content": format!("{API}/render/{kind}/{hash}.png?shadowBlur=true&width=250&height=300"), "actionIds": actions,
            });
            Some(ui::node("Grid.Item", props, vec![]))
        })
        .collect();
    if cells.is_empty() {
        let text = format!("laby.net has no {kind}s that match “{}”.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "Nothing found", &text, &[refresh], None));
    }
    let root = ui::node("Grid", json!({"columns": 6, "searchBarPlaceholder": format!("Search {kind}s"), "actionIds": [refresh]}), cells);
    Ok(shared::finish(state, view, if kind == "cape" { "Minecraft Capes" } else { "Minecraft Skins" }, root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": command, "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(data) => {
            change_searches(ctx, data.as_str().unwrap_or_default(), None).await?;
            false
        }
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "profile" => profile(ctx, state, &screen, fresh).await,
        "skin-search" => textures(state, &screen, "skin", fresh).await,
        "cape-search" => textures(state, &screen, "cape", fresh).await,
        _ => profiles(ctx, state, &screen, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load the Minecraft data", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_written_one_way() {
        let dashed = "069a79f4-44e9-4726-a5be-fca90e38aaf5";
        assert_eq!(uuid(&json!("069A79F444E94726A5BEFCA90E38AAF5")).as_deref(), Some(dashed));
        assert_eq!(uuid(&json!(dashed)).as_deref(), Some(dashed));
        for bad in [json!(""), json!(null), json!("../../x"), json!("жжжжжжжжжжжжжжжж"), json!("0".repeat(33))] {
            assert_eq!(uuid(&bad), None, "{bad}");
        }
    }

    #[test]
    fn name_changes_say_how_sure_they_are() {
        assert_eq!(changed(&json!({"changed_at": null})), "first known name");
        assert_eq!(changed(&json!({"changed_at": "2015", "accurate": false})), "around 2015");
        assert_eq!(changed(&json!({"changed_at": "2020-02-03T01:02:03Z", "accurate": true})), "3 Feb 2020");
    }

    #[test]
    fn only_mojang_pictures_are_shown() {
        let encode = |text: &str| json!({"properties": [{"name": "textures", "value": STANDARD.encode(text)}]});
        let good = encode(r#"{"textures":{"SKIN":{"url":"http://textures.minecraft.net/texture/ab"},"CAPE":{"url":"https://evil.example/x"}}}"#);
        assert_eq!(mojang_textures(&good), [("Skin", "https://textures.minecraft.net/texture/ab".to_owned())]);
        assert!(mojang_textures(&encode("not json")).is_empty());
        assert!(mojang_textures(&json!({"properties": [{"name": "textures", "value": "%%"}]})).is_empty());
    }
}
