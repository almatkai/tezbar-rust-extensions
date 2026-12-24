//! ProtonDB: how well Steam games run on Linux and Steam Deck, by game name.
//!
//! The original looks games up at steam-search.vercel.app, which answers "410 retired" since
//! it was closed. The search of the Steam store itself takes its place.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

const STEAM: &str = "https://store.steampowered.com";
const PROTONDB: &str = "https://www.protondb.com";

fn tier_color(tier: &str) -> &'static str {
    match tier {
        "native" | "platinum" | "strong" | "good" => "green",
        "gold" | "silver" | "moderate" => "yellow",
        "bronze" | "low" => "orange",
        "borked" | "inadequate" => "red",
        _ => "secondaryText",
    }
}

fn score_color(score: f64) -> &'static str {
    match score {
        s if s >= 0.7 => "green",
        s if s >= 0.4 => "yellow",
        _ => "red",
    }
}

/// `Null` when nobody has reported on the game yet.
async fn summary(id: String, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{PROTONDB}/api/v1/reports/summaries/{id}.json");
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        if reply.status == 404 {
            return Ok(Value::Null);
        }
        let data = reply.success()?.json()?;
        if data["tier"].is_string() { Ok(data) } else { Err("ProtonDB sent an answer this extension does not understand".into()) }
    };
    shared::cached(&url, shared::age(fresh), load).await
}

fn panel(info: &Value, steam: &str, protondb: &str) -> Vec<Value> {
    const KIND: &str = "List.Item.Detail";
    let mut rows = vec![];
    for (title, key) in [
        ("Tier", "tier"),
        ("Trending Tier", "trendingTier"),
        ("Best Reported Tier", "bestReportedTier"),
        ("Confidence", "confidence"),
    ] {
        let value = shared::show(&info[key]);
        rows.extend(shared::tags(KIND, title, &[(shared::capital(&value), tier_color(&value))]));
    }
    if let Some(score) = info["score"].as_f64() {
        rows.extend(shared::tags(KIND, "Score", &[(format!("{score:.2}"), score_color(score))]));
    }
    if let Some(total) = shared::int(&info["total"]) {
        rows.extend(shared::tags(KIND, "Total Reports", &[(shared::grouped(total), "blue")]));
    }
    rows.push(shared::separator(KIND));
    rows.extend(shared::link(KIND, "Steam", steam, steam));
    rows.extend(shared::link(KIND, "ProtonDB", protondb, protondb));
    rows
}

async fn games(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let mut view = ui::View::default();
    if query.is_empty() {
        let actions = [view.action("Open ProtonDB", "open", PROTONDB)];
        return Ok(shared::notice(state, view, "Start browsing", "Type the name of a Steam game to see its rating.", &actions, None));
    }
    shared::settle_typing().await;
    let url = shared::address(&format!("{STEAM}/api/storesearch/"), &[("term", query), ("l", "english"), ("cc", "US")]);
    let found = shared::get("Steam", &url, shared::age(fresh)).await?;
    let games: Vec<(String, String)> = shared::list(&found["items"])
        .iter()
        .filter(|item| item["type"] == "app")
        .map(|item| (shared::id(&item["id"]), shared::show(&item["name"])))
        .filter(|(id, name)| !id.is_empty() && !name.is_empty())
        .take(25)
        .collect();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if games.is_empty() {
        let text = format!("The Steam store has no game called “{}”.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "No games found", &text, &[refresh], None));
    }
    let mut jobs = JoinSet::new();
    for (index, (id, _)) in games.iter().enumerate() {
        let id = id.clone();
        jobs.spawn(async move { (index, summary(id, fresh).await) });
    }
    let mut infos: Vec<Result<Arc<Value>, String>> = vec![Err("Not loaded".into()); games.len()];
    while let Some(Ok((index, info))) = jobs.join_next().await {
        infos[index] = info;
    }
    if let (true, Some(Err(reason))) = (infos.iter().all(Result::is_err), infos.first()) {
        return Err(reason.clone());
    }
    let detail = screen["detail"] == true;
    let toggle = view.action("Toggle Detail", "set", json!({"detail": !detail}));
    let rows = games
        .iter()
        .zip(&infos)
        .map(|((id, name), info)| {
            let (steam, protondb) = (format!("{STEAM}/app/{id}"), format!("{PROTONDB}/app/{id}"));
            let actions = [
                toggle.clone(),
                view.action("Open on ProtonDB", "open", protondb.as_str()),
                view.action("Open on Steam", "open", steam.as_str()),
                refresh.clone(),
            ];
            let facts = match info {
                Ok(info) if info.is_null() => vec!["No reports".to_owned()],
                Ok(info) => vec![
                    shared::capital(&shared::show(&info["trendingTier"])),
                    info["score"].as_f64().map(|score| format!("{score:.2}")).unwrap_or_default(),
                    shared::int(&info["total"]).map(|n| shared::count(n.max(0) as usize, "report")).unwrap_or_default(),
                ],
                Err(_) => vec!["Rating not available".to_owned()],
            };
            if !detail {
                return shared::row(id, name, "", "GameController", &facts, &actions);
            }
            let row = shared::row(id, name, "", "GameController", &[], &actions);
            let empty = Value::Null;
            let info = info.as_ref().map_or(&empty, |info| info.as_ref());
            let text = if info.is_null() { ui::escape_markdown(&facts[0]) } else { String::new() };
            shared::with_detail(row, &text, panel(info, &steam, &protondb))
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"isShowingDetail": detail, "searchBarPlaceholder": "Search Steam games", "actionIds": [toggle, refresh]}),
        rows,
    );
    Ok(shared::finish(state, view, "ProtonDB", root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "games", "q": "", "detail": false})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let shown = games(state, &screen, fresh).await;
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load the ratings", &reason, PROTONDB)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_copes_with_missing_values() {
        let kinds = |info: &Value| -> Vec<String> {
            panel(info, "https://a.example/", "https://b.example/")
                .iter()
                .map(|row| ui::text(&row["props"], "title").to_owned())
                .collect()
        };
        assert_eq!(kinds(&Value::Null), ["", "Steam", "ProtonDB"]);
        assert_eq!(kinds(&json!({"tier": "gold", "score": 0.5, "total": 0})), ["Tier", "Score", "Total Reports", "", "Steam", "ProtonDB"]);
        assert_eq!((score_color(0.7), score_color(0.69), score_color(0.0)), ("green", "yellow", "red"));
    }
}
