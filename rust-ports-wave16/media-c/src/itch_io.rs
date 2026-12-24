//! itch.io: the store's top rated games from its public feeds, and the user's own projects from
//! the itch.io API.
use crate::shared::{self, between, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://itch.io";

/// Tags that many games on itch.io have. The first one is the unfiltered list.
const TAGS: [(&str, &str); 44] = [
    ("", "All Games"),
    ("2d", "2D"),
    ("3d", "3D"),
    ("action", "Action"),
    ("adventure", "Adventure"),
    ("arcade", "Arcade"),
    ("atmospheric", "Atmospheric"),
    ("bitsy", "Bitsy"),
    ("board-game", "Board Game"),
    ("card-game", "Card Game"),
    ("casual", "Casual"),
    ("co-op", "Co-op"),
    ("comedy", "Comedy"),
    ("cozy", "Cozy"),
    ("cute", "Cute"),
    ("cyberpunk", "Cyberpunk"),
    ("fantasy", "Fantasy"),
    ("fps", "FPS"),
    ("horror", "Horror"),
    ("idle", "Idle"),
    ("incremental", "Incremental"),
    ("interactive-fiction", "Interactive Fiction"),
    ("low-poly", "Low-poly"),
    ("metroidvania", "Metroidvania"),
    ("multiplayer", "Multiplayer"),
    ("mystery", "Mystery"),
    ("pixel-art", "Pixel Art"),
    ("platformer", "Platformer"),
    ("puzzle", "Puzzle"),
    ("racing", "Racing"),
    ("retro", "Retro"),
    ("roguelike", "Roguelike"),
    ("role-playing", "Role Playing"),
    ("romance", "Romance"),
    ("science-fiction", "Sci-fi"),
    ("shooter", "Shooter"),
    ("simulation", "Simulation"),
    ("space", "Space"),
    ("story-rich", "Story Rich"),
    ("strategy", "Strategy"),
    ("survival", "Survival"),
    ("tower-defense", "Tower Defense"),
    ("visual-novel", "Visual Novel"),
    ("zombies", "Zombies"),
];

// ---- Popular games ----

fn games(feed: &str) -> Result<Value, String> {
    if !feed.contains("<rss") && !feed.contains("<channel") {
        return Err("The list from itch.io could not be read".into());
    }
    let rows: Vec<Value> = feed
        .split("<item>")
        .skip(1)
        .filter_map(|piece| {
            let item = piece.split("</item>").next()?;
            let field = |name: &str| between(item, &format!("<{name}>"), &format!("</{name}>")).map(|(text, _)| text).unwrap_or_default();
            let line = |name: &str| shared::show(&json!(shared::unescape(field(name))));
            let link = web::safe_link(&line("link"))?;
            let about = field("description").trim_start_matches("<![CDATA[").trim_end_matches("]]>");
            let price = match line("price").as_str() {
                "$0.00" | "" => "Free".to_owned(),
                price => price.to_owned(),
            };
            let runs_on: Vec<&str> = [("windows", "Windows"), ("osx", "macOS"), ("linux", "Linux"), ("android", "Android"), ("html", "Web")]
                .iter()
                .filter(|(name, _)| field("platforms").contains(&format!("<{name}>yes")))
                .map(|(_, title)| *title)
                .collect();
            Some(json!({"title": line("plainTitle"), "link": link, "picture": shared::picture(&json!(line("imageurl"))), "price": price,
                "about": shared::plain(about), "platforms": runs_on.join(", ")}))
        })
        .filter(|game| !ui::text(game, "title").is_empty())
        .take(100)
        .collect();
    // A full page of the feed holds 36 games.
    Ok(json!({"more": rows.len() >= 30, "rows": rows}))
}

async fn popular(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let saved = shared::choices(ctx).await;
    let tag = TAGS.iter().map(|(tag, _)| *tag).find(|tag| saved["tag"] == *tag).unwrap_or_default();
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Category", tag, "keep", json!({"key": "tag"}), &TAGS);
    let base = if tag.is_empty() { format!("{SITE}/games/top-rated") } else { format!("{SITE}/games/top-rated/tag-{tag}") };
    let load = |page: i64, _| {
        let url = if page == 1 { format!("{base}.xml") } else { format!("{base}.xml?page={page}") };
        async move { shared::cached(&url, fresh, async { games(&shared::open_access("itch.io", web::Request::get(&url).send().await?)?.text()) }).await }
    };
    let found = match shared::pages(shared::wanted(state), load, |page, _| page["more"] == true).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load the games", &reason, &base)),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, game) in found.rows("rows").iter().enumerate() {
        let (title, link) = (ui::text(game, "title"), ui::text(game, "link"));
        let actions = [view.action("Open in Browser", "open", link), view.action("Copy Link", "copy", link), view.action("Copy Title", "copy", title), refresh.clone()];
        let notes = [ui::text(game, "platforms").to_owned(), ui::text(game, "price").to_owned()];
        rows.push(shared::row(&format!("game-{index}"), title, &shared::clip(ui::text(game, "about"), 90), ui::text(game, "picture"), &notes, &actions));
    }
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "No games found", "Choose another category", &[refresh], Some(menu))
    } else {
        let props = json!({"searchBarPlaceholder": "Filter the loaded games", "searchBarAccessory": menu});
        shared::finish(state, view, "Popular Games", ui::node("List", props, rows))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

// ---- The user's projects ----

async fn load_projects(key: &str, fresh: bool) -> Result<std::sync::Arc<Value>, String> {
    let url = format!("{SITE}/api/1/key/my-games");
    shared::cached(&shared::account_key(key, &url), fresh, async {
        let answer = web::Request::get(&url).bearer(key).json().await?;
        // A wrong key is answered with HTTP 200 and a list of errors.
        match shared::names(&answer["errors"]).first() {
            Some(error) if error.contains("key") => Err("itch.io rejected the API key. Check it in the extension settings.".into()),
            Some(error) => Err(format!("itch.io said: {}", shared::clip(error, 200))),
            None => Ok(answer),
        }
    })
    .await
}

fn project_facts(game: &Value) -> [String; 4] {
    let count = |name: &str, one: &str| shared::int(&game[name]).map(|n| shared::count(n, one)).unwrap_or_default();
    let cents = shared::int(&game["min_price"]).unwrap_or(0);
    let price = if cents > 0 { format!("${:.2}", cents as f64 / 100.0) } else { String::new() };
    [price, count("views_count", "view"), count("downloads_count", "download"), count("purchases_count", "purchase")]
}

async fn projects(key: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let found = match load_projects(key, fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not load your projects", &reason, "https://itch.io/dashboard")),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let upload = view.action("Upload New Project", "open", format!("{SITE}/game/new"));
    let mut rows = vec![];
    // Without projects the service sends an empty object instead of a list.
    for (index, game) in shared::list(&found["games"]).iter().enumerate() {
        let title = shared::show(&game["title"]);
        let mut actions = vec![];
        if let Some(number) = shared::int(&game["id"]).filter(|n| *n > 0) {
            actions.push(view.action("Edit Project", "open", format!("{SITE}/game/edit/{number}")));
        }
        if let Some(link) = web::safe_link(ui::text(game, "url")) {
            actions.push(view.action("Open Page", "open", link.clone()));
            actions.push(view.action("Copy Link", "copy", link));
        }
        actions.extend([upload.clone(), refresh.clone()]);
        let state = if game["published"] == true { "" } else { "Draft" };
        let [price, views, downloads, purchases] = project_facts(game);
        let subtitle = [state.to_owned(), shared::show(&game["classification"]), price].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let title = if title.is_empty() { "Untitled".into() } else { title };
        rows.push(shared::row(&format!("project-{index}"), &title, &subtitle, &shared::picture(&game["cover_url"]), &[views, downloads, purchases], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No projects yet", "Upload your first project to itch.io", &[upload, refresh], None));
    }
    Ok(shared::finish(state, view, "My Games", ui::node("List", json!({"searchBarPlaceholder": "Filter your projects"}), rows)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"screen": command})).await? {
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
        Step::Done(reply) => return Ok(reply),
    };
    if command != "my_games" {
        return popular(ctx, state, fresh).await;
    }
    match shared::key(payload, "api_key") {
        Some(key) => projects(&key, state, fresh).await,
        None => Ok(shared::needs_key(state, "Add your API key", "Create a key in your itch.io account and paste it in the extension settings.", "https://itch.io/user/settings/api-keys")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_becomes_games() {
        let feed = "<rss><channel><item><plainTitle>Тест &amp; Co 🎮</plainTitle><imageurl>https://img.itch.zone/a.png</imageurl><price>$0.00</price>\
            <link>https://a.itch.io/b</link><description><![CDATA[Two words\n<img alt=\"x\" src=\"https://img.itch.zone/a.png\"/>]]></description>\
            <platforms><windows>yes</windows><html>yes</html></platforms></item>\
            <item><plainTitle>Bad</plainTitle><link>javascript:x</link></item><item><plainTitle></plainTitle><link>https://a.itch.io/c</link></item><item></channel></rss>";
        let page = games(feed).unwrap();
        assert_eq!(page["rows"], json!([{"title": "Тест & Co 🎮", "link": "https://a.itch.io/b", "picture": "https://img.itch.zone/a.png",
            "price": "Free", "about": "Two words", "platforms": "Windows, Web"}]));
        assert_eq!(page["more"], false);
        assert!(games("<html>").is_err() && games("").is_err());
    }

    #[test]
    fn tags_are_usable_in_an_address() {
        assert!(TAGS.iter().all(|(tag, title)| !title.is_empty() && tag.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')));
    }

    #[test]
    fn numbers_of_a_project() {
        let game = json!({"min_price": 499, "views_count": 1200, "downloads_count": 1, "purchases_count": null});
        assert_eq!(project_facts(&game), ["$4.99", "1,200 views", "1 download", ""]);
        assert_eq!(project_facts(&Value::Null), ["", "", "", ""]);
    }
}
