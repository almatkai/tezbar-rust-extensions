//! FreeToGame: free-to-play games with filters for platform and category.
use crate::shared::{self, age, first, list, show, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "FreeToGame";
const SITE: &str = "https://www.freetogame.com";
const API: &str = "https://www.freetogame.com/api";
const PAGE: usize = 100;

const PLATFORMS: [(&str, &str); 3] = [("all", "All Platforms"), ("pc", "Windows"), ("browser", "Browser")];
const ORDERS: [(&str, &str); 4] = [
    ("relevance", "Relevance"),
    ("popularity", "Popularity"),
    ("release-date", "Release Date"),
    ("alphabetical", "Name"),
];
/// The categories of the service, in its spelling.
const CATEGORIES: [&str; 45] = [
    "2d", "3d", "action", "action-rpg", "anime", "battle-royale", "card", "fantasy", "fighting", "first-person",
    "flight", "horror", "low-spec", "martial-arts", "military", "mmo", "mmofps", "mmorpg", "mmorts", "mmotps", "moba",
    "open-world", "permadeath", "pixel", "pve", "pvp", "racing", "sailing", "sandbox", "sci-fi", "shooter",
    "side-scroller", "social", "space", "sports", "strategy", "superhero", "survival", "tank", "third-Person",
    "top-down", "tower-defense", "turn-based", "voxel", "zombie",
];

/// "action-rpg" as "Action RPG".
fn label(category: &str) -> String {
    let word = |word: &str| match word {
        "2d" | "3d" | "rpg" | "mmo" | "mmofps" | "mmorpg" | "mmorts" | "mmotps" | "moba" => word.to_uppercase(),
        "pve" => "PvE".into(),
        "pvp" => "PvP".into(),
        word => shared::capital(word),
    };
    category.split('-').map(word).collect::<Vec<_>>().join(" ")
}

fn chosen(screen: &Value) -> Vec<&str> {
    list(&screen["tags"]).iter().filter_map(Value::as_str).filter(|tag| CATEGORIES.contains(tag)).collect()
}

fn address(platform: &str, tags: &[&str], order: &str) -> String {
    let joined = tags.join(".");
    let mut query = vec![];
    if !tags.is_empty() {
        query.push(("tag", joined.as_str()));
    }
    match platform {
        // The two addresses of the service have different names for Windows.
        "pc" if !tags.is_empty() => query.push(("platform", "windows")),
        "pc" | "browser" => query.push(("platform", platform)),
        _ => {}
    }
    query.push(("sort-by", order));
    shared::address(&format!("{API}/{}", if tags.is_empty() { "games" } else { "filter" }), &query)
}

/// The service ignores the order for some filters.
fn sort(games: &mut [Value], order: &str) {
    match order {
        "release-date" => games.sort_by(|a, b| ui::text(b, "release_date").cmp(ui::text(a, "release_date"))),
        "alphabetical" => games.sort_by_key(|game| ui::text(game, "title").to_lowercase()),
        _ => {}
    }
}

/// Every word of the search has to be somewhere in the game.
fn fits(game: &Value, query: &str) -> bool {
    let text = ["title", "genre", "platform", "publisher", "developer"].map(|key| ui::text(game, key)).join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

async fn games(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let known = |options: &[(&'static str, &'static str)], key: &str| {
        options.iter().find(|(id, _)| *id == ui::text(screen, key)).unwrap_or(&options[0]).0
    };
    let (platform, order, tags) = (known(&PLATFORMS, "platform"), known(&ORDERS, "order"), chosen(screen));
    let data = shared::get(SERVICE, &address(platform, &tags, order), age(fresh)).await?;
    // Without a match the service sends an object with a message in place of the list.
    let mut found: Vec<Value> = list(&data).to_vec();
    sort(&mut found, order);
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    found.retain(|game| fits(game, &query));
    let limit = shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 20) as usize * PAGE;

    let mut view = ui::View::default();
    let dropdown = shared::choice(&mut view, "Platform", platform, "platform", None, &shared::pairs(&PLATFORMS));
    let details = screen["details"] == true;
    let mut common = vec![view.action("Choose Categories", "push", json!({"v": "tags"}))];
    if !tags.is_empty() {
        common.push(view.action("Clear Categories", "set", json!({"tags": [], "pages": 1})));
    }
    for (id, title) in ORDERS.iter().filter(|(id, _)| *id != order) {
        common.push(view.action(&format!("Sort by {title}"), "set", json!({"order": id, "pages": 1})));
    }
    common.push(view.action(if details { "Hide Details" } else { "Show Details" }, "set", json!({"details": !details})));
    common.push(view.action("Refresh", "refresh", Value::Null));

    let names: Vec<String> = tags.iter().map(|tag| label(tag)).collect();
    let title = if names.is_empty() { "Free Games".to_owned() } else { format!("Free Games: {}", names.join(", ")) };
    if found.is_empty() {
        let text = if query.is_empty() { "No game fits these filters." } else { "No game fits this search and these filters." };
        return Ok(shared::notice(state, view, &title, text, &common, Some(dropdown)));
    }
    let more = found.len() > limit;
    let rows = found
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, game)| {
            let name = first(&[show(&game["title"]), "Unnamed game".into()]);
            let mut actions = vec![];
            for (title, key) in [("Open Game", "game_url"), ("Open on FreeToGame", "freetogame_profile_url")] {
                if web::safe_link(ui::text(game, key)).is_some() {
                    actions.push(view.action(title, "open", ui::text(game, key)));
                }
            }
            actions.push(view.action("Copy Name", "copy", name.clone()));
            actions.extend_from_slice(&common);
            let image = shared::picture(&game["thumbnail"]);
            let (genre, runs) = (show(&game["genre"]), show(&game["platform"]).replace("PC (Windows)", "Windows"));
            let key = first(&[show(&game["id"]), format!("row-{index}")]);
            if !details {
                return shared::row(&key, &name, &show(&game["short_description"]), &image, &[genre, runs], &actions);
            }
            let row = shared::row(&key, &name, "", &image, std::slice::from_ref(&genre), &actions);
            let picture = if image.is_empty() { String::new() } else { format!("![Cover]({image})\n\n") };
            let markdown = format!("{picture}{}", ui::escape_markdown(&show(&game["short_description"])));
            let released = ui::text(game, "release_date").parse::<chrono::NaiveDate>().map(|d| d.format("%-d %b %Y").to_string());
            let mut rows = shared::labels(
                "List.Item.Detail",
                &[
                    ("Genre", genre),
                    ("Platform", runs),
                    ("Released", released.unwrap_or_default()),
                    ("Developer", show(&game["developer"])),
                    ("Publisher", show(&game["publisher"])),
                ],
            );
            rows.extend(shared::link("List.Item.Detail", "Source", "FreeToGame.com", ui::text(game, "freetogame_profile_url")));
            shared::with_detail(row, &markdown, rows)
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search by name, genre or studio", "searchBarAccessory": dropdown,
            "isShowingDetail": details, "actionIds": common, "pagination": {"hasMore": more, "pageSize": PAGE}}),
        rows,
    );
    Ok(shared::finish(state, view, &title, root))
}

