//! Yu-Gi-Oh! Card Lookup: search cards on YGOPRODeck and read text, values and prices.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://db.ygoprodeck.com/api/v7/cardinfo.php";
const SITE: &str = "https://ygoprodeck.com";
const PAGE: i64 = 50;
const MORE_THAN: usize = 3;

/// The card types of the API, which are also its filter values.
const TYPES: [&str; 29] = [
    "Effect Monster", "Flip Effect Monster", "Fusion Monster", "Gemini Monster", "Link Monster", "Normal Monster",
    "Normal Tuner Monster", "Pendulum Effect Fusion Monster", "Pendulum Effect Monster", "Pendulum Effect Ritual Monster",
    "Pendulum Flip Effect Monster", "Pendulum Normal Monster", "Pendulum Tuner Effect Monster", "Ritual Effect Monster",
    "Ritual Monster", "Skill Card", "Spell Card", "Spirit Monster", "Synchro Monster", "Synchro Pendulum Effect Monster",
    "Synchro Tuner Monster", "Token", "Toon Monster", "Trap Card", "Tuner Monster", "Union Effect Monster", "XYZ Monster",
    "XYZ Pendulum Effect Monster", "All",
];

fn color(frame: &str) -> &'static str {
    match frame {
        frame if frame.ends_with("_pendulum") => "red",
        "normal" => "yellow",
        "effect" => "orange",
        "ritual" | "link" | "skill" => "blue",
        "fusion" => "purple",
        "spell" => "green",
        "trap" => "magenta",
        _ => "primaryText",
    }
}

async fn cards(query: &[(&str, &str)], fresh: bool) -> Result<Arc<Value>, String> {
    let url = shared::address(API, query);
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        // "Nothing found" is an error for this API.
        if reply.status == 400 && reply.text().contains("No card") {
            return Ok(json!({"data": []}));
        }
        let data = accepted(reply)?.json()?;
        if data["data"].is_array() { Ok(data) } else { Err("YGOPRODeck sent an answer this extension does not understand".into()) }
    };
    shared::cached(&url, shared::age(fresh), load).await
}

fn accepted(reply: web::Reply) -> Result<web::Reply, String> {
    if reply.status == 403 {
        return Err("YGOPRODeck refused the request (HTTP 403). It blocks clients for a while after too many searches.".into());
    }
    reply.success()
}

async fn search(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let chosen = TYPES.into_iter().find(|name| *name == ui::text(screen, "type")).unwrap_or("All");
    let mut view = ui::View::default();
    let mut options = vec![("All".to_owned(), "All".to_owned())];
    options.extend(TYPES.iter().filter(|name| **name != "All").map(|name| ((*name).to_owned(), (*name).to_owned())));
    let dropdown = shared::choice(&mut view, "Filter by card type", chosen, "type", Some("type"), &options);
    if query.chars().count() <= MORE_THAN {
        let actions = [view.action("Open YGOPRODeck", "open", SITE)];
        let text = "Type at least four letters of a card name.";
        return Ok(shared::notice(state, view, "Try searching for a card", text, &actions, Some(dropdown)));
    }
    shared::settle_typing().await;
    let shown = PAGE * shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 4);
    let number = shown.to_string();
    let mut parameters = vec![("fname", query), ("num", &number), ("offset", "0")];
    if chosen != "All" {
        parameters.push(("type", chosen));
    }
    let data = cards(&parameters, fresh).await?;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = shared::list(&data["data"])
        .iter()
        .take(shown as usize)
        .filter_map(|card| {
            let (id, name) = (shared::id(&card["id"]), shared::show(&card["name"]));
            if id.is_empty() || name.is_empty() {
                return None;
            }
            let mut actions = vec![view.action("Show Card Details", "push", json!({"v": "card", "id": id, "name": name}))];
            actions.extend(website(&mut view, card));
            actions.push(refresh.clone());
            Some(shared::row(&id, &name, "", "", &[shared::show(&card["type"])], &actions))
        })
        .collect();
    if rows.is_empty() {
        let text = format!("No card matches “{}” with this filter.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "No cards found", &text, &[refresh], Some(dropdown)));
    }
    let more = shown < PAGE * 4 && shared::int(&data["meta"]["total_rows"]).is_some_and(|total| total > shown);
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search cards", "searchBarAccessory": dropdown, "actionIds": [refresh],
            "pagination": {"hasMore": more, "pageSize": PAGE}}),
        rows,
    );
    Ok(shared::finish(state, view, "Yu-Gi-Oh! Cards", root))
}

fn website(view: &mut ui::View, card: &Value) -> Option<String> {
    web::safe_link(ui::text(card, "ygoprodeck_url")).map(|link| view.action("View in YGOPRODeck", "open", link))
}

fn paragraph(raw: &str) -> String {
    ui::escape_markdown(&ui::bounded(raw, 8000)).trim().replace('\n', "  \n")
}

