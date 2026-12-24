//! GitHub Users Search: people with the most followers, a search, and their profiles.
use crate::kit;
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.github.com";

/// GitHub allows few requests without a sign-in and says when the next ones are possible.
fn limited(reply: &web::Reply, now: i64) -> Option<String> {
    let used_up = reply.status == 429 || reply.status == 403 && reply.header("x-ratelimit-remaining") == Some("0");
    if !used_up {
        return None;
    }
    let reset = reply.header("x-ratelimit-reset").and_then(|text| text.parse::<i64>().ok()).unwrap_or(now + 60);
    let wait = reset.saturating_sub(now).clamp(1, 3600);
    let wait = if wait > 90 { format!("{} minutes", wait.div_euclid(60) + 1) } else { format!("{wait} seconds") };
    Some(format!("GitHub allows only a few requests without a sign-in. Refresh in {wait}."))
}

async fn get(address: String) -> Result<Value, kit::Fault> {
    let request = web::Request::get(address).header("Accept", "application/vnd.github+json");
    let reply = request.send().await?;
    if let Some(reason) = limited(&reply, Utc::now().timestamp()) {
        return Err(reason.into());
    }
    match reply.status {
        422 => Err("GitHub cannot use this search. Try other words.".into()),
        404 => Err("GitHub has no such user".into()),
        _ => Ok(reply.success()?.json()?),
    }
}

/// A web address that people typed into their profile, often without `https://`.
fn website(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains("://") {
        return web::safe_link(raw);
    }
    (raw.contains('.') && !raw.contains(char::is_whitespace)).then(|| web::safe_link(&format!("https://{raw}")))?
}

fn profile_page(login: &str) -> String {
    format!("https://github.com/{}", sdk::encode_component(login))
}

async fn search(query: &str) -> Result<Value, kit::Fault> {
    let query = if query.is_empty() { "followers:>0" } else { query };
    let fields = [("q", query), ("sort", "followers"), ("order", "desc"), ("per_page", "20")];
    let answer = get(kit::link(&format!("{API}/search/users"), &fields)).await?;
    let found = answer["items"].as_array().ok_or("GitHub answered in an unknown format")?;
    let users = found.iter().filter_map(|user| {
        let login = user["login"].as_str().filter(|login| !login.is_empty())?;
        let picture = ui::text(user, "avatar_url");
        let picture = if picture.starts_with("https://") { picture } else { "Person" };
        Some(json!({"login": login, "picture": picture}))
    });
    Ok(users.take(20).collect())
}

fn draw_grid(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let users = kit::list(&state["users"]);
    let child = if state["fault"].is_object() {
        let ids = kit::fault_actions(&mut view, &state["fault"]);
        ui::empty("Grid.EmptyView", "Could not search users", ui::text(&state["fault"], "message"), &ids)
    } else if users.is_empty() {
        let ids = [kit::refresh(&mut view)];
        ui::empty("Grid.EmptyView", "No users found", "Try another name", &ids)
    } else {
        let tiles = users.iter().map(|user| {
            let login = ui::text(user, "login");
            let page = profile_page(login);
            let ids = [
                view.action("Show Profile", "show", login),
                view.action("Open in GitHub", "open", page.as_str()),
                view.action("Copy Profile URL", "copy", page.as_str()),
            ];
            ui::node("Grid.Item", json!({"id": login, "title": login, "content": user["picture"], "actionIds": ids}), vec![])
        });
        let tiles = tiles.collect();
        let title = if query.is_empty() { "Most Followed" } else { "Users" };
        ui::node("Grid.Section", json!({"title": title}), tiles)
    };
    let mut props = kit::own_search("Search GitHub users", &query);
    props["columns"] = json!(5);
    kit::finish(view, state, "GitHub Users", ui::node("Grid", props, vec![child]))
}

