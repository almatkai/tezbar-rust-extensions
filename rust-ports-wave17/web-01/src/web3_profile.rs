//! Finds Ethereum names and shows the profile their owners published in ENS.
mod address;
mod ens;

use crate::kit::{self, After, App, Fact, Fault, Page, Row};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, text, View},
    web::Request,
};

const INDEX: &str = "https://api.thegraph.com/subgraphs/name/ensdomains/ens";
const LOOKUP: &str = "query lookup($name: String!) { domains(first: 75, where: { name_starts_with: $name, resolvedAddress_not: null }, \
    orderBy: labelName, orderDirection: asc) { name owner { id } } }";
const TEXTS: [&str; 11] =
    ["description", "url", "website", "email", "pronouns", "keywords", "com.github", "com.instagram", "com.twitter", "com.discord", "org.telegram"];
/// Record, name of the service, and where its profiles are.
const SOCIAL: [(&str, &str, &str); 3] = [
    ("com.github", "GitHub", "https://github.com/"),
    ("com.instagram", "Instagram", "https://instagram.com/"),
    ("com.twitter", "Twitter", "https://twitter.com/"),
];

/// Names in the public ENS index that start with `query`, short ones first.
async fn indexed(query: &str) -> Result<Vec<String>, Fault> {
    let body = json!({"query": LOOKUP, "variables": {"name": query.to_lowercase()}});
    let answer = kit::judge(kit::read(|| Request::post(INDEX, body.clone())).await?, "The ENS index")?;
    let domains = answer["data"]["domains"].as_array().ok_or("The ENS index did not answer the search. Try again later.")?;
    let owned = |domain: &&Value| !text(&domain["owner"], "id").trim_start_matches(['0', 'x']).is_empty();
    let mut names: Vec<String> = domains.iter().filter(owned).map(|domain| ui::clean_line(text(domain, "name"), 300)).collect();
    names.retain(|name| !name.is_empty());
    names.sort_by_key(|name| name.encode_utf16().count());
    names.truncate(40);
    Ok(names)
}

/// The name itself, when it leads to an address. New names are not in the index yet.
async fn exact(query: &str) -> Option<String> {
    let name = if query.contains('.') { query.to_owned() } else { format!("{query}.eth") };
    let name = ens::normal(&name)?;
    ens::coin_address(&name, address::ETHEREUM).await.ok()?.map(|_| name)
}

async fn search(query: &str) -> Result<Vec<String>, Fault> {
    let (indexed, exact) = tokio::join!(indexed(query), exact(query));
    let mut names: Vec<String> = exact.into_iter().collect();
    match indexed {
        Ok(found) => names.extend(found.into_iter().filter(|name| !names.contains(name)).collect::<Vec<_>>()),
        // One good result is better than a message about the index.
        Err(fault) if names.is_empty() => return Err(fault),
        Err(_) => {}
    }
    Ok(names)
}

