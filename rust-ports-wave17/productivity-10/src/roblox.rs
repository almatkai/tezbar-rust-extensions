//! Roblox: users, games, favorites, the game being played, asset pictures and a player counter.
use crate::{
    kit::{self, array, number, text, After, App, Fault, Page, Row, View},
    roblox_log,
    tray::{self, Menu, Source},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const SERVICE: &str = "Roblox";
const STORE: &str = "favorites";
const MOST_FAVORITES: usize = 20;
/// Games and users of one search. Each has its own pictures.
const MOST_FOUND: usize = 40;
/// A view may have 2 MB, and a picture inside it takes a third more than its file.
const LARGEST_PICTURE: usize = 1_400_000;

/// An id as the user or the service writes it.
fn whole(value: &Value) -> Option<u64> {
    let id = value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())?;
    (1..=1 << 53).contains(&id).then_some(id)
}

fn game_link(place: u64) -> String {
    format!("https://www.roblox.com/games/{place}")
}

fn play_link(place: u64) -> String {
    format!("roblox://experiences/start?placeId={place}")
}

fn studio_link(place: u64) -> String {
    format!("roblox-studio:1+launchmode:edit+task:EditPlace+placeId:{place}+universeId:00000000")
}

/// Starts Roblox or Roblox Studio, which have their own kinds of links.
async fn start(ctx: &ExtensionContext, link: &str) -> Result<(), String> {
    ui::checked(sdk::open(ctx, link).await?, "Tezbar could not start Roblox. Is it installed?").map(|_| ())
}

async fn get(url: String) -> Result<Value, Fault> {
    kit::judge(kit::read(|| Request::get(url.clone())).await?, SERVICE)
}

/// Roblox answers with 400 or 404 for ids it does not know.
fn unknown(fault: Fault, title: &str, message: &str) -> Fault {
    if matches!(fault.code, 400 | 404) { Fault::titled(title, message) } else { fault }
}

/// The address of a finished picture that can stand in Markdown.
fn picture(entry: &Value) -> Option<String> {
    let url = web::safe_link(text(entry, "imageUrl")).filter(|_| entry["state"] == "Completed")?;
    (url.starts_with("https://") && !url.contains(['(', ')', '<', '>', ' '])).then_some(url)
}

fn grouped(value: &Value) -> String {
    kit::grouped(value.as_i64().unwrap_or(0))
}

/// `1234567` as `1.2M`
fn compact(count: u64) -> String {
    for (unit, name) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        // From here on, one digit after the point rounds up to this unit.
        if count >= unit - unit / 20_000 {
            let tenths = (count / (unit / 100) + 5) / 10;
            return if tenths.is_multiple_of(10) { format!("{}{name}", tenths / 10) } else { format!("{}.{}{name}", tenths / 10, tenths % 10) };
        }
    }
    count.to_string()
}

fn day(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn updated(raw: &str, now: DateTime<Utc>) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(raw) else { return String::new() };
    let seconds = usize::try_from((now - at.with_timezone(&Utc)).num_seconds()).unwrap_or(0);
    match seconds {
        0..=59 => format!("{} ago", kit::count(seconds, "second")),
        60..=3599 => format!("{} ago", kit::count(seconds / 60, "minute")),
        3600..=86_399 => format!("{} ago", kit::count(seconds / 3600, "hour")),
        _ => day(raw),
    }
}

/// `1:02:03`
fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

fn creator(creator: &Value) -> String {
    let name = kit::short(text(creator, "name"), 100);
    match text(creator, "type") {
        kind @ ("Group" | "User") if !name.is_empty() => format!("{name} ({kind})"),
        _ => name,
    }
}

/// `universe id → game`, for up to 50 games in one request.
async fn games(ids: &[u64]) -> Result<Vec<Value>, Fault> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let list = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    Ok(kit::objects(&get(format!("https://games.roblox.com/v1/games?universeIds={list}")).await?["data"]))
}

/// The pictures of games as `[{universeId, pictures}]`. A game is shown without them if need be.
async fn pictures(ids: &[u64], each: u8) -> Vec<Value> {
    if ids.is_empty() {
        return vec![];
    }
    let list = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let url = format!("https://thumbnails.roblox.com/v1/games/multiget/thumbnails?universeIds={list}&countPerUniverse={each}&defaults=true&size=768x432&format=Png&isCircular=false");
    let Ok(answer) = get(url).await else { return vec![] };
    array(&answer["data"]).iter().map(|game| {
        let urls: Vec<String> = array(&game["thumbnails"]).iter().filter_map(picture).collect();
        json!({"universeId": game["universeId"], "pictures": urls})
    }).collect()
}

