//! Trending casts and profiles of Farcaster, read through the API of Neynar.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const SERVICE: &str = "Neynar";
const API: &str = "https://api.neynar.com/v2/farcaster";
const WINDOWS: [(&str, &str); 4] = [("1h", "Last hour"), ("6h", "Last 6 hours"), ("12h", "Last 12 hours"), ("24h", "Last 24 hours")];
const KINDS: [(&str, &str); 2] = [("casts_only", "Casts Only"), ("include_recasts", "Include Recasts")];

struct Farcaster;

/// Reads one page of `path`. `cursor` is empty for the first one.
async fn ask(preferences: &Value, path: &str, pairs: &[(&str, &str)], cursor: &str) -> Result<Value, Fault> {
    let needed = "This extension reads Farcaster through Neynar. Put the API key of your Neynar account into the extension settings.";
    let site = ("Open Neynar", "https://dev.neynar.com");
    let key = kit::setting(preferences, "apiKey").filter(|key| kit::printable(key)).ok_or_else(|| Fault::setup("API Key Needed", needed).link(site.0, site.1))?;
    let mut pairs = pairs.to_vec();
    if !cursor.is_empty() {
        pairs.push(("cursor", cursor));
    }
    let url = kit::address(&format!("{API}/{path}"), &pairs);
    let reply = kit::read(|| Request::get(&url).header("x-api-key", key).limit(8 * 1024 * 1024)).await?;
    match reply.status {
        401 => Err(Fault::setup("API Key Not Accepted", "Neynar does not know this API key. Check it in the extension settings.").link(site.0, site.1)),
        402 | 403 => Err(Fault::titled("Not in Your Plan", "Your Neynar plan does not include this request.").link(site.0, site.1)),
        400 => Err(Fault::titled("Request Not Accepted", "Neynar cannot search for this. Try another name or FID.")),
        _ => kit::judge(&reply, SERVICE),
    }
}

fn count(short: &Value, list: &Value) -> u64 {
    short.as_u64().or_else(|| list.as_array().and_then(|list| u64::try_from(list.len()).ok())).unwrap_or_default()
}

/// The parts of a cast that are shown.
fn cast(raw: &Value) -> Option<Value> {
    let hash = kit::show(&raw["hash"]);
    let picture = |url: &Value| url.as_str().and_then(web::safe_link).filter(|url| url.starts_with("https://"));
    if hash.is_empty() {
        return None;
    }
    let pictures: Vec<String> = kit::array(&raw["embeds"]).iter().filter_map(|embed| picture(&embed["url"])).filter(|url| url.starts_with("https://i.imgur.com/")).take(8).collect();
    Some(json!({
        "hash": hash, "text": ui::bounded(text(raw, "text"), 20_000), "at": kit::when(&raw["timestamp"]),
        "author": kit::show(&raw["author"]["username"]), "fid": kit::show(&raw["author"]["fid"]),
        "power": raw["author"]["power_badge"] == true,
        "likes": count(&raw["reactions"]["likes_count"], &raw["reactions"]["likes"]),
        "recasts": count(&raw["reactions"]["recasts_count"], &raw["reactions"]["recasts"]),
        "replies": raw["replies"]["count"].as_u64().unwrap_or_default(),
        "pictures": pictures, "frame": picture(&raw["frames"][0]["image"]),
    }))
}

fn profile(raw: &Value) -> Option<Value> {
    let username = kit::show(&raw["username"]);
    if username.is_empty() {
        return None;
    }
    let first = |kind: &str| kit::show(&raw["verified_addresses"][kind][0]);
    Some(json!({
        "username": username, "name": kit::show(&raw["display_name"]), "fid": kit::show(&raw["fid"]),
        "bio": ui::bounded(text(&raw["profile"]["bio"], "text"), 5_000), "power": raw["power_badge"] == true,
        "picture": raw["pfp_url"].as_str().and_then(web::safe_link).filter(|url| url.starts_with("https://")),
        "followers": kit::show(&raw["follower_count"]), "following": kit::show(&raw["following_count"]),
        "custody": kit::show(&raw["custody_address"]), "eth": first("eth_addresses"), "sol": first("sol_addresses"),
    }))
}