#[derive(Clone, Copy)]
enum Wanted {
    Avatar,
    Text(&'static str),
    Coin(&'static str, u64),
}

async fn profile(name: &str) -> Result<Value, Fault> {
    let name = ens::normal(name).ok_or("This is not a name that ENS can look up.")?;
    let wanted: Vec<Wanted> = std::iter::once(Wanted::Avatar)
        .chain(TEXTS.map(Wanted::Text))
        .chain(address::COINS.map(|(label, coin)| Wanted::Coin(label, coin)))
        .collect();
    let answers = kit::fan_out(wanted, 6, |wanted| {
        let name = name.clone();
        async move {
            let answer = match wanted {
                Wanted::Avatar => ens::avatar(&name).await,
                Wanted::Text(key) => ens::text_record(&name, key).await,
                Wanted::Coin(_, coin) => ens::coin_address(&name, coin).await,
            };
            (wanted, answer)
        }
    });
    let (mut avatar, mut texts, mut coins) = (None, Map::new(), Map::new());
    let (mut missing, mut fault) = (0, None);
    for (wanted, answer) in answers.await {
        match (wanted, answer) {
            (_, Err(problem)) => {
                missing += 1;
                fault = Some(problem);
            }
            (_, Ok(None)) => {}
            (Wanted::Avatar, Ok(found)) => avatar = found,
            (Wanted::Text(key), Ok(Some(found))) => {
                texts.insert(key.into(), json!(found));
            }
            (Wanted::Coin(label, _), Ok(Some(found))) => {
                coins.insert(label.into(), json!(found));
            }
        }
    }
    if let Some(fault) = fault.filter(|_| missing > TEXTS.len()) {
        return Err(fault);
    }
    let balance = match coins.get("Ethereum").and_then(Value::as_str) {
        Some(address) => ens::balance(address).await.ok(),
        None => None,
    };
    Ok(json!({"avatar": avatar, "texts": texts, "coins": coins, "balance": balance, "missing": missing}))
}

/// A user name from a record. Some people write a whole address or an @ sign.
fn user(raw: &str) -> &str {
    let raw = raw.trim().trim_end_matches('/');
    let name = if raw.contains("://") { raw.rsplit('/').next().unwrap_or_default() } else { raw };
    name.trim_start_matches('@')
}

fn page(base: &str, raw: &str) -> String {
    format!("{base}{}", sdk::encode_component(user(raw)))
}

struct Profiles;

impl Profiles {
    fn results(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let mut rows: Vec<Value> = kit::array(&screen["names"])
            .iter()
            .filter_map(Value::as_str)
            .map(|name| {
                let actions = vec![view.action("Show Profile", "push", json!({"kind": "profile", "name": name}))];
                Row { id: name, title: name, actions, ..Row::default() }.build()
            })
            .collect();
        if rows.is_empty() {
            let (title, hint) = match query.encode_utf16().count() {
                0 => ("Search for ENS name", "Type the beginning of a name, such as vitalik."),
                1 | 2 => ("Type at least 3 characters to search...", ""),
                _ => ("No results", "No name starts like this. Check the spelling."),
            };
            let refresh = kit::refresh(view);
            rows.push(ui::empty("List.EmptyView", title, hint, &[refresh]));
        }
        Page::new("Search Profiles", kit::list(rows, kit::searching(query, "ENS search")))
    }

    fn about(profile: &Value) -> Vec<Fact> {
        let texts = &profile["texts"];
        let mut facts = vec![Fact::label("Description", text(texts, "description")), Fact::label("Pronouns", text(texts, "pronouns"))];
        let keywords = text(texts, "keywords").split(',').map(str::trim).filter(|word| !word.is_empty());
        facts.push(Fact::Tags("Keywords", keywords.take(30).map(|word| (word.to_owned(), "blue")).collect()));
        for (key, title) in [("url", "URL"), ("website", "Website")] {
            let raw = text(texts, key);
            let target = if raw.is_empty() || raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
            facts.push(Fact::link(title, raw, target));
        }
        facts.push(Fact::label("Email", text(texts, "email")));
        for (key, title, base) in SOCIAL {
            let raw = text(texts, key);
            if !raw.is_empty() {
                let label = if key == "com.twitter" { format!("@{}", user(raw)) } else { user(raw).to_owned() };
                facts.push(Fact::link(title, &label, page(base, raw)));
            }
        }
        facts.push(Fact::label("Discord", text(texts, "com.discord")));
        let telegram = text(texts, "org.telegram");
        if !telegram.is_empty() {
            facts.push(Fact::link("Telegram", telegram, page("https://t.me/", telegram)));
        }
        facts
    }

    fn profile(&self, screen: &Value, view: &mut View) -> Page {
        let (name, profile) = (text(screen, "name"), &screen["profile"]);
        let address = text(&profile["coins"], "Ethereum");
        let rainbow = view.action("Open on Rainbow Web", "open", format!("https://rainbow.me/{}", sdk::encode_component(name)));
        let (mut about, mut wallet) = (vec![rainbow.clone()], vec![]);
        let copy = (!address.is_empty()).then(|| view.action("Copy Address", "copy", address));
        if let Some(copy) = &copy {
            let etherscan = view.action("Open on Etherscan", "open", format!("https://etherscan.io/address/{address}"));
            let opensea = view.action("Open on OpenSea", "open", format!("https://opensea.io/{address}"));
            about.extend([etherscan.clone(), opensea.clone()]);
            wallet.extend([copy.clone(), etherscan, rainbow, opensea]);
        } else {
            wallet.push(rainbow);
        }
        for (key, title, base) in SOCIAL {
            let raw = text(&profile["texts"], key);
            if !raw.is_empty() {
                about.push(view.action(&format!("Open on {title}"), "open", page(base, raw)));
            }
        }
        about.extend(copy);
        let refresh = kit::refresh(view);
        about.push(refresh.clone());
        wallet.push(refresh);

        let facts = Self::about(profile);
        let missing = profile["missing"].as_u64().unwrap_or(0);
        let mut words = match text(profile, "avatar") {
            "" => format!("**{}**", ui::escape_markdown(name)),
            url => format!("![Avatar]({})", url.replace('(', "%28").replace(')', "%29")),
        };
        if address.is_empty() && profile["texts"]["description"].is_null() && missing == 0 {
            words.push_str("\n\nThis name has published little or nothing.");
        }
        if missing > 0 {
            words.push_str(&format!("\n\n*{missing} records could not be loaded. Refresh to try again.*"));
        }
        let mut first = Row { id: "profile", title: "ENS Profile", icon: json!("👤"), actions: about, ..Row::default() }.build();
        kit::aside(&mut first, &words, facts);

        let mut facts: Vec<Fact> = address::COINS.iter().map(|(label, _)| Fact::label(label, text(&profile["coins"], label))).collect();
        if let Some(balance) = profile["balance"].as_f64() {
            facts.extend([Fact::Line, Fact::label("Ethereum Balance", format!("{balance:.2} ETH"))]);
        }
        let mut second = Row { id: "wallet", title: "Wallet", icon: json!("👛"), actions: wallet, ..Row::default() }.build();
        let words = if address.is_empty() {"This name has no Ethereum address." } else { "" };
        kit::aside(&mut second, words, facts);
        Page::new(name, kit::list(vec![ui::section("Overview", vec![first, second])], json!({"isShowingDetail": true, "searchBarPlaceholder": name})))
    }
}

impl App for Profiles {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "search", "server": true, "query": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "profile" {
            screen["profile"] = profile(text(screen, "name")).await?;
            return Ok(());
        }
        let query = text(screen, "query").trim().to_owned();
        let long = query.encode_utf16().count() > 2;
        screen["names"] = json!(if long { search(&query).await? } else { vec![] });
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "profile" { self.profile(screen, view) } else { self.results(screen, view) }
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Profiles, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_names_lead_to_the_right_site() {
        for raw in ["@vb", "vb", "https://twitter.com/vb/", " vb "] {
            assert_eq!(page("https://twitter.com/", raw), "https://twitter.com/vb", "{raw}");
        }
        assert_eq!(page("https://github.com/", "a/../../evil?x"), "https://github.com/a%2F..%2F..%2Fevil%3Fx");
    }
}
