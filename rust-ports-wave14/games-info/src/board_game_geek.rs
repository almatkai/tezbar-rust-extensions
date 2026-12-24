//! Board Game Geek: search games and read what they are about.
//!
//! BoardGameGeek answers its XML API only for registered applications since 2025, so this needs
//! the access token of an application that the user registers.
use crate::shared::{self, Piece, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://boardgamegeek.com";
const API: &str = "https://boardgamegeek.com/xmlapi2";
/// The most games the API describes in one answer.
const BATCH: usize = 20;

async fn api(token: &str, path: &str, query: &[(&str, &str)], fresh: bool) -> Result<Arc<Value>, String> {
    let url = shared::address(&format!("{API}/{path}"), query);
    let load = async {
        let reply = web::Request::get(&url).bearer(token).send().await?;
        if reply.status == 401 {
            return Err("BoardGameGeek did not accept the access token. Check it in the extension settings.".into());
        }
        parse(&reply.success()?.text())
    };
    shared::cached(&url, shared::age(fresh), load).await
}

/// Reads the games out of a search answer or a "thing" answer.
fn parse(xml: &str) -> Result<Value, String> {
    let pieces = shared::pieces(xml);
    let known = pieces.iter().any(|piece| matches!(piece, Piece::Tag { name, .. } if name == "items"));
    if !known {
        return Err("BoardGameGeek sent an answer this extension does not understand".into());
    }
    let mut games: Vec<Value> = vec![];
    let mut inside = String::new();
    for piece in &pieces {
        match piece {
            Piece::Tag { name, closing: false, .. } if name == "item" => {
                games.push(json!({"id": shared::id(&json!(piece.attribute("id")))}));
            }
            Piece::Tag { name, closing, .. } => {
                inside = if *closing { String::new() } else { name.clone() };
                let Some(game) = games.last_mut() else { continue };
                let value = piece.attribute("value");
                match name.as_str() {
                    // Alternate names follow the primary one.
                    "name" if game["name"].is_null() => game["name"] = json!(ui::clean_line(value, 300)),
                    "yearpublished" | "minplayers" | "maxplayers" | "playingtime" => game[name.as_str()] = json!(value),
                    _ => {}
                }
            }
            Piece::Text(text) if inside == "thumbnail" || inside == "image" || inside == "description" => {
                if let Some(game) = games.last_mut() {
                    game[inside.as_str()] = json!(text.trim());
                }
            }
            Piece::Text(_) => {}
        }
    }
    // The search lists a game once per type.
    let mut seen = std::collections::BTreeSet::new();
    games.retain(|game| !ui::text(game, "id").is_empty() && !ui::text(game, "name").is_empty() && seen.insert(ui::text(game, "id").to_owned()));
    Ok(json!(games))
}

fn page(id: &str) -> String {
    format!("{SITE}/boardgame/{id}")
}

fn positive(game: &Value, key: &str) -> Option<i64> {
    shared::int(&game[key]).filter(|n| *n > 0)
}

fn players(game: &Value) -> String {
    match (positive(game, "minplayers"), positive(game, "maxplayers")) {
        (Some(low), Some(high)) if low < high => format!("{low} - {high}"),
        (Some(only), _) | (None, Some(only)) => only.to_string(),
        _ => String::new(),
    }
}

/// Text and facts for a panel or a screen.
fn about(game: &Value, kind: &str, id: &str) -> (String, Vec<Value>) {
    let picture = shared::picture(&game["thumbnail"]);
    let picture = if picture.is_empty() || picture.contains(['(', ')']) { String::new() } else { format!("![]({picture})\n\n") };
    // The description is HTML inside XML.
    let text = shared::html_text(&ui::bounded(ui::text(game, "description"), 20_000));
    let text = if text.is_empty() { "No description.".into() } else { text };
    let mut rows = shared::labels(
        kind,
        &[
            ("Players", players(game)),
            ("Average Playtime", positive(game, "playingtime").map(|n| format!("{n} minutes")).unwrap_or_default()),
            ("Published", positive(game, "yearpublished").map(|n| n.to_string()).unwrap_or_default()),
        ],
    );
    rows.extend(shared::link(kind, "BoardGameGeek", "Open page", &page(id)));
    (format!("{picture}{text}"), rows)
}

async fn search(state: &mut Value, screen: &Value, token: &str, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let mut view = ui::View::default();
    if query.is_empty() {
        let actions = [view.action("Open BoardGameGeek", "open", SITE)];
        return Ok(shared::notice(state, view, "Search board games", "Type the name of a board game.", &actions, None));
    }
    shared::settle_typing().await;
    let found = api(token, "search", &[("query", query), ("type", "boardgame,boardgameexpansion")], fresh).await?;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let games: Vec<&Value> = shared::list(&found).iter().take(100).collect();
    if games.is_empty() {
        let text = format!("BoardGameGeek has no game called “{}”.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "No games found", &text, &[refresh], None));
    }
    let ids: Vec<&str> = games.iter().take(BATCH).map(|game| ui::text(game, "id")).collect();
    // The list is still useful when the descriptions do not load.
    let details = api(token, "thing", &[("id", &ids.join(","))], fresh).await;
    let rows = games
        .iter()
        .enumerate()
        .map(|(index, game)| {
            let (id, name) = (ui::text(game, "id"), ui::text(game, "name"));
            let actions = [
                view.action("Open in Browser", "open", page(id)),
                view.action("Copy URL to Clipboard", "copy", page(id)),
                view.action("Show Details", "push", json!({"v": "game", "id": id, "name": name})),
                refresh.clone(),
            ];
            let year = positive(game, "yearpublished").map(|n| n.to_string()).unwrap_or_default();
            let row = shared::row(id, name, &year, "GameController", &[], &actions);
            let detail = details.as_ref().ok().and_then(|all| shared::list(all).iter().find(|item| ui::text(item, "id") == id));
            let (text, facts) = match (&details, detail) {
                (_, Some(detail)) => about(detail, "List.Item.Detail", id),
                (Err(reason), _) if index < BATCH => (format!("The description did not load. {}", ui::escape_markdown(reason)), vec![]),
                _ => ("Choose Show Details to read about this game.".into(), vec![]),
            };
            shared::with_detail(row, &text, facts)
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"isShowingDetail": true, "searchBarPlaceholder": "Search for a board game", "actionIds": [refresh]}),
        rows,
    );
    Ok(shared::finish(state, view, "Search Board Game", root))
}

async fn game(state: &mut Value, screen: &Value, token: &str, fresh: bool) -> Result<Value, String> {
    let (id, name) = (ui::text(screen, "id"), ui::text(screen, "name"));
    let found = api(token, "thing", &[("id", id)], fresh).await?;
    let game = shared::list(&found).first().ok_or("BoardGameGeek has no details about this game")?;
    let (text, rows) = about(game, "Detail", id);
    let mut view = ui::View::default();
    let actions = [
        view.action("Open in Browser", "open", page(id)),
        view.action("Copy URL to Clipboard", "copy", page(id)),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let root = shared::detail(&format!("# {}\n\n{text}", ui::escape_markdown(name)), &actions, rows);
    Ok(shared::finish(state, view, name, root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "search", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let token = ui::text(&payload["preferences"], "apiToken").trim();
    if token.is_empty() {
        let mut view = ui::View::default();
        let query = ui::text(&screen, "q").trim();
        let web = shared::address(&format!("{SITE}/geeksearch.php"), &[("action", "search"), ("objecttype", "boardgame"), ("q", query)]);
        let actions = [
            view.action("Open Settings", "settings", Value::Null),
            view.action("Register an Application", "open", format!("{SITE}/applications")),
            view.action("Search on the Website", "open", web),
        ];
        let text = "BoardGameGeek only answers registered applications. Register one on its website, create a token, \
                    add it in the extension settings and open this command again.";
        return Ok(shared::notice(state, view, "Access token needed", text, &actions, None));
    }
    let shown = match ui::text(&screen, "v") {
        "game" => game(state, &screen, token, fresh).await,
        _ => search(state, &screen, token, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        let mut view = ui::View::default();
        let actions = [view.action("Refresh", "refresh", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        shared::notice(state, view, "Could not load BoardGameGeek", &reason, &actions, None)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THING: &str = r#"<?xml version="1.0" encoding="utf-8"?><items termsofuse="x"><item type="boardgame" id="13">
        <thumbnail>https://cf.geekdo-images.com/a.jpg</thumbnail><name type="primary" sortindex="1" value="Колонизаторы &amp; Co 🎲" />
        <name type="alternate" value="Other" /><description>Trade &amp;quot;wood&amp;quot;.&amp;#10;&amp;#10;Build_roads</description>
        <yearpublished value="1995" /><minplayers value="3" /><maxplayers value="4" /><playingtime value="0" /></item></items>"#;

    #[test]
    fn a_game_is_read_from_xml() {
        let games = parse(THING).unwrap();
        assert_eq!(games[0]["name"], "Колонизаторы & Co 🎲");
        let (text, rows) = about(&games[0], "Detail", "13");
        assert_eq!(text, "![](https://cf.geekdo-images.com/a.jpg)\n\nTrade \"wood\"\\.\n\nBuild\\_roads");
        let titles: Vec<_> = rows.iter().map(|row| ui::text(&row["props"], "title")).collect();
        assert_eq!(titles, ["Players", "Published", "BoardGameGeek"]);
        assert_eq!(rows[0]["props"]["text"], "3 - 4");
    }

    #[test]
    fn duplicates_and_broken_answers() {
        let twice = r#"<items><item id="1"><name value="A"/></item><item id="1"><name value="A"/></item><item id="../2"><name value="B"/></item><item id="3"/></items>"#;
        assert_eq!(parse(twice).unwrap(), json!([{"id": "1", "name": "A"}]));
        assert_eq!(parse("<items total=\"0\"></items>").unwrap(), json!([]));
        assert!(parse("<html>Just a moment</html>").is_err());
        assert!(parse("").is_err());
    }
}
