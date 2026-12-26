//! Lotus: Magic: The Gathering cards, their rulings and their sets, from Scryfall.
//!
//! Scryfall asks its clients to say who they are, to accept JSON, and to leave 500 ms between
//! searches and 100 ms between other requests. All requests of this program wait in one line.
use crate::{
    kit::{self, text, After, App, Fact, Fault, View},
    number,
};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::{sync::Mutex, time::Instant};

const API: &str = "https://api.scryfall.com";
const SERVICE: &str = "Scryfall";
const STORE: &str = "cards";
const RECENT: usize = 14;
/// Six pages of 175 cards.
const MOST: usize = 1050;
const SETS_AT_ONCE: usize = 100;

/// One answer of Scryfall. Nothing is asked twice, because that is what its limits forbid.
async fn ask(url: &str) -> Result<web::Reply, Fault> {
    /// When the next request may leave.
    static NEXT: Mutex<Option<Instant>> = Mutex::const_new(None);
    let pause = if url.contains("/cards/search") || url.contains("/cards/random") { 500 } else { 100 };
    {
        let mut next = NEXT.lock().await;
        if let Some(next) = *next {
            tokio::time::sleep_until(next).await;
        }
        *next = Some(Instant::now() + Duration::from_millis(pause));
    }
    let request = web::Request::get(url).header("Accept", "application/json;q=0.9,*/*;q=0.8").limit(8 << 20).timeout(15);
    request.send().await.map_err(|error| Fault::titled("No Connection", error))
}

/// The parts of a card that are shown, so that a long search stays small.
fn slim(card: &Value) -> Option<Value> {
    let name = kit::show(&card["name"]);
    if name.is_empty() {
        return None;
    }
    let mut out = json!({"faces": [], "keywords": [], "produced": []});
    for field in ["id", "name", "set", "set_name", "type_line", "mana_cost", "power", "toughness", "collector_number", "rarity", "artist"] {
        out[field] = json!(kit::show(&card[field]));
    }
    for field in ["oracle_text", "flavor_text"] {
        out[field] = json!(ui::bounded(text(card, field), 10_000));
    }
    for field in ["scryfall_uri", "rulings_uri"] {
        out[field] = json!(kit::picture(&card[field]));
    }
    out["cmc"] = json!(card["cmc"].as_f64().map(number::write).unwrap_or_default());
    out["usd"] = json!(kit::show(&card["prices"]["usd"]));
    out["foil"] = json!(kit::show(&card["prices"]["usd_foil"]));
    let words = |list: &Value| -> Vec<String> { kit::array(list).iter().take(60).map(kit::show).filter(|word| !word.is_empty()).collect() };
    out["keywords"] = json!(words(&card["keywords"]));
    out["produced"] = json!(words(&card["produced_mana"]));
    let faces = kit::array(&card["card_faces"]);
    let pictures = if card["image_uris"].is_object() { &card["image_uris"] } else { &card["card_faces"][0]["image_uris"] };
    // The original shows the PNG, which can be larger than what the app accepts.
    out["tile"] = json!(kit::picture(&pictures["normal"]));
    out["large"] = json!(kit::picture(&pictures["large"]).or_else(|| kit::picture(&pictures["png"])));
    let face = |face: &Value| {
        json!({
            "name": kit::show(&face["name"]), "mana_cost": kit::show(&face["mana_cost"]), "artist": kit::show(&face["artist"]),
            "oracle_text": ui::bounded(text(face, "oracle_text"), 10_000), "flavor_text": ui::bounded(text(face, "flavor_text"), 10_000),
        })
    };
    out["faces"] = faces.iter().take(10).map(face).collect();
    Some(out)
}

/// Text of a card, where every line is a paragraph.
fn paragraphs(raw: &str) -> String {
    raw.lines().map(ui::escape_markdown).collect::<Vec<_>>().join("\n\n")
}