fn pictures_of(all: &[Value], universe: u64) -> Value {
    all.iter().find(|p| p["universeId"] == universe).map_or(json!([]), |p| p["pictures"].clone())
}

fn album(pictures: &Value) -> String {
    array(pictures).iter().filter_map(Value::as_str).map(|url| format!("![]({url})")).collect::<Vec<_>>().join("\n\n")
}

/// The part of the world a data center belongs to, as players name it. Empty if there is no name.
fn region(country: &str, city: &str) -> &'static str {
    const WEST: [&str; 7] = ["los angeles", "san jose", "seattle", "phoenix", "denver", "las vegas", "boardman"];
    const CENTRAL: [&str; 4] = ["dallas", "chicago", "kansas", "houston"];
    let city = city.to_lowercase();
    let is = |names: &[&str]| names.iter().any(|name| city.contains(name));
    match country.to_uppercase().as_str() {
        "US" if is(&WEST) => "US-WEST",
        "US" if is(&CENTRAL) => "US-CENTRAL",
        "US" => "US-EAST",
        "DE" | "GB" | "UK" | "NL" | "FR" | "PL" | "IE" | "ES" | "IT" | "SE" | "FI" | "NO" | "DK" => "EU",
        "JP" | "SG" | "HK" | "KR" | "IN" | "TW" | "TH" | "MY" | "ID" | "PH" | "VN" | "CN" => "ASIA",
        "AU" | "NZ" => "OCEANIA",
        "BR" | "CL" | "AR" | "CO" | "PE" | "MX" => "SOUTH-AMERICA",
        _ => "",
    }
}

/// Title and text for the place of a server, and the text for its address.
fn located(list: &Value, datacenter: u64, address: &str) -> Option<(String, String)> {
    let known = |entry: &&Value| entry["inactive"] != true && array(&entry["dataCenterIds"]).iter().any(|id| *id == datacenter);
    let place = &array(list).iter().find(known)?["location"];
    let country = Some(text(place, "country_name")).filter(|name| !name.is_empty()).unwrap_or(text(place, "country"));
    let parts: Vec<String> = [text(place, "city"), text(place, "region"), country].iter().map(|part| kit::short(part, 80)).filter(|part| !part.is_empty()).collect();
    let region = region(text(place, "country"), text(place, "city"));
    Some((parts.join(", "), if region.is_empty() { address.into() } else { format!("{address} ({region})") }))
}

/// What is known about the server of the running game.
async fn session(visit: &roblox_log::Visit) -> Value {
    let mut facts = json!({
        "joined": visit.joined.map(|at| at.timestamp()),
        "type": if visit.kind.is_empty() { "Regular" } else { visit.kind },
    });
    let address = visit.address.as_str();
    if let Some(id) = visit.datacenter {
        let list = get("https://apis.rovalra.com/v1/datacenters/list".into()).await.unwrap_or_default();
        if let Some((place, server)) = located(&list, id, address) {
            facts["place"] = json!(["Server Location (Datacenter)", place]);
            facts["server"] = json!(server);
            return facts;
        }
    }
    // This service has no https. It learns the address of the game server and nothing else.
    let guess = Request::get(format!("http://ip-api.com/json/{address}")).allow_http().timeout(6).json().await.unwrap_or_default();
    let country = kit::short(text(&guess, "country"), 80);
    facts["place"] = if country.is_empty() {
        json!(["Server Location (IP)", address])
    } else {
        json!(["Server Location (Geolocation)", format!("{country} ({address})")])
    };
    facts
}

async fn favorites(ctx: &ExtensionContext) -> Result<Vec<u64>, String> {
    Ok(array(&sdk::read_store(ctx, STORE).await?["games"]).iter().filter_map(whole).collect())
}

/// Changes the list of favorites. The text of a refusal is shown to the user.
fn arrange(list: &mut Vec<u64>, verb: &str, game: u64) -> Result<&'static str, String> {
    let at = list.iter().position(|id| *id == game);
    match (verb, at) {
        ("favorite", Some(_)) => Err("This game is already a favorite".into()),
        ("favorite", None) if list.len() >= MOST_FAVORITES => Err(format!("There is room for {MOST_FAVORITES} favorites. Remove one first.")),
        ("favorite", None) => {
            list.push(game);
            Ok("Added to Favourites")
        }
        (_, None) => Err("This game is not a favorite anymore".into()),
        ("unfavorite", Some(at)) => {
            list.remove(at);
            Ok("Removed from Favourites")
        }
        ("up", Some(0)) => Err("This game is already at the top".into()),
        ("up", Some(at)) => {
            list.swap(at, at - 1);
            Ok("Moved Up")
        }
        (_, Some(at)) if at + 1 == list.len() => Err("This game is already at the bottom".into()),
        (_, Some(at)) => {
            list.swap(at, at + 1);
            Ok("Moved Down")
        }
    }
}

