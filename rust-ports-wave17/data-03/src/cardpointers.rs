//! Credit cards and card-linked offers from the public CardPointers interface. It needs no account.
use crate::kit::{array, clean, copy, link, nothing, row, serve, show, text, window, After, App, Call, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.cardpointers.com/api/raycast";
const SITE: &str = "https://cardpointers.com";
/// The app of CardPointers that opens its own links exists on macOS, not on Windows.
const HAS_APP: bool = cfg!(target_os = "macos");

struct Cards<'a>(&'a str);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    serve(&Cards(command), ctx, op, payload, state).await
}

/// The name of a card or an offer in addresses, or nothing when it could change the address.
fn slug(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| (1..=200).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
}

fn digits(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_digit).take(20).collect()
}

fn yes(value: &Value) -> &'static str {
    if value == true { "Yes" } else { "No" }
}

/// An amount of dollars without needless cents; "n/a" when there is none.
fn dollars(value: &Value) -> String {
    let number = value.as_f64().or_else(|| value.as_str()?.replace(',', "").trim().parse().ok());
    let Some(number) = number.filter(|n| n.is_finite() && *n != 0.0) else { return "n/a".into() };
    let plain = format!("{:.2}", number.abs());
    let (whole, cents) = plain.split_once('.').unwrap_or((&plain, "00"));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let cents = if cents == "00" { String::new() } else { format!(".{cents}") };
    format!("{}${grouped}{cents}", if number < 0.0 { "-" } else { "" })
}

fn category(name: &str) -> &'static str {
    match name {
        "airplanemode_active" => "✈️",
        "desktop_mac" => "🖥",
        "domain" => "🏢",
        "hardware" => "🔨",
        "hotel" => "🏨",
        "local_gas_station" => "⛽",
        "local_pharmacy" => "💊",
        "offline_bolt" => "⚡",
        "people" => "👥",
        "phone_iphone" => "📱",
        "restaurant_menu" => "🍽",
        "shopping_basket" => "🧺",
        "shopping_cart" => "🛒",
        "star" => "⭐",
        "theaters" => "🎬",
        "time_to_leave" => "🚗",
        "tv" => "📺",
        "view_agenda" => "🗂",
        _ => "•",
    }
}

async fn fetch(path: &str) -> Result<Value, Fault> {
    let reply = web::Request::get(format!("{API}/{path}")).header("Accept", "application/json").send().await.map_err(|error| Fault::new("CardPointers Did Not Answer", error))?;
    let data = reply.success().and_then(|reply| reply.json()).map_err(|error| Fault::new("CardPointers Did Not Answer", error))?;
    if !data.is_object() {
        return Err(Fault::new("Unreadable Answer", "CardPointers sent something unexpected. Try again later."));
    }
    Ok(data)
}

/// The rows of a list, without anything that is not shown.
fn listed(found: &Value) -> Vec<Value> {
    let keep = |one: &Value| Some(json!({"slug": slug(&one["slug"])?, "title": show(&one["title"]), "nickname": show(&one["nickname"]), "expired": one["expired"] == true}));
    array(found).iter().take(500).filter_map(keep).collect()
}

fn page(kind: &str, slug: &Value, title: &Value) -> Value {
    json!({"kind": kind, "list": true, "slug": slug, "title": title})
}

/// "Open in CardPointers", where that app exists.
fn app_link(view: &mut View, ids: &mut Vec<String>, path: &str) {
    if HAS_APP {
        ids.push(view.action("Open in CardPointers", "app", format!("cardpointers://open/{path}")));
    }
}

fn tile(one: &Value, offer: bool, view: &mut View) -> Value {
    let (folder, slug) = (if offer { "offers" } else { "cards" }, text(one, "slug"));
    let mut ids = vec![view.action("View Details", "push", page(if offer { "offer" } else { "card" }, &one["slug"], &one["title"]))];
    app_link(view, &mut ids, &format!("{}/{slug}", if offer { "offer" } else { "cards" }));
    // Offers have no page on the web site; it answers 404 for them.
    if !offer {
        link(view, &mut ids, "Open in Browser", &format!("{SITE}/cards/{slug}/?b=1"));
        ids.push(copy(view, "Copy Link", &format!("{SITE}/cards/{slug}/"), "Link copied"));
    }
    ids.push(copy(view, if offer { "Copy Title" } else { "Copy Card Title" }, text(one, "title"), "Title copied"));
    let picture = format!("https://images.cardpointers.com/images/{folder}/{slug}.png");
    let note = if one["expired"] == true { "Expired" } else { "" };
    ui::node("Grid.Item", json!({"id": slug, "title": text(one, "title"), "subtitle": note, "content": {"source": picture}, "actionIds": ids}), vec![])
}