/// The colours the original gives to the five kinds of mana.
fn mana(symbol: &str) -> (String, &'static str) {
    let color = match symbol {
        "W" => "#F5CF76",
        "U" => "#4490C3",
        "B" => "#000000",
        "R" => "#ED5F67",
        "G" => "#5DC553",
        _ => "raycast-primary-text",
    };
    (symbol.into(), color)
}

/// "{2}{W}{W}" as its symbols. Symbols of more than one letter are kept too: {10}, {W/U}.
fn symbols(cost: &str) -> Vec<(String, &'static str)> {
    cost.split('{').skip(1).filter_map(|part| part.split_once('}')).map(|(symbol, _)| mana(symbol)).collect()
}

fn rarity(raw: &str) -> (String, &'static str) {
    let color = match raw {
        "uncommon" => "#AACADA",
        "rare" => "#E2CE96",
        "mythic" => "#DB7B3B",
        _ => "raycast-primary-text",
    };
    let mut letters = raw.chars();
    (letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default(), color)
}

fn facts(card: &Value) -> Vec<Fact> {
    let of = |name: &str| text(card, name).to_owned();
    let tags = |name: &str| -> Vec<String> { kit::array(&card[name]).iter().map(kit::show).collect() };
    let faces = kit::array(&card["faces"]);
    let mut facts = vec![kit::label("Name", of("name")), kit::label("Type", of("type_line"))];
    if text(card, "mana_cost").is_empty() {
        facts.extend(faces.iter().map(|face| Fact::Tags(format!("Mana ({})", text(face, "name")), symbols(text(face, "mana_cost")))));
    } else {
        facts.push(Fact::Tags("Mana".into(), symbols(text(card, "mana_cost"))));
    }
    facts.push(Fact::Tags("Produced Mana".into(), tags("produced").iter().map(|symbol| mana(symbol)).collect()));
    facts.extend([kit::label("CMC", of("cmc")), kit::label("Power", of("power")), kit::label("Toughness", of("toughness"))]);
    let keywords = tags("keywords");
    if !keywords.is_empty() {
        facts.push(Fact::Line);
        facts.push(Fact::Tags("Keywords".into(), keywords.into_iter().map(|word| (word, "")).collect()));
    }
    facts.push(Fact::Line);
    facts.push(kit::label("Set", of("set_name")));
    if !text(card, "rarity").is_empty() {
        facts.push(Fact::Tags("Rarity".into(), vec![rarity(text(card, "rarity"))]));
    }
    facts.push(kit::label("Collector Number", of("collector_number")));
    let mut prices = vec![];
    if !text(card, "usd").is_empty() {
        prices.push((format!("${}", text(card, "usd")), ""));
    }
    if !text(card, "foil").is_empty() {
        prices.push((format!("Foil: ${}", text(card, "foil")), ""));
    }
    if !prices.is_empty() {
        facts.push(Fact::Line);
        facts.push(Fact::Tags("Prices".into(), prices));
    }
    facts.push(Fact::Line);
    if text(card, "artist").is_empty() {
        facts.extend(faces.iter().map(|face| kit::label(&format!("Artist ({})", text(face, "name")), text(face, "artist").into())));
    } else {
        facts.push(kit::label("Artist", of("artist")));
    }
    facts.push(Fact::Link(SERVICE, of("scryfall_uri")));
    facts
}

/// What can be done with a card everywhere.
fn shared(card: &Value, view: &mut View) -> Vec<String> {
    let name = text(card, "name");
    let mut ids = vec![];
    if let Some(url) = card["scryfall_uri"].as_str() {
        ids.push(view.action("Open in Browser", "open", url));
    }
    ids.push(view.action("View All Cards in Set", "push", search(&format!("s:{}", text(card, "set")))));
    ids.push(kit::copy(view, "Copy Card Name", name, "Copied to Clipboard"));
    ids.push(kit::copy(view, "Copy Card for Scryfall Slackbot", &format!("[[{name}]]"), "Copied to Clipboard"));
    ids
}