/// Text from outside for markdown, with web addresses that can be clicked.
fn linked(raw: &str) -> String {
    let word = |word: &str| match web::safe_link(word) {
        Some(url) => format!("[{}]({})", ui::escape_markdown(word), url.replace('(', "%28").replace(')', "%29")),
        None => ui::escape_markdown(word),
    };
    let line = |line: &str| line.split(' ').map(word).collect::<Vec<_>>().join(" ");
    raw.lines().map(line).collect::<Vec<_>>().join("  \n")
}

/// The first and the last characters of a wallet address.
fn short(address: &str, head: usize, tail: usize) -> String {
    let all: Vec<char> = address.chars().collect();
    if all.len() <= head + tail || !address.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return address.to_owned();
    }
    let part = |range: &[char]| range.iter().collect::<String>();
    format!("{}…{}", part(&all[..head]), part(&all[all.len() - tail..]))
}

fn profile_url(username: &str) -> String {
    format!("https://farcaster.xyz/{}", sdk::encode_component(username))
}

fn cast_url(cast: &Value) -> String {
    let short: String = text(cast, "hash").chars().take(10).collect();
    format!("{}/{}", profile_url(text(cast, "author")), sdk::encode_component(&short))
}

fn cast_rows(casts: &[&Value], power: bool, home: &str, view: &mut View) -> Vec<Value> {
    let mut rows = vec![];
    for cast in casts {
        let body = ui::clean_line(text(cast, "text"), 4000);
        let mut title: String = body.chars().take(95).collect();
        if title.len() < body.len() {
            title.push('…');
        }
        let author = text(cast, "author");
        let mut extras = vec![];
        if power && cast["power"] == true {
            extras.push("Power user".into());
        }
        if !home.is_empty() && author != home {
            extras.push("Recast".into());
        }
        extras.extend([text(cast, "at").to_owned(), format!("@{author}")]);
        let actions = vec![
            view.action("View Cast", "push", json!({"view": "cast", "cast": cast})),
            kit::open(view, "View Cast in Browser", &cast_url(cast)),
            kit::copy(view, "Copy Link", &cast_url(cast), "Link copied"),
        ];
        let title = if title.is_empty() { "(no text)" } else { &title };
        rows.push(Row { id: text(cast, "hash"), title, icon: kit::icon("❝", "primaryText"), extras, actions, ..Row::default() }.build());
    }
    rows
}

fn cast_page(cast: &Value, view: &mut View) -> (String, Value) {
    let mut body = linked(text(cast, "text"));
    let pictures = kit::array(&cast["pictures"]).iter().chain(Some(&cast["frame"])).filter_map(Value::as_str);
    for url in pictures {
        body += &format!("\n\n![Picture]({})", url.replace('(', "%28").replace(')', "%29"));
    }
    let url = cast_url(cast);
    let mut facts = vec![
        Fact::Label("Replies", kit::show(&cast["replies"])),
        Fact::Label("Recasts", kit::show(&cast["recasts"])),
        Fact::Label("Likes", kit::show(&cast["likes"])),
        Fact::Line,
        Fact::Label("Author", format!("@{}", text(cast, "author"))),
        Fact::Label("FID", kit::show(&cast["fid"])),
        Fact::Label("Time", text(cast, "at").into()),
    ];
    if cast["frame"].is_string() {
        facts.push(Fact::Link("Frame", "Open".into(), url.clone()));
    }
    let actions = vec![kit::open(view, "View Cast in Browser", &url), kit::copy(view, "Copy Link", &url, "Link copied"), kit::copy(view, "Copy Text", text(cast, "text"), "Text copied")];
    ("Cast".into(), kit::detail(&body, facts, actions))
}