struct Rows<'a> {
    query: &'a str,
    sections: Vec<Value>,
}

impl Rows<'_> {
    /// Adds a section with the rows that fit what was typed.
    fn section(&mut self, title: &str, rows: Vec<Value>) {
        let fits = |row: &Value| {
            let notes: String = array(&row["props"]["accessories"]).iter().map(|note| text(note, "text")).collect();
            crate::kit::matches(self.query, &format!("{title} {} {} {notes}", text(&row["props"], "title"), text(&row["props"], "subtitle")))
        };
        let rows: Vec<Value> = rows.into_iter().filter(fits).collect();
        if !rows.is_empty() {
            self.sections.push(ui::section(title, rows));
        }
    }
}

fn card_actions(card: &Value, view: &mut View) -> Vec<String> {
    let (mut ids, name) = (vec![], text(card, "slug"));
    let apply = format!("https://link.cardpointers.com/rc/{name}");
    link(view, &mut ids, "Apply in Browser", &apply);
    link(view, &mut ids, "Open Details in Browser", &format!("{SITE}/cards/{name}/?b=1"));
    if let Some(id) = card["card_id"].as_u64() {
        app_link(view, &mut ids, &format!("card/{id}"));
    }
    ids.push(copy(view, "Copy Application Link", &apply, "Link copied"));
    ids.push(copy(view, "Copy Details Link", &format!("{SITE}/cards/{name}/"), "Link copied"));
    ids.push(copy(view, "Copy Card Title", &show(&card["title"]), "Title copied"));
    ids
}