fn card_page(screen: &Value, view: &mut View) -> (String, Value) {
    let card = &screen["card"];
    let faces = kit::array(&card["faces"]);
    let mut markdown = card["large"].as_str().map(|url| format!("![]({})\n\n", kit::bracket(url))).unwrap_or_default();
    if text(card, "oracle_text").is_empty() {
        let parts = faces.iter().filter(|face| !text(face, "oracle_text").is_empty());
        let parts = parts.map(|face| format!("**{}**\n\n{}", ui::escape_markdown(text(face, "name")), paragraphs(text(face, "oracle_text"))));
        markdown.push_str(&parts.collect::<Vec<_>>().join("\n\n---\n\n"));
    } else {
        markdown.push_str(&paragraphs(text(card, "oracle_text")));
    }
    let flavours = std::iter::once(card).chain(faces).map(|side| text(side, "flavor_text")).filter(|flavour| !flavour.is_empty());
    for line in flavours.flat_map(str::lines).filter(|line| !line.trim().is_empty()) {
        markdown.push_str(&format!("\n\n*{}*", ui::escape_markdown(line.trim())));
    }
    let rulings = kit::array(&screen["rulings"]);
    if !rulings.is_empty() {
        markdown.push_str("\n\n### Rulings");
    }
    for ruling in rulings {
        markdown.push_str(&format!("\n\n*{}* — {}", ui::escape_markdown(text(ruling, "date")), paragraphs(text(ruling, "comment"))));
    }
    if let Some(note) = screen["note"].as_str() {
        markdown.push_str(&format!("\n\n---\n\n{}", ui::escape_markdown(note)));
    }
    let mut ids = shared(card, view);
    if screen["kind"] == "random" {
        ids.push(view.action("Show Another Card", "refresh", Value::Null));
        kit::shortcut(view, &["cmd"], "r");
    }
    (text(card, "name").into(), kit::detail(&markdown, facts(card), ids))
}

fn search(query: &str) -> Value {
    json!({"kind": "search", "grid": true, "search": "remote", "query": query})
}

fn columns(screen: &Value) -> &str {
    screen["columns"].as_str().filter(|size| ["3", "4", "5"].contains(size)).unwrap_or("4")
}

fn search_page(screen: &Value, view: &mut View) -> (String, Value) {
    let blank = text(screen, "query").is_empty();
    let list = if blank { "recent" } else { "cards" };
    let tiles = kit::array(&screen[list]).iter().enumerate().map(|(index, card)| {
        let mut ids = vec![view.action("View Card Details", "card", json!([list, index]))];
        ids.extend(shared(card, view));
        let picture = card["tile"].as_str().map_or_else(|| kit::icon("document", "SecondaryText"), |url| json!(url));
        kit::tile(&format!("{list}-{index}"), text(card, "name"), text(card, "set_name"), picture, ids)
    });
    let mut tiles: Vec<Value> = tiles.collect();
    if tiles.is_empty() {
        let (title, message) = match (blank, text(screen, "note")) {
            (true, _) => ("Search for Cards", "Type a name, or use the search syntax of Scryfall, such as “t:dragon c:r”."),
            (_, "") => ("Nothing Found", "No card matches this search."),
            (_, note) => ("Nothing Found", note),
        };
        tiles.push(kit::nothing(screen, title, message, &[]));
    } else if blank {
        tiles = vec![kit::section("Recently searched cards", "", tiles)];
    }
    let mut props = kit::props(screen, "Search for cards", !blank && screen["more"] == true);
    for (name, value) in [("aspectRatio", "2/3"), ("inset", "small"), ("fit", "fill")] {
        props = kit::also(props, name, value);
    }
    let size = columns(screen).parse::<u8>().unwrap_or(4);
    ("Search Cards".into(), kit::collection(screen, tiles, kit::also(props, "columns", size)))
}

