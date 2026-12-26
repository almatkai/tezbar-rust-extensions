//! DeBank: what a public wallet address holds.
//!
//! The open address of the DeBank API is gone. The same calls now live in DeBank Cloud and need
//! the user's own access key. Only addresses are asked for, never anything that could spend.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://pro-openapi.debank.com/v1/user";
const CLOUD: &str = "https://cloud.debank.com/";
const STORE: &str = "favorites";

fn is_address(text: &str) -> bool {
    text.strip_prefix("0x").is_some_and(|hex| hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn number(value: &Value) -> f64 {
    value.as_f64().filter(|number| number.is_finite()).unwrap_or(0.0)
}

fn dollars(amount: f64) -> String {
    format!("${}", kit::grouped(amount))
}

async fn ask(payload: &Value, call: &str, query: &str) -> Result<Value, Fault> {
    let Some(key) = kit::key(payload, "accessKey") else {
        return Err(Fault::setup("Access Key Missing", "DeBank answers only with an access key. Create one in DeBank Cloud and enter it in the extension settings.").link("Open DeBank Cloud", CLOUD));
    };
    let reply = web::Request::get(format!("{API}/{call}?{query}")).header("AccessKey", key).timeout(25).send().await?;
    match reply.status {
        401 | 403 => {
            let message = "DeBank did not accept the access key. Check it in the extension settings, and that your DeBank Cloud account has units left.";
            Err(Fault { status: reply.status, ..Fault::setup("Access Key Not Accepted", message).link("Open DeBank Cloud", CLOUD) })
        }
        _ => kit::judge(&reply, "DeBank"),
    }
}

fn symbol(token: &Value) -> String {
    ["display_symbol", "optimized_symbol", "symbol", "name"].iter().map(|name| kit::show(&token[name])).find(|name| !name.is_empty()).unwrap_or_default()
}

/// The tokens of a chain and what lies in its protocols, the most valuable first.
fn holdings(tokens: &Value, protocols: &Value) -> Vec<Value> {
    let worth = |token: &Value| number(&token["price"]) * number(&token["amount"]);
    let mut list: Vec<&Value> = kit::array(tokens).iter().collect();
    list.sort_by(|a, b| worth(b).total_cmp(&worth(a)));
    let mut rows: Vec<Value> = list
        .into_iter()
        .map(|token| {
            let held = format!("${} * {}", number(&token["price"]), kit::grouped(number(&token["amount"])));
            json!({"section": "Tokens", "title": symbol(token), "subtitle": held, "value": dollars(worth(token)), "icon": kit::text(token, "logo_url")})
        })
        .collect();
    let net = |item: &Value| number(&item["stats"]["net_usd_value"]);
    let amounts = |tokens: &Value| kit::array(tokens).iter().map(|token| format!("{} {}", kit::grouped(number(&token["amount"])), symbol(token))).collect::<Vec<_>>().join(", ");
    let mut list: Vec<(f64, &Value)> = kit::array(protocols).iter().map(|protocol| (kit::array(&protocol["portfolio_item_list"]).iter().map(net).sum(), protocol)).collect();
    list.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (sum, protocol) in list {
        let mut items: Vec<&Value> = kit::array(&protocol["portfolio_item_list"]).iter().collect();
        items.sort_by(|a, b| net(b).total_cmp(&net(a)));
        for item in items {
            let (supplied, rewards) = (amounts(&item["detail"]["supply_token_list"]), amounts(&item["detail"]["reward_token_list"]));
            let subtitle = if rewards.is_empty() { supplied } else { format!("{supplied} | ({rewards})") };
            let section = format!("{} ({})", kit::show(&protocol["name"]), dollars(sum));
            rows.push(json!({"section": section, "title": kit::show(&item["name"]), "subtitle": ui::clean_line(&subtitle, 300), "value": dollars(net(item)), "icon": kit::text(protocol, "logo_url")}));
        }
    }
    rows.truncate(5000);
    rows
}

struct DeBank;

impl DeBank {
    fn home_rows(screen: &Value, view: &mut View) -> Vec<(String, Value)> {
        let mut rows = vec![];
        let query = kit::text(screen, "query").trim();
        let favorites = kit::array(&screen["favorites"]);
        let known = favorites.iter().any(|one| kit::text(one, "address").eq_ignore_ascii_case(query));
        if is_address(query) && !known {
            let mut actions = Self::balance_actions(query, view);
            actions.push(view.action("Add to Favorites", "push", json!({"kind": "add", "address": query})));
            let row = Row { id: "typed", title: query, subtitle: "Press Enter to see the balance", icon: kit::icon("magnifyingglass", "blue"), actions, ..Row::default() };
            rows.push(("Search for Address".to_owned(), row.build()));
        }
        let (shown, _) = kit::visible(screen, favorites.iter(), |one| format!("{} {}", kit::text(one, "identifier"), kit::text(one, "address")));
        for one in shown {
            let (address, name) = (kit::text(one, "address"), kit::text(one, "identifier"));
            let mut actions = Self::balance_actions(address, view);
            actions.push(kit::danger(view, "Remove from Favorites", "remove", one.clone()));
            let (title, extra) = if name.is_empty() { (address, "") } else { (name, address) };
            rows.push(("Favorites".to_owned(), Row { id: address, title, icon: kit::icon("star", "yellow"), extras: vec![extra.into()], actions, ..Row::default() }.build()));
        }
        rows
    }

    fn balance_actions(address: &str, view: &mut View) -> Vec<String> {
        vec![
            view.action("Show Balance", "push", json!({"kind": "balance", "address": address})),
            kit::open(view, "Open on DeBank", &format!("https://debank.com/profile/{address}")),
        ]
    }
}

impl App for DeBank {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"kind": "home", "search": "here", "query": ui::clean_line(kit::text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let address = kit::text(screen, "address").to_owned();
        match kit::text(screen, "kind") {
            "home" => screen["favorites"] = sdk::read_store(ctx, STORE).await?["favorites"].clone(),
            "balance" => {
                let answer = ask(payload, "total_balance", &format!("id={address}")).await?;
                if !answer["total_usd_value"].is_number() {
                    return Err(kit::unreadable("DeBank"));
                }
                let chain = |chain: &Value| json!({"id": kit::show(&chain["id"]), "name": kit::show(&chain["name"]), "icon": kit::text(chain, "logo_url"), "worth": number(&chain["usd_value"])});
                let chains: Vec<Value> = kit::array(&answer["chain_list"]).iter().filter(|chain| number(&chain["usd_value"]) > 0.0).take(500).map(chain).collect();
                screen["total"] = json!(number(&answer["total_usd_value"]));
                screen["chains"] = json!(chains);
            }
            "assets" => {
                let chain = sdk::encode_component(kit::text(screen, "chain"));
                let (tokens, protocols) = (format!("id={address}&chain_id={chain}&is_all=false"), format!("id={address}&chain_id={chain}"));
                let (tokens, protocols) = tokio::try_join!(ask(payload, "token_list", &tokens), ask(payload, "complex_protocol_list", &protocols))?;
                if !tokens.is_array() || !protocols.is_array() {
                    return Err(kit::unreadable("DeBank"));
                }
                screen["rows"] = json!(holdings(&tokens, &protocols));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let address = kit::text(screen, "address");
        match kit::text(screen, "kind") {
            "balance" => {
                let again = kit::refresh(view);
                let site = kit::open(view, "Open on DeBank", &format!("https://debank.com/profile/{address}"));
                let total = Row { id: "total", title: "Total Balance", icon: kit::icon("👛", "green"), extras: vec![dollars(number(&screen["total"]))], actions: vec![site, again], ..Row::default() };
                let mut children = vec![ui::section("Total", vec![total.build()])];
                let mut rows = vec![];
                for chain in kit::array(&screen["chains"]) {
                    let (id, name) = (kit::text(chain, "id"), kit::text(chain, "name"));
                    let target = json!({"kind": "assets", "search": "here", "address": address, "chain": id, "name": name});
                    let actions = vec![view.action(&format!("Show Protocols on {name}"), "push", target)];
                    let icon = kit::picture_or(kit::text(chain, "icon"), kit::icon("link", "blue"));
                    rows.push(Row { id, title: name, icon, extras: vec![dollars(number(&chain["worth"]))], actions, ..Row::default() }.build());
                }
                if !rows.is_empty() {
                    children.push(ui::section("Chain", rows));
                }
                (format!("Account Balance of {address}"), kit::list(children, json!({})))
            }
            "assets" => {
                let (shown, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", kit::text(row, "title"), kit::text(row, "section")));
                let again = kit::refresh(view);
                let mut rows = vec![];
                for (index, row) in shown.into_iter().enumerate() {
                    let icon = kit::picture_or(kit::text(row, "icon"), kit::icon("🪙", "yellow"));
                    let built = Row { id: &index.to_string(), title: kit::text(row, "title"), subtitle: kit::text(row, "subtitle"), icon, extras: vec![kit::text(row, "value").into()], actions: vec![again.clone()] };
                    rows.push((kit::text(row, "section").to_owned(), built.build()));
                }
                let children = if rows.is_empty() { vec![kit::nothing("No Tokens or Protocols", "DeBank lists nothing here.", &[again])] } else { kit::sections(rows) };
                (kit::text(screen, "name").into(), kit::list(children, kit::props(screen, "Search tokens and protocols", more)))
            }
            "add" => {
                let fields = vec![
                    kit::field("TextField", "address", "Address", json!(address), json!({"error": screen["error"]})),
                    kit::field("TextField", "identifier", "Identifier", json!(""), json!({"placeholder": "A name for this address"})),
                ];
                let submit = view.submit("Add to Favorites", "add", Value::Null);
                ("Add to Favorites".into(), kit::form(fields, vec![submit]))
            }
            _ => {
                let rows = Self::home_rows(screen, view);
                let children = if !rows.is_empty() {
                    kit::sections(rows)
                } else if kit::text(screen, "query").is_empty() {
                    vec![kit::nothing("Enter Wallet Address", "Type or paste a public address that starts with 0x.", &[])]
                } else {
                    vec![kit::nothing("Not a Whole Address", "A wallet address is 0x and 40 more characters from 0 to 9 and a to f.", &[])]
                };
                ("DeBank".into(), kit::list(children, kit::props(screen, "Wallet address or the name of a favorite", false)))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "add" => {
                let values = &payload["formValues"];
                let address = kit::text(values, "address").trim().to_owned();
                if !is_address(&address) {
                    screen["error"] = json!("Enter 0x and 40 characters from 0 to 9 and a to f");
                    return Ok(After::Redraw);
                }
                let name = ui::clean_line(kit::text(values, "identifier"), 200);
                kit::change(ctx, STORE, "favorites", move |old| {
                    let mut all = kit::array(&old).to_vec();
                    all.retain(|one| !kit::text(one, "address").eq_ignore_ascii_case(&address));
                    all.push(json!({"address": address, "identifier": name}));
                    json!(all)
                })
                .await?;
                Ok(After::Back("Added to favorites".into()))
            }
            "remove" => {
                let (address, name) = (kit::text(&data, "address").to_owned(), kit::text(&data, "identifier"));
                let shown = if name.is_empty() { &address } else { name };
                if !kit::confirm(ctx, "Remove from Favorites?", &format!("“{shown}” leaves your favorites. The wallet itself is not touched."), "Remove").await? {
                    return Ok(After::Stay);
                }
                screen["favorites"] = kit::change(ctx, STORE, "favorites", move |old| {
                    json!(kit::array(&old).iter().filter(|one| kit::text(one, "address") != address).collect::<Vec<_>>())
                })
                .await?;
                Ok(After::Said("Removed from favorites".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&DeBank, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert!(is_address("0x5853ED4f26A3fceA565b3FBC698bb19cdF6DEB85"));
        for bad in ["", "0x", "5853ed4f26a3fcea565b3fbc698bb19cdf6deb85", "0x5853ed4f26a3fcea565b3fbc698bb19cdf6deb8g", "0xй", "0x5853ed4f26a3fcea565b3fbc698bb19cdf6deb85&x"] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn the_most_valuable_comes_first() {
        let tokens = json!([
            {"optimized_symbol": "A", "price": 1, "amount": 2.5}, {"display_symbol": "Б", "symbol": "b", "price": 0.0000012, "amount": 1e10}, {"symbol": "C", "price": null, "amount": 5},
        ]);
        let item = |name: &str, net: f64| json!({"name": name, "stats": {"net_usd_value": net}, "detail": {"supply_token_list": [{"symbol": "S", "amount": 1234.567}], "reward_token_list": [{"symbol": "R", "amount": 1}]}});
        let protocols = json!([{"name": "Small", "portfolio_item_list": [item("x", 1.0)]}, {"name": "Big", "portfolio_item_list": [item("low", 5.0), item("high", 10.0)]}, {"name": "None"}]);
        let rows = holdings(&tokens, &protocols);
        let titles: Vec<&str> = rows.iter().map(|row| kit::text(row, "title")).collect();
        assert_eq!(titles, ["Б", "A", "C", "high", "low", "x"]);
        assert_eq!((kit::text(&rows[0], "subtitle"), kit::text(&rows[0], "value")), ("$0.0000012 * 10,000,000,000", "$12,000"));
        assert_eq!((kit::text(&rows[3], "section"), kit::text(&rows[3], "subtitle")), ("Big ($15)", "1,234.57 S | (1 R)"));
        assert!(holdings(&Value::Null, &json!({"a": 1})).is_empty());
    }
}