/// Rows of names that can be copied one by one or all together.
fn names(all: &[Value], what: &str, plural: &str, view: &mut View, look: impl Fn(&Value) -> (&'static str, String)) -> Vec<Value> {
    let all: Vec<(&Value, String)> = all.iter().take(200).map(|one| (one, show(&one["name"]))).filter(|(_, name)| !name.is_empty()).collect();
    let joined = all.iter().map(|(_, name)| format!("{name}\n")).collect::<String>();
    let every = copy(view, &format!("Copy All {plural}"), &joined, &format!("{plural} copied"));
    let mut rows = vec![];
    for (index, (one, name)) in all.iter().enumerate() {
        let (icon, note) = look(one);
        let ids = [copy(view, &format!("Copy {what}"), name, &format!("{what} copied")), every.clone()];
        rows.push(row(&format!("{what}-{index}"), name, "", icon, &[note], &ids));
    }
    rows
}

fn draw_card(screen: &Value, view: &mut View) -> Vec<Value> {
    let card = &screen["data"];
    let currency = show(&card["currency"]);
    let mut rows = Rows { query: text(screen, "query"), sections: vec![] };
    let ids = card_actions(card, view);
    let bonus = show(&card["bonus"]);
    let offer = if bonus.is_empty() || bonus == "0" {
        vec![]
    } else {
        vec![format!("Bonus: {bonus}"), format!("Months: {}", show(&card["months"])), format!("Spend: ${}", show(&card["spend"]))]
    };
    let mut about = vec![row("title", &show(&card["title"]), "", "💳", &offer, &ids)];
    let notes = show(&card["applicationNotes"]);
    if !notes.is_empty() {
        about.push(row("notes", &notes, "", "", &[], &ids));
    }
    rows.section("Card", about);
    let unit = if currency == "Cash" { "%" } else { "×" };
    let earnings = names(array(&card["earnings"]), "Earning", "Earnings", view, |one| (category(text(one, "icon")), format!("{}{unit}", show(&one["points"]))));
    rows.section("Earnings", earnings);
    let features = names(array(&card["features"]), "Feature", "Features", view, |_| ("", String::new()));
    rows.section("Features", features);
    let fee = if card["fee"].is_null() { "n/a".into() } else { format!("${}", show(&card["fee"])) };
    let mut facts = vec![("Annual Fee", fee), ("Foreign Transaction Fees", yes(&card["foreignFees"]).into())];
    facts.extend([("Rewards", currency), ("Issuer", show(&card["bankName"])), ("Network", show(&card["network"]))]);
    let mut details: Vec<Value> = facts.iter().filter(|(_, value)| !value.is_empty()).map(|(title, value)| fact(title, value, view)).collect();
    for (title, value) in [("Customer Support", show(&card["phone"])), ("Reconsideration", show(&card["reconsideration"]))] {
        if !value.is_empty() {
            let ids = [copy(view, "Copy Phone Number", &value, "Phone number copied"), view.action("Call", "app", format!("tel:{}", digits(&value)))];
            details.push(row(title, title, &value, "☎️", &[], &ids));
        }
    }
    rows.section("Details", details);
    rows.sections
}

fn fact(title: &str, value: &str, view: &mut View) -> Value {
    let id = copy(view, "Copy Value", value, "Copied");
    row(title, title, value, "", &[], &[id])
}

fn offer_actions(offer: &Value, title: &str, value: &str, view: &mut View) -> Vec<String> {
    let mut ids = vec![copy(view, title, value, "Copied")];
    app_link(view, &mut ids, &format!("offer/{}", text(offer, "slug")));
    ids
}

fn draw_offer(screen: &Value, view: &mut View) -> Vec<Value> {
    let offer = &screen["data"];
    let mut rows = Rows { query: text(screen, "query"), sections: vec![] };
    let mut about = vec![];
    for (key, label, icon) in [("title", "Copy Title", "🏷"), ("subtitle", "Copy Subtitle", "")] {
        let value = show(&offer[key]);
        if !value.is_empty() {
            let ids = offer_actions(offer, label, &value, view);
            about.push(row(key, &value, "", icon, &[], &ids));
        }
    }
    rows.section("Offer", about);
    let mut facts = vec![("Optimal Spend", dollars(&offer["total_available"])), ("Value", dollars(&offer["value"]))];
    facts.push(("Minimum Required", yes(&offer["is_minimum_required"]).into()));
    facts.push(("Deal Type", format!("{} Offer", show(&offer["bank_name"]))));
    let end: String = show(&offer["end"]).chars().take(10).collect();
    if !end.is_empty() {
        facts.push(("Expires", end));
    }
    let mut details: Vec<Value> = facts.iter().map(|(title, value)| fact(title, value, view)).collect();
    let site = show(&offer["url"]);
    if !site.is_empty() {
        let mut ids = vec![];
        link(view, &mut ids, "Open", &site);
        ids.push(copy(view, "Copy URL", &site, "Address copied"));
        details.push(row("Website", "Website", &site, "🌐", &[], &ids));
    }
    rows.section("Details", details);
    let terms = ui::bounded(text(offer, "terms"), 20_000);
    if !terms.trim().is_empty() {
        let ids = [view.action("Read Terms", "push", json!({"kind": "terms", "title": offer["title"], "terms": terms})), copy(view, "Copy", &terms, "Terms copied")];
        rows.section("Terms", vec![row("terms", &terms, "", "📄", &[], &ids)]);
    }
    for (key, title, kind, label, action) in [("related", "Related Offers", "offer", "title", "View Offer"), ("cards", "Top Cards Found with Offer", "card", "name", "View Card")] {
        let own = if kind == "offer" { "offer" } else { "cards" };
        let mut found = vec![];
        for (index, one) in array(&offer[key]).iter().take(200).enumerate() {
            let Some(name) = slug(&one["slug"]) else { continue };
            let title = show(&one[label]);
            let mut ids = vec![view.action(action, "push", page(kind, &one["slug"], &json!(title)))];
            app_link(view, &mut ids, &format!("{own}/{name}"));
            if kind == "card" {
                link(view, &mut ids, "Open in Browser", &format!("{SITE}/cards/{name}/?b=1"));
            }
            found.push(row(&format!("{key}-{index}"), &title, "", if kind == "offer" { "🏷" } else { "💳" }, &[], &ids));
        }
        rows.section(title, found);
    }
    rows.sections
}

impl App for Cards<'_> {
    fn home(&self, payload: &Value) -> Value {
        let argument = if self.0 == "search-offers" { "offerName" } else { "cardName" };
        let wanted = clean(text(&payload["argumentValues"], argument), 200);
        json!({"kind": self.0, "list": true, "wanted": wanted})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        let found = match kind.as_str() {
            "terms" => return Ok(()),
            "card" | "offer" => {
                let name = slug(&screen["slug"]).ok_or_else(|| Fault::new("Not Found", "CardPointers has no page for this entry."))?;
                let data = fetch(&format!("{kind}s/{name}")).await?;
                let first = data[format!("{kind}s")][0].clone();
                if !first.is_object() || slug(&first["slug"]).is_none() {
                    return Err(Fault::new("Not Found", "CardPointers does not know this entry anymore."));
                }
                screen["data"] = first;
                return Ok(());
            }
            "top-cards" => listed(&fetch("cards").await?["cards"]),
            "top-offers" => listed(&fetch("offers").await?["offers"]),
            _ => {
                let wanted = text(screen, "wanted");
                if wanted.is_empty() {
                    return Err(Fault::new("Nothing to Search For", "Type a name behind the command, for example Sapphire."));
                }
                let what = if kind == "search-offers" { "offers" } else { "cards" };
                listed(&fetch(&format!("search/{what}/{}", sdk::encode_component(wanted))).await?["results"])
            }
        };
        screen["rows"] = json!(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        match kind {
            "terms" => {
                let ids = vec![copy(view, "Copy", text(screen, "terms"), "Terms copied")];
                let body = format!("# {}\n\n{}", ui::escape_markdown(&show(&screen["title"])), ui::escape_markdown(text(screen, "terms")));
                return Page::new("Offer Terms", crate::kit::detail(&body, &[], ids));
            }
            "card" | "offer" => {
                let mut children = if kind == "card" { draw_card(screen, view) } else { draw_offer(screen, view) };
                if children.is_empty() {
                    children.push(nothing("List", screen, "No Details", "", &[]));
                }
                let what = if kind == "card" { "Card" } else { "Offer" };
                return Page::new(format!("{what} Details: {}", show(&screen["title"])), ui::node("List", json!({}), children));
            }
            _ => {}
        }
        let offers = kind.ends_with("offers");
        let (rows, more) = window(screen, array(&screen["rows"]).iter(), |one| format!("{} {}", text(one, "title"), text(one, "nickname")));
        let (heading, note) = match kind {
            "top-cards" => ("Top 10 Credit Card Offers", chrono::Local::now().format("%B %Y").to_string()),
            "top-offers" => ("Newest Offers", String::new()),
            "search-offers" => ("Matching Offers", text(screen, "wanted").to_owned()),
            _ => ("Matching Cards", text(screen, "wanted").to_owned()),
        };
        let children = if rows.is_empty() {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            vec![nothing("Grid", screen, if offers { "No Offers Found" } else { "No Cards Found" }, "CardPointers knows none with this name.", &[refresh])]
        } else {
            let tiles = rows.into_iter().map(|one| tile(one, offers, view)).collect();
            vec![ui::node("Grid.Section", json!({"title": heading, "subtitle": note}), tiles)]
        };
        let props = json!({"columns": 3, "aspectRatio": "4/3", "searchBarPlaceholder": if offers { "Offer Name" } else { "Card Name" }});
        Page { title: heading.into(), root: ui::node("Grid", props, children), more }
    }

    async fn act(&self, ctx: &ExtensionContext, call: Call<'_>, _screen: &mut Value) -> Result<After, Fault> {
        // Only "app" is left: a link of the CardPointers app or a phone number, both made here.
        ui::checked(sdk::open(ctx, call.data.as_str().unwrap_or_default()).await?, "Tezbar could not open the link")?;
        Ok(After::Stay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts() {
        let cases = [(json!("1,234.5"), "$1,234.50"), (json!(27), "$27"), (json!(-1234567), "-$1,234,567"), (json!("100"), "$100")];
        for (value, expected) in cases {
            assert_eq!(dollars(&value), expected);
        }
        for none in [json!(0), json!(null), json!(""), json!("много"), json!("NaN")] {
            assert_eq!(dollars(&none), "n/a");
        }
    }

    #[test]
    fn names_that_would_change_an_address_are_left_out() {
        let found = listed(&json!([{"slug": "a-b", "title": "A"}, {"slug": "../x", "title": "B"}, {"title": "C"}, "D", {"slug": "", "title": "E"}]));
        assert_eq!(found, [json!({"slug": "a-b", "title": "A", "nickname": "", "expired": false})]);
        assert!(listed(&json!({"a": 1})).is_empty());
        assert_eq!(digits("(877) 242-7372"), "8772427372");
    }
}