fn sets_page(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query").to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let fits = |set: &&Value| {
        let name = format!("{} {}", text(set, "name"), text(set, "code")).to_lowercase();
        words.iter().all(|word| name.contains(word))
    };
    let shown = kit::count(&screen["shown"]).max(1) * SETS_AT_ONCE;
    let mut found = kit::array(&screen["sets"]).iter().filter(fits);
    let mut rows: Vec<Value> = found
        .by_ref()
        .take(shown)
        .map(|set| {
            let (code, released) = (text(set, "code"), text(set, "released"));
            // The symbols are black drawings, which nobody sees on a dark window.
            let icon = json!({"source": {"light": set["icon"].as_str().unwrap_or("raycast-star"), "dark": "raycast-star"}, "tintColor": "PrimaryText"});
            let extras = [format!("Code: {code}"), if released.is_empty() { String::new() } else { format!("Release: {released}") }];
            let ids = vec![view.action("View Cards in Set", "push", search(&format!("s:{code}")))];
            kit::row(code, text(set, "name"), &format!("{} cards", kit::count(&set["cards"])), icon, &extras, ids)
        })
        .collect();
    let more = found.next().is_some();
    if rows.is_empty() {
        rows.push(kit::nothing(screen, "No Sets Found", "Try another name or code.", &[]));
    }
    ("Search Sets".into(), kit::collection(screen, rows, kit::props(screen, "Search for sets", more)))
}

/// Rulings are an extra: without them the card is still worth showing.
async fn rulings(screen: &mut Value) {
    screen["rulings"] = json!([]);
    screen["note"] = Value::Null;
    let url = text(&screen["card"], "rulings_uri").to_owned();
    if !url.starts_with(&format!("{API}/")) {
        return;
    }
    let answer = match ask(&url).await {
        Ok(reply) => kit::judge(&reply, SERVICE),
        Err(fault) => Err(fault),
    };
    match answer {
        Ok(answer) => {
            let ruling = |ruling: &Value| json!({"date": kit::show(&ruling["published_at"]), "comment": ui::bounded(text(ruling, "comment"), 5000)});
            screen["rulings"] = kit::array(&answer["data"]).iter().take(200).map(ruling).collect();
        }
        Err(fault) => screen["note"] = json!(format!("The rulings could not be loaded. {}", fault.message)),
    }
}