fn draw_profile(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let login = ui::text(state, "login").to_owned();
    let page = profile_page(&login);
    let mut ids = vec![view.action("Open in GitHub", "open", page.as_str())];
    let mut root = if state["fault"].is_object() {
        ids.insert(0, kit::refresh(&mut view));
        kit::fault_page("Could not load this profile", &state["fault"], ids)
    } else {
        let user = &state["profile"];
        let line = |key: &str| ui::clean_line(ui::text(user, key), 500);
        let link = |title: &str, text: &str, target: &str| {
            ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![])
        };
        let label = |title: &str, text: &str| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
        let mut facts = vec![link("GitHub", &login, &page)];
        if let Some(site) = website(ui::text(user, "blog")) {
            ids.push(view.action("Open Website", "open", site.as_str()));
            facts.push(link("Website", &line("blog"), &site));
        }
        let handle = line("twitter_username");
        if !handle.is_empty() {
            let account = format!("https://x.com/{}", sdk::encode_component(&handle));
            ids.push(view.action("Open X (Twitter)", "open", account.as_str()));
            facts.push(link("X (Twitter)", &handle, &account));
        }
        for (title, key) in [("Company", "company"), ("Location", "location")] {
            if !line(key).is_empty() {
                facts.push(label(title, &line(key)));
            }
        }
        for (title, key) in [("Followers", "followers"), ("Public Repositories", "public_repos")] {
            if let Some(number) = user[key].as_u64() {
                facts.push(label(title, &number.to_string()));
            }
        }
        ids.push(kit::refresh(&mut view));
        let name = line("name");
        let heading = if name.is_empty() { &login } else { &name };
        let mut text = format!("# {}\n\n{}\n", ui::escape_markdown(heading), ui::escape_markdown(&line("bio")));
        if let Some(picture) = web::safe_link(ui::text(user, "avatar_url")).filter(|p| p.starts_with("https://")) {
            text.push_str(&format!("\n![]({})\n", picture.replace('(', "%28").replace(')', "%29")));
        }
        let mut root = kit::page(&text, ids);
        root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
        root
    };
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    kit::finish(view, state, &login, root)
}

async fn load(state: &mut Value) {
    if let Some(login) = state["login"].as_str().map(str::to_owned) {
        let profile = get(format!("{API}/users/{}", sdk::encode_component(&login))).await;
        kit::keep(state, "profile", profile);
    } else {
        let users = search(ui::text(state, "query")).await;
        kit::keep(state, "users", users);
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN | kit::SEARCH => {
            *state = json!({"query": kit::searched_text(payload)});
            if op == kit::SEARCH {
                kit::typing_pause().await;
            }
            load(state).await;
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "show" => {
                    state["login"] = data;
                    load(state).await;
                }
                "back" => {
                    // The list under a profile was loaded without a fault.
                    state["login"] = Value::Null;
                    state["fault"] = Value::Null;
                }
                "refresh" => load(state).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(if state["login"].is_string() { draw_profile(state) } else { draw_grid(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websites_get_a_scheme() {
        assert_eq!(website(" example.com/a ").as_deref(), Some("https://example.com/a"));
        assert_eq!(website("http://example.com").as_deref(), Some("http://example.com/"));
        for bad in ["", "example", "see my.site here", "javascript:alert(1.5)", "ftp://a.b"] {
            assert_eq!(website(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_used_up_limit_says_how_long_to_wait() {
        let reply = |status, remaining: &str, reset: &str| {
            let mut reply = kit::reply(status, "");
            for (name, value) in [("x-ratelimit-remaining", remaining), ("x-ratelimit-reset", reset)] {
                reply.headers.insert(name, value.parse().unwrap());
            }
            reply
        };
        assert!(limited(&reply(403, "0", "1030"), 1000).is_some_and(|text| text.contains("30 seconds")));
        assert!(limited(&reply(403, "0", "2800"), 1000).is_some_and(|text| text.contains("31 minutes")));
        assert!(limited(&reply(429, "5", "x"), 1000).is_some_and(|text| text.contains("60 seconds")));
        assert_eq!(limited(&reply(403, "5", "1030"), 1000), None);
        assert_eq!(limited(&reply(200, "0", "1030"), 1000), None);
    }

    #[test]
    fn an_empty_profile_is_still_a_page() {
        let mut state = json!({"login": "a", "profile": {}});
        let page = draw_profile(&mut state);
        assert_eq!(page["root"]["metadata"]["children"].as_array().map(Vec::len), Some(1));
        assert!(ui::text(&page["root"]["props"], "markdown").starts_with("# a"));
    }
}