fn person_row(person: &Value, wallets: &str, view: &mut View) -> Value {
    let (username, name) = (text(person, "username"), text(person, "name"));
    let name = if name.is_empty() { username } else { name };
    let picture = text(person, "picture");
    let icon = if picture.is_empty() { kit::icon("person", "primaryText") } else { json!({"source": picture}) };
    let actions = vec![
        view.action("View Casts", "push", json!({"view": "person", "search": "here", "username": username, "fid": person["fid"], "kind": KINDS[1].0})),
        kit::open(view, "View Profile in Browser", &profile_url(username)),
        kit::copy(view, "Copy FID", text(person, "fid"), "FID copied"),
        kit::refresh(view),
    ];
    let wallet = |address: &str| {
        let base = if wallets == "zapper" { "https://zapper.xyz/account/" } else { "https://etherscan.io/address/" };
        if address.is_empty() { String::new() } else { format!("{base}{}", sdk::encode_component(address)) }
    };
    let (custody, eth, sol) = (text(person, "custody"), text(person, "eth"), text(person, "sol"));
    let mut facts = vec![Fact::Label("Name", name.into()), Fact::Label("Username", username.into())];
    if person["power"] == true {
        facts.push(Fact::Tags("Status", vec![("Power User".into(), "purple")]));
    }
    facts.extend([
        Fact::Tags("FID", vec![(text(person, "fid").into(), "")]),
        Fact::Label("Followers", text(person, "followers").into()),
        Fact::Label("Following", text(person, "following").into()),
        Fact::Line,
        Fact::Link("Custody Address", short(custody, 6, 4), wallet(custody)),
        Fact::Link("Ethereum Address", short(eth, 6, 4), wallet(eth)),
        Fact::Link("Solana Address", short(sol, 6, 6), if sol.is_empty() { String::new() } else { format!("https://solscan.io/account/{}", sdk::encode_component(sol)) }),
    ]);
    let mut row = Row { id: username, title: name, icon, extras: vec![format!("@{username}")], actions, ..Row::default() }.build();
    kit::aside(&mut row, &linked(text(person, "bio")), facts);
    row
}

/// Adds the next page to what is there. A page can repeat rows of the one before.
fn append(screen: &mut Value, fresh: Vec<Value>, key: &str) {
    let mut rows = if screen["appending"] == true { kit::array(&screen["rows"]).to_vec() } else { vec![] };
    for row in fresh {
        if !rows.iter().any(|known| known[key] == row[key]) {
            rows.push(row);
        }
    }
    screen["rows"] = rows.into();
}

/// A query made of numbers asks for FIDs, anything else for names.
fn is_fids(query: &str) -> bool {
    !query.is_empty() && query.split(',').all(|part| !part.trim().is_empty() && part.trim().bytes().all(|b| b.is_ascii_digit()))
}