/// The type of a picture by its first bytes.
fn mime(bytes: &[u8]) -> Option<&'static str> {
    let kinds: [(&[u8], &str); 4] = [(b"\xff\xd8\xff", "image/jpeg"), (b"\x89PNG", "image/png"), (b"GIF8", "image/gif"), (b"BM", "image/bmp")];
    kinds.iter().find(|(start, _)| bytes.starts_with(start)).map(|(_, mime)| *mime)
}

struct Roblox<'a> {
    command: &'a str,
}

impl Roblox<'_> {
    async fn load_user(&self, screen: &mut Value) -> Result<(), Fault> {
        const NOBODY: &str = "No User Found";
        if screen["id"].is_null() {
            let body = json!({"usernames": [screen["name"]], "excludeBannedUsers": false});
            // A look-up, although Roblox takes it as a POST.
            let answer = kit::judge(kit::read(|| Request::post("https://users.roblox.com/v1/usernames/users", body.clone())).await?, SERVICE)?;
            let id = whole(&answer["data"][0]["id"]).ok_or_else(|| Fault::titled(NOBODY, "There is no Roblox user with that name."))?;
            screen["id"] = json!(id);
        }
        let id = whole(&screen["id"]).ok_or_else(|| Fault::titled(NOBODY, "There is no Roblox user with that ID."))?;
        let (user, avatar, followers) = tokio::join!(
            get(format!("https://users.roblox.com/v1/users/{id}")),
            get(format!("https://thumbnails.roblox.com/v1/users/avatar?userIds={id}&size=720x720&format=Png&isCircular=false")),
            get(format!("https://friends.roblox.com/v1/users/{id}/followers/count")),
        );
        screen["user"] = user.map_err(|fault| unknown(fault, NOBODY, "There is no Roblox user with that ID."))?;
        screen["avatar"] = json!(avatar.ok().and_then(|answer| picture(&answer["data"][0])));
        screen["followers"] = followers.unwrap_or_default()["count"].clone();
        Ok(())
    }

    async fn load_game(&self, screen: &mut Value) -> Result<(), Fault> {
        const NOTHING: &str = "No Game Found";
        if let Some(place) = whole(&screen["place"]).filter(|_| screen["universe"].is_null()) {
            let answer = get(format!("https://apis.roblox.com/universes/v1/places/{place}/universe")).await;
            let answer = answer.map_err(|fault| unknown(fault, NOTHING, "There is no Roblox place with that ID."))?;
            screen["universe"] = json!(whole(&answer["universeId"]).ok_or_else(|| Fault::titled(NOTHING, "There is no Roblox place with that ID."))?);
        }
        let id = whole(&screen["universe"]).ok_or_else(|| Fault::titled(NOTHING, "Enter a Place ID or a Universe ID."))?;
        let ids = [id];
        let (game, album) = tokio::join!(games(&ids), pictures(&ids, 10));
        let game = game.map_err(|fault| unknown(fault, NOTHING, "There is no Roblox game with that Universe ID."))?;
        screen["game"] = game.first().cloned().ok_or_else(|| Fault::titled(NOTHING, "There is no Roblox game with that Universe ID."))?;
        screen["pictures"] = pictures_of(&album, id);
        Ok(())
    }

    async fn load_playing(&self, screen: &mut Value) -> Result<(), Fault> {
        screen["now"] = json!(Utc::now().timestamp());
        if screen["polling"] == true {
            return Ok(());
        }
        let visit = roblox_log::playing().await;
        screen["live"] = json!(visit.is_some());
        let Some(visit) = visit else {
            screen["game"] = Value::Null;
            return Ok(());
        };
        screen["universe"] = json!(visit.universe);
        let (game, session) = tokio::join!(self.load_game(screen), session(&visit));
        screen["session"] = session;
        game
    }

    async fn search(&self, screen: &mut Value) -> Result<(), Fault> {
        let users = screen["kind"] == "users";
        let query = text(screen, "query");
        if query.is_empty() {
            screen["rows"] = json!([]);
            return Ok(());
        }
        let mut pairs = vec![("searchQuery", query), ("pageToken", ""), ("sessionId", "1"), ("pageType", "all")];
        if users {
            pairs.insert(0, ("verticalType", "user"));
        }
        let answer = get(kit::address("https://apis.roblox.com/search-api/omni-search", &pairs)).await?;
        let kind = if users { "User" } else { "Game" };
        let found = array(&answer["searchResults"]).iter().filter(|group| group["contentGroupType"] == kind).flat_map(|group| array(&group["contents"]));
        let mut rows: Vec<Value> = vec![];
        for entry in found.filter(|entry| entry["isSponsored"] != true) {
            let id = whole(&entry[if users { "contentId" } else { "universeId" }]);
            if let Some(id) = id.filter(|id| rows.len() < MOST_FOUND && !rows.iter().any(|row| row["id"] == *id)) {
                rows.push(if users {
                    json!({"id": id, "name": kit::short(text(entry, "username"), 100), "about": kit::short(text(entry, "displayName"), 100), "verified": entry["hasVerifiedBadge"]})
                } else {
                    json!({"id": id, "name": kit::short(text(entry, "name"), 200), "place": whole(&entry["rootPlaceId"]), "creator": kit::short(text(entry, "creatorName"), 100),
                        "playing": entry["playerCount"], "likes": entry["totalUpVotes"], "dislikes": entry["totalDownVotes"]})
                });
            }
        }
        let ids: Vec<u64> = rows.iter().filter_map(|row| whole(&row["id"])).collect();
        if users {
            let ask: Vec<Value> = ids.iter().map(|id| json!({"requestId": id.to_string(), "targetId": id, "type": "AvatarHeadShot", "size": "150x150", "format": "webp"})).collect();
            let heads = match ids.is_empty() {
                true => Value::Null,
                false => Request::post("https://thumbnails.roblox.com/v1/batch", json!(ask)).json().await.unwrap_or_default(),
            };
            for row in &mut rows {
                let head = array(&heads["data"]).iter().find(|head| head["targetId"] == row["id"]);
                row["picture"] = json!(head.and_then(picture));
            }
        } else {
            let album = pictures(&ids, 3).await;
            for (row, id) in rows.iter_mut().zip(ids) {
                row["pictures"] = pictures_of(&album, id);
            }
        }
        screen["rows"] = json!(rows);
        Ok(())
    }

    async fn load_favorites(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let ids = favorites(ctx).await?;
        let (games, album) = tokio::join!(games(&ids), pictures(&ids, 3));
        let games = games?;
        let row = |id: &u64| match games.iter().find(|game| whole(&game["id"]) == Some(*id)) {
            Some(game) => json!({"id": id, "name": kit::short(text(game, "name"), 200), "place": whole(&game["rootPlaceId"]), "creator": creator(&game["creator"]),
                "playing": game["playing"], "pictures": pictures_of(&album, *id)}),
            // Roblox does not know it anymore. The user can still remove it.
            None => json!({"id": id, "name": format!("Game {id}"), "gone": true}),
        };
        screen["rows"] = ids.iter().map(row).collect();
        Ok(())
    }

    async fn load_image(&self, screen: &mut Value) -> Result<(), Fault> {
        const FAILED: &str = "No Picture";
        let id = whole(&screen["id"]).ok_or_else(|| Fault::titled("Not an Image ID", "Enter the number of a Roblox image."))?;
        // The picture itself lies on another server of Roblox. The request carries nothing private.
        let request = || Request::get(format!("https://assetdelivery.roblox.com/v1/asset/?ID={id}")).limit(20 * 1024 * 1024).follow();
        let reply = kit::read(request).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(Fault::titled(FAILED, "Roblox does not give this asset to everyone."));
        }
        if !reply.ok() {
            let fault = kit::judge(reply, SERVICE).err().unwrap_or_else(|| "Roblox did not send the picture".into());
            return Err(unknown(fault, FAILED, "Roblox has no asset with that ID."));
        }
        let mime = mime(&reply.body).ok_or_else(|| Fault::titled(FAILED, "This asset is not a picture."))?;
        if reply.body.len() > LARGEST_PICTURE {
            return Err(Fault::titled("Picture Too Large", "This picture is too large to show here.").link("Open in Browser", &image_link(id)));
        }
        screen["data"] = json!(format!("data:{mime};base64,{}", STANDARD.encode(&reply.body)));
        Ok(())
    }

    fn draw_user(&self, screen: &Value, view: &mut View) -> Page {
        let user = &screen["user"];
        let (name, display, id) = (kit::short(text(user, "name"), 100), kit::short(text(user, "displayName"), 100), whole(&screen["id"]).unwrap_or(0));
        let mut markdown = format!("# {} (@{})", ui::escape_markdown(&display), ui::escape_markdown(&name));
        if let Some(url) = screen["avatar"].as_str() {
            markdown += &format!("\n\n![]({url})");
        }
        let mut marks = vec![];
        for (field, mark) in [("hasVerifiedBadge", "Verified"), ("isBanned", "Banned")] {
            if user[field] == true {
                marks.push(mark);
            }
        }
        let copy = match screen["copy"] == "name" {
            true => kit::copy(view, "Copy Username", &name, "Username copied"),
            false => kit::copy(view, "Copy User ID", &id.to_string(), "User ID copied"),
        };
        let actions = vec![copy, view.action("Open in Browser", "open", format!("https://www.roblox.com/users/{id}/profile")), kit::refresh(view)];
        let rows = [
            ("User ID", id.to_string()),
            ("Display Name", display),
            ("Username", name.clone()),
            ("Account Created", day(text(user, "created"))),
            ("Followers", screen["followers"].as_i64().map(kit::grouped).unwrap_or_default()),
            ("Others", if marks.is_empty() { "Normal".into() } else { marks.join(", ") }),
        ];
        Page::new(name, kit::detail(&markdown, &rows, actions))
    }

    fn draw_game(&self, screen: &Value, view: &mut View) -> Page {
        let game = &screen["game"];
        let (name, universe, place) = (kit::short(text(game, "name"), 200), whole(&screen["universe"]).unwrap_or(0), whole(&game["rootPlaceId"]).unwrap_or(0));
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&name), album(&screen["pictures"]));
        let session = &screen["session"];
        let mut rows: Vec<(&str, String)> = vec![];
        if session.is_object() {
            let played = number(&screen["now"]).zip(number(&session["joined"])).map(|(now, joined)| Duration::try_from_secs_f64(now - joined).unwrap_or_default());
            rows.extend([
                (session["place"][0].as_str().unwrap_or("Server Location"), session["place"][1].as_str().unwrap_or_default().to_owned()),
                ("Server IP", text(session, "server").to_owned()),
                ("Session Time", played.map(|time| clock(time.as_secs())).unwrap_or_default()),
                ("Server Type", text(session, "type").to_owned()),
            ]);
        }
        let mut genres: Vec<String> = vec![];
        for genre in ["genre_l2", "genre_l1", "genre"].map(|field| kit::short(text(game, field), 60)) {
            if !genre.is_empty() && !genres.contains(&genre) {
                genres.push(genre);
            }
        }
        rows.extend([
            ("Name", name.clone()),
            ("Creator", Some(creator(&game["creator"])).filter(|c| !c.is_empty()).unwrap_or("Unknown".into())),
            ("Playing", format!("{} players", grouped(&game["playing"]))),
            ("Visits", format!("{} visits", grouped(&game["visits"]))),
            ("Favorites", format!("{} favorites", grouped(&game["favoritedCount"]))),
            ("Updated", updated(text(game, "updated"), Utc::now())),
            ("Genre", genres.join(", ")),
            ("Universe ID", universe.to_string()),
            ("Root Place ID", place.to_string()),
        ]);
        let actions = vec![
            view.action("Open in Browser", "open", game_link(place)),
            kit::copy(view, "Copy Universe ID", &universe.to_string(), "Universe ID copied"),
            kit::copy(view, "Copy Root Place ID", &place.to_string(), "Place ID copied"),
            view.action("Play with Roblox", "play", place),
            view.action("Open in Roblox Studio", "edit", place),
            view.action("View Places", "push", json!({"kind": "places", "universe": universe})),
            view.action("Add to Favourites", "favorite", universe),
            kit::refresh(view),
        ];
        Page::new(name, kit::detail(&markdown, &rows, actions))
    }

    fn draw_games(&self, screen: &Value, view: &mut View) -> Page {
        let own = screen["kind"] == "favorites";
        let title = if own { "Favourite Games" } else { "Search Games" };
        let rows = array(&screen["rows"]);
        if rows.is_empty() {
            let actions = [kit::refresh(view)];
            let (head, body) = match (own, text(screen, "query").is_empty()) {
                (true, _) => ("No Favourites", "Add games with “Add to Favourites” in the other commands."),
                (_, true) => ("Search for Games", "Type the name of a game."),
                _ => ("No Games Found", "Roblox found nothing for this search."),
            };
            return Page::new(title, kit::nothing(head, body, &actions));
        }
        let favorites: Vec<u64> = array(&screen["favorites"]).iter().filter_map(whole).collect();
        let items = rows.iter().map(|game| {
            let id = whole(&game["id"]).unwrap_or(0);
            let mut actions = vec![];
            if game["gone"] != true {
                actions.push(view.action("View", "push", json!({"kind": "game", "universe": id})));
            }
            if let Some(place) = whole(&game["place"]) {
                actions.push(view.action("Play with Roblox", "play", place));
            }
            actions.push(match own || favorites.contains(&id) {
                true => view.action("Remove from Favourites", "unfavorite", id),
                false => view.action("Add to Favourites", "favorite", id),
            });
            if own {
                actions.extend([view.action("Move Up", "up", id), view.action("Move Down", "down", id)]);
            }
            actions.push(kit::refresh(view));
            let name = text(game, "name");
            let mut item = Row { id: &id.to_string(), title: name, actions, ..Row::default() }.build();
            let votes = |field: &str, word: &str| game[field].as_i64().filter(|n| *n > 0).map(|n| format!("{} {word}", kit::grouped(n))).unwrap_or_default();
            let playing = if game["gone"] == true { "Not available anymore".into() } else { format!("{} players", grouped(&game["playing"])) };
            kit::aside(&mut item, &album(&game["pictures"]), &[
                ("Universe ID", id.to_string()),
                ("Name", name.to_owned()),
                ("Creator", text(game, "creator").to_owned()),
                ("Playing", playing),
                ("Likes", votes("likes", "likes")),
                ("Dislikes", votes("dislikes", "dislikes")),
            ]);
            item
        });
        Page::new(title, kit::list(items.collect(), json!({"isShowingDetail": true, "searchBarPlaceholder": "Search"})))
    }

    fn draw_users(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        if rows.is_empty() {
            let actions = [kit::refresh(view)];
            let (head, body) = match text(screen, "query").is_empty() {
                true => ("Search for Users", "Type a user name."),
                false => ("No Users Found", "Roblox found nobody for this search."),
            };
            return Page::new("Search Users", kit::nothing(head, body, &actions));
        }
        let items = rows.iter().map(|user| {
            let id = kit::id(&user["id"]);
            let actions = vec![view.action("View", "push", json!({"kind": "user", "id": user["id"]})), kit::refresh(view)];
            let icon = user["picture"].as_str().map_or(kit::icon("person", "secondarytext"), |url| json!({"source": url}));
            let accessories = if user["verified"] == true { vec![kit::tag("Verified", "#0066ff")] } else { vec![] };
            Row { id: &id, title: text(user, "name"), subtitle: text(user, "about"), icon, accessories, actions, ..Row::default() }.build()
        });
        Page::new("Search Users", kit::list(items.collect(), json!({"searchBarPlaceholder": "Search"})))
    }

    fn draw_places(&self, screen: &Value, view: &mut View) -> Page {
        let rows: Vec<(u64, &Value)> = array(&screen["rows"]).iter().filter_map(|place| Some((whole(&place["id"])?, place))).take(kit::ROWS).collect();
        if rows.is_empty() {
            let actions = [kit::refresh(view)];
            return Page::new("Places", kit::nothing("No Places", "Roblox lists no places for this game.", &actions));
        }
        let items = rows.into_iter().map(|(id, place)| {
            let actions = vec![
                view.action("Open in Browser", "open", game_link(id)),
                kit::copy(view, "Copy Place ID", &id.to_string(), "Place ID copied"),
                view.action("Open in Roblox Studio", "edit", id),
                kit::refresh(view),
            ];
            Row { id: &id.to_string(), title: text(place, "name"), actions, ..Row::default() }.build()
        });
        Page::new("Places", kit::list(items.collect(), json!({})))
    }
}