async fn find(screen: &mut Value) -> Result<(), Fault> {
    let appending = screen["appending"] == true;
    let query = text(screen, "query").to_owned();
    if query.is_empty() {
        return Ok(());
    }
    let page = if appending { kit::count(&screen["page"]) + 1 } else { 1 };
    let reply = ask(&kit::address(&format!("{API}/cards/search"), &[("q", &query), ("page", &page.to_string())])).await?;
    let answer = reply.json().unwrap_or_default();
    screen["note"] = Value::Null;
    if matches!(reply.status, 400 | 404) && answer["object"] == "error" {
        // Not a fault: this is how Scryfall says that nothing matches or that the search is wrong.
        screen["note"] = json!(kit::show(&answer["details"]));
        screen["cards"] = json!([]);
        screen["more"] = json!(false);
        return Ok(());
    }
    let answer = kit::judge(&reply, SERVICE)?;
    let found = answer["data"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
    let mut cards = if appending { kit::array(&screen["cards"]).to_vec() } else { vec![] };
    cards.extend(found.iter().filter_map(slim));
    screen["more"] = json!(answer["has_more"] == true && cards.len() < MOST);
    screen["cards"] = Value::Array(cards);
    screen["page"] = json!(page);
    Ok(())
}

struct Lotus;

impl App for Lotus {
    fn home(&self, command: &str, _: &Value) -> Value {
        match command {
            "viewRandomCard" => json!({"kind": "random"}),
            "searchSets" => json!({"kind": "sets", "search": "here", "query": "", "shown": 1}),
            _ => search(""),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "card" => rulings(screen).await,
            "random" => {
                let answer = kit::judge(&ask(&format!("{API}/cards/random")).await?, SERVICE)?;
                screen["card"] = slim(&answer).ok_or_else(|| kit::unreadable(SERVICE))?;
                rulings(screen).await;
            }
            "sets" if screen["appending"] == true => screen["shown"] = json!(kit::count(&screen["shown"]) + 1),
            "sets" => {
                let answer = kit::judge(&ask(&format!("{API}/sets")).await?, SERVICE)?;
                let sets = answer["data"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
                let set = |set: &Value| {
                    json!({
                        "name": kit::show(&set["name"]), "code": kit::show(&set["code"]), "cards": set["card_count"],
                        "released": kit::show(&set["released_at"]), "icon": kit::picture(&set["icon_svg_uri"]),
                    })
                };
                screen["sets"] = sets.iter().take(5000).map(set).filter(|set| !text(set, "code").is_empty()).collect();
                // All sets are here; "more" only says that the list may be scrolled further.
                screen["more"] = json!(true);
            }
            _ => {
                self.resume(ctx, payload, screen).await?;
                find(screen).await?;
            }
        }
        Ok(())
    }

    /// The number of columns and the recent cards may have changed on a screen above.
    async fn resume(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "search" {
            let store = sdk::read_store(ctx, STORE).await?;
            screen["columns"] = store["columns"].clone();
            screen["recent"] = store["recent"].clone();
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let sizes = ["3", "4", "5"].map(|size| (size.to_owned(), format!("{size} Columns"))).to_vec();
        (screen["kind"] == "search").then(|| kit::menu(view, "Select grid size", columns(screen), "columns", &[("Grid Size", sizes)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "card" | "random" => card_page(screen, view),
            "sets" => sets_page(screen, view),
            _ => search_page(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "columns" {
            let size = json!(kit::chosen(payload));
            screen["columns"] = size.clone();
            sdk::update_store(ctx, STORE, move |store| {
                kept(store, "columns", size);
                Ok(())
            })
            .await?;
            return Ok(After::Redraw);
        }
        let list = data[0].as_str().unwrap_or_default();
        let card = kit::array(&screen[list]).get(kit::count(&data[1])).cloned().ok_or("This card is not in the list any more")?;
        let opened = card.clone();
        sdk::update_store(ctx, STORE, move |store| {
            let mut recent = vec![opened];
            recent.extend(kit::array(&store["recent"]).iter().filter(|known| known["id"] != recent[0]["id"]).take(RECENT - 1).cloned().collect::<Vec<_>>());
            kept(store, "recent", Value::Array(recent));
            Ok(())
        })
        .await?;
        Ok(After::Push(json!({"kind": "card", "card": card})))
    }
}

/// Puts one value into a store, which may be new or damaged.
fn kept(store: &mut Value, name: &str, value: Value) {
    if !store.is_object() {
        *store = json!({});
    }
    store[name] = value;
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Lotus, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mana_is_split_into_symbols() {
        let names = |cost| symbols(cost).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names("{2}{W}{W/U}{10}"), ["2", "W", "W/U", "10"]);
        assert!(names("").is_empty() && names("{W").is_empty() && names("}{").is_empty());
        assert_eq!(mana("U").1, "#4490C3");
    }

    #[test]
    fn rarities_have_a_capital() {
        assert_eq!(rarity("mythic"), ("Mythic".into(), "#DB7B3B"));
        assert_eq!(rarity("").0, "");
    }

    #[test]
    fn cards_with_two_faces_show_the_first_picture() {
        let card = json!({"name": "A // B", "cmc": 3.0, "card_faces": [
            {"name": "A", "mana_cost": "{R}", "image_uris": {"normal": "https://e.org/n.jpg", "png": "https://e.org/p.png"}}, {"name": "B"},
        ]});
        let card = slim(&card).unwrap();
        assert_eq!((text(&card, "tile"), text(&card, "large"), text(&card, "cmc")), ("https://e.org/n.jpg", "https://e.org/p.png", "3"));
        assert_eq!(kit::array(&card["faces"]).len(), 2);
        assert!(slim(&json!({"name": ""})).is_none() && slim(&json!([])).is_none());
        // Drawing never fails, whatever is missing.
        assert_eq!(card_page(&json!({"card": card}), &mut View::default()).0, "A // B");
        assert_eq!(card_page(&json!({}), &mut View::default()).0, "");
    }
}