impl App for Farcaster {
    fn home(&self, command: &str, payload: &Value) -> Value {
        if command == "search-profiles" {
            return json!({"view": "people", "search": "remote", "wallets": payload["preferences"]["walletAddressClient"]});
        }
        json!({"view": "trending", "search": "here", "window": "24h"})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        let cursor = if screen["appending"] == true { text(screen, "cursor").to_owned() } else { String::new() };
        let answer = match text(screen, "view") {
            "trending" => ask(preferences, "feed/trending/", &[("limit", "10"), ("time_window", text(screen, "window"))], &cursor).await?,
            "person" => ask(preferences, "feed/", &[("limit", "25"), ("feed_type", "filter"), ("filter_type", "fids"), ("fids", text(screen, "fid"))], &cursor).await?,
            "people" => {
                let query = text(screen, "query").trim().trim_start_matches('@').to_owned();
                if query.is_empty() {
                    screen["rows"] = json!([]);
                    screen["more"] = json!(false);
                    return Ok(());
                }
                let answer = if is_fids(&query) {
                    ask(preferences, "user/bulk/", &[("fids", &query.replace(' ', ""))], &cursor).await
                } else {
                    ask(preferences, "user/search/", &[("q", &query), ("limit", "10")], &cursor).await
                };
                match answer {
                    // The service answers so for an FID that nobody has.
                    Err(fault) if fault.status == 404 => json!({"users": []}),
                    answer => answer?,
                }
            }
            _ => return Ok(()),
        };
        let answer = if answer["result"].is_object() { &answer["result"] } else { &answer };
        let next = kit::show(&answer["next"]["cursor"]);
        if text(screen, "view") == "people" {
            let people = kit::rows(&answer["users"], SERVICE)?.iter().filter_map(profile).collect();
            append(screen, people, "username");
        } else {
            let casts = kit::rows(&answer["casts"], SERVICE)?.iter().filter_map(cast).collect();
            append(screen, casts, "hash");
        }
        screen["more"] = json!(!next.is_empty() && next != cursor);
        screen["cursor"] = json!(next);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let rows = kit::array(&screen["rows"]);
        match text(screen, "view") {
            "cast" => cast_page(&screen["cast"], view),
            "people" => {
                let props = kit::props(screen, "Type a username or an FID", screen["more"] == true);
                if rows.is_empty() {
                    let message = if text(screen, "query").trim().is_empty() { "Search by username or FID." } else { "Nobody was found under this name or FID." };
                    let refresh = kit::refresh(view);
                    return ("Search Profiles".into(), kit::list(vec![kit::nothing("No Profiles", message, &[refresh])], props));
                }
                let people = rows.iter().take(1000).map(|person| person_row(person, text(screen, "wallets"), view)).collect();
                ("Search Profiles".into(), kit::list(people, kit::also(props, "isShowingDetail", true)))
            }
            kind => {
                let home = if kind == "person" { text(screen, "username") } else { "" };
                let own: Vec<Value> = rows.iter().filter(|cast| text(screen, "kind") != KINDS[0].0 || cast["author"] == home).cloned().collect();
                let (found, more) = kit::visible(screen, &own, |cast| format!("{} @{}", text(cast, "text"), text(cast, "author")));
                let props = kit::props(screen, "Filter casts by words", more || screen["more"] == true);
                let title = if home.is_empty() { "Search Trending Casts".to_owned() } else { format!("Casts of @{home}") };
                if found.is_empty() {
                    let refresh = kit::refresh(view);
                    let message = if rows.is_empty() { "Nothing was cast in this time." } else { "None of the casts loaded so far has these words. Scroll the whole list to load more." };
                    return (title, kit::list(vec![kit::nothing("No Casts", message, &[refresh])], props));
                }
                let headline = format!("Recent Casts ({})", found.len());
                let children = cast_rows(&found, true, home, view);
                (title, kit::list(vec![ui::section(&headline, children)], props))
            }
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let pairs = |options: &[(&str, &str)]| options.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect();
        match text(screen, "view") {
            "trending" => Some(kit::choices(view, "Time", text(screen, "window"), pairs(&WINDOWS))),
            "person" => Some(kit::choices(view, "Kind of casts", text(screen, "kind"), pairs(&KINDS))),
            _ => None,
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "choose" {
            return Ok(After::Redraw);
        }
        let value = kit::chosen(payload);
        if text(screen, "view") == "person" {
            if KINDS.iter().any(|(known, _)| *known == value) {
                screen["kind"] = json!(value);
            }
            return Ok(After::Redraw);
        }
        if WINDOWS.iter().any(|(known, _)| *known == value) {
            screen["window"] = json!(value);
        }
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Farcaster, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallet_addresses_are_shortened() {
        assert_eq!(short("0x52908400098527886E0F7030069857D2E4169EE7", 6, 4), "0x5290…9EE7");
        assert_eq!([short("0x1234", 6, 4), short("кошелёк-кошелёк", 6, 4), short("", 6, 4)], ["0x1234", "кошелёк-кошелёк", ""]);
    }

    #[test]
    fn numbers_are_fids() {
        assert_eq!([is_fids("3"), is_fids("3, 5"), is_fids("3dprint"), is_fids(""), is_fids("3,"), is_fids("дом")], [true, true, false, false, false, false]);
    }

    #[test]
    fn text_keeps_links_and_nothing_else() {
        assert_eq!(linked("# hi https://a.example/(b)\nпривет"), "\\# hi [https://a\\.example/\\(b\\)](https://a.example/%28b%29)  \nпривет");
        assert_eq!(linked("javascript:alert(1)"), "javascript:alert\\(1\\)");
    }

    #[test]
    fn strange_casts_are_read_carefully() {
        assert!(cast(&json!({"text": "x"})).is_none() && cast(&json!("x")).is_none() && profile(&json!([])).is_none());
        let made = cast(&json!({"hash": "0x1234567890ab", "reactions": {"likes": [1, 2]}, "embeds": [{"url": "http://i.imgur.com/a.png"}, {"url": "https://i.imgur.com/b.png"}, 3], "author": {"username": "a/b"}})).unwrap();
        assert_eq!((&made["likes"], &made["pictures"]), (&json!(2), &json!(["https://i.imgur.com/b.png"])));
        assert_eq!(cast_url(&made), "https://farcaster.xyz/a%2Fb/0x12345678");
    }
}