/// The categories belong to the list below this screen, so its tags are read and changed there.
fn categories(state: &mut Value) -> Value {
    let below = list(&state["nav"]).iter().rev().nth(1).cloned().unwrap_or_default();
    let on = chosen(&below);
    let mut view = ui::View::default();
    let done = view.action("Show Games", "back", Value::Null);
    let clear = view.action("Clear Categories", "tag", json!(""));
    let rows = CATEGORIES
        .iter()
        .map(|tag| {
            let selected = on.contains(tag);
            let toggle = view.action(if selected { "Remove Category" } else { "Add Category" }, "tag", *tag);
            let mark = if selected { "✓ Selected".into() } else { String::new() };
            shared::row(tag, &label(tag), "", "", &[mark], &[toggle, done.clone(), clear.clone()])
        })
        .collect();
    let title = if on.is_empty() { "Choose Categories".to_owned() } else { format!("{} chosen", shared::count(on.len(), "filter")) };
    // The app would filter these rows with the text typed for the games.
    shared::finish(state, view, &title, ui::node("List", json!({}), rows))
}

fn toggle(state: &mut Value, tag: &str) {
    let Some(nav) = state["nav"].as_array_mut() else { return };
    let Some(screen) = nav.iter_mut().rev().nth(1) else { return };
    let mut tags = list(&screen["tags"]).to_vec();
    let before = tags.len();
    tags.retain(|known| known != tag && !tag.is_empty());
    if tags.len() == before && CATEGORIES.contains(&tag) {
        tags.push(json!(tag));
    }
    screen["tags"] = json!(tags);
    screen["pages"] = json!(1);
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "search-games" {
        return Err("Unknown command".into());
    }
    let root = json!({"v": "games", "q": "", "platform": "all", "order": "relevance", "tags": [], "details": false, "pages": 1});
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            if verb == "tag" {
                toggle(state, data.as_str().unwrap_or_default());
            }
            (false, false)
        }
    };
    let screen = shared::top(state);
    if screen["v"] == "tags" {
        return Ok(categories(state));
    }
    let shown = games(state, &screen, fresh).await;
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, auto, "Could not load the games", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_use_the_right_address() {
        assert_eq!(address("all", &[], "relevance"), "https://www.freetogame.com/api/games?sort-by=relevance");
        assert_eq!(address("pc", &[], "popularity"), "https://www.freetogame.com/api/games?platform=pc&sort-by=popularity");
        assert_eq!(address("pc", &["pvp", "2d"], "relevance"), "https://www.freetogame.com/api/filter?tag=pvp.2d&platform=windows&sort-by=relevance");
    }

    #[test]
    fn categories_have_names_and_can_be_switched() {
        assert_eq!((label("action-rpg"), label("pvp"), label("third-Person")), ("Action RPG".into(), "PvP".into(), "Third Person".into()));
        let mut state = json!({"nav": [{"tags": [], "pages": 4}, {"v": "tags"}]});
        toggle(&mut state, "pvp");
        toggle(&mut state, "card");
        toggle(&mut state, "pvp");
        toggle(&mut state, "../x");
        assert_eq!(state["nav"][0], json!({"tags": ["card"], "pages": 1}));
        toggle(&mut state, "");
        assert_eq!(state["nav"][0]["tags"], json!([]));
        toggle(&mut json!({}), "pvp");
    }

    #[test]
    fn search_and_order() {
        let mut games = vec![
            json!({"title": "beta", "genre": "Shooter", "release_date": "2020-01-01"}),
            json!({"title": "Альфа 🎮", "publisher": "Studio", "release_date": "2024-01-01"}),
        ];
        assert!(fits(&games[1], "АЛЬФА studio") && !fits(&games[1], "альфа shooter") && fits(&games[0], ""));
        sort(&mut games, "release-date");
        assert_eq!(games[0]["title"], "Альфа 🎮");
        sort(&mut games, "alphabetical");
        assert_eq!(games[0]["title"], "beta");
    }
}