/// The page the original opens for a picture. It belongs to somebody else than Roblox.
fn image_link(id: u64) -> String {
    format!("https://api.toilettowerdefense.com/image/{id}")
}

impl App for Roblox<'_> {
    fn home(&self, payload: &Value) -> Value {
        let (given, own, launch) = (&payload["argumentValues"], &payload["preferences"], &payload["launchContext"]);
        let filled = |field: &str| Some(text(given, field).trim()).filter(|value| !value.is_empty());
        // An id that is not a number becomes 0, which no user and no game has.
        let id = |value: &Value| json!(whole(value).unwrap_or(0));
        match self.command {
            "show-user" => match (filled("username"), filled("id")) {
                (Some(name), _) => json!({"kind": "user", "name": ui::clean_line(name.trim_start_matches('@'), 100)}),
                (_, Some(_)) => json!({"kind": "user", "id": id(&given["id"]), "copy": "name"}),
                _ => json!({"kind": "wrong", "title": "Nothing to Look Up", "message": "Enter a username or a user ID."}),
            },
            "get-my-account" => match whole(&own["myUserId"]) {
                Some(id) => json!({"kind": "user", "id": id}),
                None => json!({"kind": "wrong", "title": "User ID Missing", "message": "Enter your Roblox user ID in the extension settings. It is the number in the address of your profile page.", "settings": true}),
            },
            "show-game" => {
                let universe = whole(&launch["universeId"]).or(whole(&given["universeId"]));
                match universe.or(whole(&given["placeId"])) {
                    Some(_) => json!({"kind": "game", "universe": universe, "place": given["placeId"]}),
                    None => json!({"kind": "wrong", "title": "Nothing to Look Up", "message": "Enter a valid Place ID or Universe ID."}),
                }
            }
            "search-users" | "search-games" => {
                let kind = if self.command == "search-users" { "users" } else { "games" };
                json!({"kind": kind, "server": true, "query": ui::clean_line(text(given, "startingQuery"), 300)})
            }
            "favourite-games" => json!({"kind": "favorites"}),
            "show-image" => json!({"kind": "image", "id": id(&given["id"])}),
            _ => json!({"kind": "playing"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "user" => self.load_user(screen).await,
            "game" => self.load_game(screen).await,
            "playing" => self.load_playing(screen).await,
            "image" => self.load_image(screen).await,
            "places" => {
                let id = whole(&screen["universe"]).unwrap_or(0);
                let answer = get(format!("https://develop.roblox.com/v1/universes/{id}/places?isUniverseCreation=false&limit=100&sortOrder=Asc")).await?;
                screen["rows"] = array(&answer["data"]).iter().map(|place| json!({"id": place["id"], "name": kit::short(text(place, "name"), 200)})).collect();
                Ok(())
            }
            "favorites" => self.load_favorites(ctx, screen).await,
            "users" => self.search(screen).await,
            "games" => {
                screen["favorites"] = json!(favorites(ctx).await?);
                self.search(screen).await
            }
            _ => Err(Fault { settings: screen["settings"] == true, ..Fault::titled(text(screen, "title"), text(screen, "message")) }),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "user" => self.draw_user(screen, view),
            "users" => self.draw_users(screen, view),
            "games" | "favorites" => self.draw_games(screen, view),
            "places" => self.draw_places(screen, view),
            "image" => {
                let id = whole(&screen["id"]).unwrap_or(0);
                let actions = vec![view.action("Open in Browser", "open", image_link(id)), kit::refresh(view)];
                Page::new(format!("Image {id}"), kit::detail(&format!("# Image {id}\n\n![]({})", text(screen, "data")), &[], actions))
            }
            "playing" if screen["game"].is_null() => {
                let actions = vec![view.action("Favourite Games", "launch", json!({"command": "favourite-games"})), kit::refresh(view)];
                Page::new("Playing Game", kit::detail("# Not in a Game\n\nRoblox is not running a game at the moment.", &[], actions))
            }
            _ => Page { poll: (screen["live"] == true).then_some(1000), ..self.draw_game(screen, view) },
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let Some(id) = whole(&data) else { return Err("Roblox gave no ID for this".into()) };
        match verb {
            "play" => start(ctx, &play_link(id)).await?,
            "edit" => start(ctx, &studio_link(id)).await?,
            _ => {
                let verb = verb.to_owned();
                let (said, list) = kit::change(ctx, STORE, move |store| {
                    let mut list: Vec<u64> = array(&store["games"]).iter().filter_map(whole).collect();
                    let said = arrange(&mut list, &verb, id)?;
                    *store = json!({"games": list});
                    Ok((said, list))
                })
                .await?;
                screen["favorites"] = json!(list);
                let name = kit::array(&screen["rows"]).iter().find(|row| row["id"] == id).map(|row| text(row, "name").to_owned());
                let name = name.unwrap_or_else(|| kit::short(text(&screen["game"], "name"), 200));
                if screen["kind"] == "favorites" {
                    return Ok(After::Changed(said.into(), name));
                }
                return Ok(After::Said(said.into(), name));
            }
        }
        Ok(After::Redraw)
    }
}

/// The number of people in one game.
pub struct Players;

impl Source for Players {
    const KEY: &'static str = "favourite-game-players";
    const NAME: &'static str = "Favourite Game Players";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(_ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let id = whole(&preferences["gameId"]).ok_or("Set the Universe ID of a game in the extension settings")?;
        let found = games(&[id]).await.map_err(|fault| fault.message)?;
        let game = found.first().ok_or("Roblox knows no game with this Universe ID")?;
        let playing = game["playing"].as_u64().unwrap_or(0);
        let mut menu = Menu::named(&compact(playing), &format!("{}: {} players", kit::short(text(game, "name"), 100), grouped(&game["playing"])));
        menu.label(text(game, "name"));
        menu.action("View Game", json!({"view": id}));
        if let Some(place) = whole(&game["rootPlaceId"]) {
            menu.action("Play Game", json!({"start": play_link(place)}));
            menu.action("Edit Game", json!({"start": studio_link(place)}));
        }
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        match data["start"].as_str() {
            Some(link) => start(ctx, link).await,
            None => kit::launch(ctx, "show-game", json!({"universeId": data["view"]})).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "favourite-game-players" {
        return kit::serve(&Roblox { command }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let game = &payload["preferences"]["gameId"];
    if whole(game).is_none() {
        return Err("Enter the Universe ID of a game in the settings of this command".into());
    }
    tray::enable::<Players>(ctx, json!({"gameId": game})).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short() {
        let cases = [(0, "0"), (999, "999"), (1000, "1K"), (1234, "1.2K"), (1250, "1.3K"), (99_949, "99.9K"), (999_949, "999.9K"), (999_950, "1M"), (2_500_000_000, "2.5B")];
        for (count, shown) in cases {
            assert_eq!(compact(count), shown, "{count}");
        }
        compact(u64::MAX);
        assert_eq!([0, 59, 61, 3723].map(clock), ["0:00", "0:59", "1:01", "1:02:03"]);
    }

    #[test]
    fn ids_and_links() {
        assert_eq!((whole(&json!(" 12 ")), whole(&json!(5)), whole(&json!("0")), whole(&json!("1e3")), whole(&json!(-1)), whole(&json!(1.5))), (Some(12), Some(5), None, None, None, None));
        let done = |url: &str| picture(&json!({"state": "Completed", "imageUrl": url}));
        assert!(done("https://tr.rbxcdn.com/a/768/Png").is_some());
        for bad in ["http://a.example/x", "https://a.example/x)![](https://b.example", "javascript:x", ""] {
            assert_eq!(done(bad), None, "{bad}");
        }
        assert_eq!(picture(&json!({"state": "Pending", "imageUrl": "https://a.example/x"})), None);
    }

    #[test]
    fn times_are_told_as_distance_within_a_day() {
        let now = "2026-06-10T12:00:00Z".parse().unwrap();
        assert_eq!(updated("2026-06-10T11:59:59Z", now), "1 second ago");
        assert_eq!(updated("2026-06-10T11:58:00Z", now), "2 minutes ago");
        assert_eq!(updated("2026-06-10T09:00:00Z", now), "3 hours ago");
        assert!(updated("2025-01-10T09:00:00Z", now).starts_with("2025-01-"));
        assert_eq!((updated("junk", now), updated("2027-01-01T00:00:00Z", now)), (String::new(), "0 seconds ago".into()));
    }

    #[test]
    fn favorites_keep_their_order() {
        let mut list = vec![1, 2, 3];
        assert_eq!(arrange(&mut list, "down", 1), Ok("Moved Down"));
        assert_eq!(arrange(&mut list, "up", 3), Ok("Moved Up"));
        assert_eq!(list, [2, 3, 1]);
        for (verb, game) in [("up", 2), ("down", 1), ("favorite", 3), ("unfavorite", 9), ("up", 9)] {
            assert!(arrange(&mut list, verb, game).is_err(), "{verb} {game}");
        }
        arrange(&mut list, "unfavorite", 3).unwrap();
        assert_eq!(list, [2, 1]);
        let mut full: Vec<u64> = (1..=20).collect();
        assert!(arrange(&mut full, "favorite", 99).unwrap_err().contains("20"));
    }

    #[test]
    fn servers_are_located() {
        let list = json!([{"dataCenterIds": [1], "location": {"city": "Old"}, "inactive": true},
            {"dataCenterIds": [1, 2], "location": {"city": "Dallas", "region": "Texas", "country": "US", "country_name": "United States"}},
            {"dataCenterIds": [3], "location": {"city": "Kyiv", "country": "UA"}}]);
        assert_eq!(located(&list, 1, "1.2.3.4"), Some(("Dallas, Texas, United States".into(), "1.2.3.4 (US-CENTRAL)".into())));
        assert_eq!(located(&list, 3, "1.2.3.4"), Some(("Kyiv, UA".into(), "1.2.3.4".into())));
        assert_eq!((located(&list, 9, "x"), located(&json!("junk"), 1, "x")), (None, None));
        assert_eq!((mime(b"\x89PNG\r\n"), mime(b"<roblox"), mime(b"")), (Some("image/png"), None, None));
    }
}