fn markdown(card: &Value) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(&shared::show(&card["name"])));
    let pendulum = ui::text(card, "pend_desc");
    let body = shared::first(&[ui::text(card, "monster_desc").to_owned(), ui::text(card, "desc").to_owned()]);
    if pendulum.is_empty() {
        out.push_str(&format!("\n## Card Text\n\n{}\n", paragraph(ui::text(card, "desc"))));
    } else {
        out.push_str(&format!("\n## Pendulum Text\n\n{}\n\n## Card Text\n\n{}\n", paragraph(pendulum), paragraph(&body)));
    }
    let line: Vec<String> = shared::list(&card["typeline"]).iter().map(|word| ui::escape_markdown(&shared::show(word))).collect();
    if !line.is_empty() {
        out.push_str(&format!("\n**{}**\n", line.join(" / ")));
    }
    let prices = &card["card_prices"][0];
    let known: Vec<String> = [
        ("Cardmarket", "€", "cardmarket_price"),
        ("TCGplayer", "$", "tcgplayer_price"),
        ("eBay", "$", "ebay_price"),
        ("Amazon", "$", "amazon_price"),
        ("CoolStuffInc", "$", "coolstuffinc_price"),
    ]
    .iter()
    .filter_map(|(shop, currency, key)| {
        let price: f64 = shared::show(&prices[*key]).parse().ok()?;
        (price.is_finite() && price > 0.0).then(|| format!("- **{shop}**: {currency}{price:.2}"))
    })
    .collect();
    out.push_str("\n## Card Price\n\n");
    out.push_str(&if known.is_empty() { "No prices are known.".into() } else { known.join("\n") });
    out
}

fn facts(card: &Value) -> Vec<Value> {
    let (frame, value) = (ui::text(card, "frameType"), |key: &str| shared::show(&card[key]));
    let spell = matches!(frame, "spell" | "trap");
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Attack", value("atk")),
            ("Defense", value("def")),
            ("Link Rating", value("linkval")),
            ("Type", if spell { value("race") } else { String::new() }),
        ],
    );
    rows.extend(shared::tags("Detail", "Card Type", &[(value("type"), color(frame))]));
    rows.push(shared::separator("Detail"));
    rows.extend(shared::labels(
        "Detail",
        &[
            ("Scale", value("scale")),
            (if frame.starts_with("xyz") { "Rank" } else { "Level" }, value("level")),
            ("Attribute", value("attribute")),
            ("Archetype", shared::first(&[value("archetype"), "None".into()])),
        ],
    ));
    let markers: Vec<(String, &str)> = shared::list(&card["linkmarkers"]).iter().map(|m| (shared::show(m), "blue")).collect();
    rows.extend(shared::tags("Detail", "Link Markers", &markers));
    rows
}

async fn card(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let data = cards(&[("id", ui::text(screen, "id"))], fresh).await?;
    let card = shared::list(&data["data"]).first().ok_or("YGOPRODeck no longer has this card")?;
    let mut view = ui::View::default();
    let mut actions: Vec<String> = website(&mut view, card).into_iter().collect();
    actions.push(view.action("Copy Card Text", "copy", ui::bounded(ui::text(card, "desc"), 8000)));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let root = shared::detail(&markdown(card), &actions, facts(card));
    Ok(shared::finish(state, view, ui::text(screen, "name"), root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"v": "search", "q": "", "type": "All"});
    if op == "extension:run-command" {
        root["type"] = json!(shared::remembered(ctx, "type").await);
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "card" => card(state, &screen, fresh).await,
        _ => search(state, &screen, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load the cards", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(card: &Value) -> Vec<String> {
        facts(card).iter().map(|row| ui::text(&row["props"], "title").to_owned()).filter(|t| !t.is_empty()).collect()
    }

    #[test]
    fn each_kind_of_card_shows_its_own_facts() {
        let spell = json!({"frameType": "spell", "type": "Spell Card", "race": "Quick-Play"});
        assert_eq!(titles(&spell), ["Type", "Card Type", "Archetype"]);
        let link = json!({"frameType": "link", "type": "Link Monster", "race": "Dragon", "atk": 0, "linkval": 2, "attribute": "DARK", "linkmarkers": ["Top", "Left"]});
        assert_eq!(titles(&link), ["Attack", "Link Rating", "Card Type", "Attribute", "Archetype", "Link Markers"]);
        let xyz = json!({"frameType": "xyz_pendulum", "type": "X", "atk": 1, "def": 2, "level": 4, "scale": 1});
        assert_eq!(titles(&xyz), ["Attack", "Defense", "Card Type", "Scale", "Rank", "Archetype"]);
        assert_eq!(color("effect_pendulum"), "red");
    }

    #[test]
    fn text_is_escaped_and_missing_prices_are_left_out() {
        let text = markdown(&json!({"name": "Дракон *", "desc": "a\nb", "pend_desc": "p", "card_prices": [{"ebay_price": "0.00", "cardmarket_price": "1.5"}]}));
        assert!(text.starts_with("# Дракон \\*\n\n## Pendulum Text\n\np"), "{text}");
        assert!(text.contains("a  \nb") && text.contains("€1.50") && !text.contains("eBay"), "{text}");
        assert!(markdown(&json!({})).contains("No prices"));
    }
}
