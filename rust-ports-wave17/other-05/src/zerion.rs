//! Zerion: public wallets with their tokens and transactions, tokens with their prices, and the
//! value of a wallet in the menu bar.
//!
//! Only public addresses are used. Nothing here can sign or send a transaction.
mod api;
mod figures;
mod menu;
mod moves;

use crate::{
    kit::{self, After, App, Fact, Fault, Row, View},
    tray,
};
use api::{resolve, short, Identity, Zerion, ALL};
use chrono::Local;
use figures::{compact, price, quantity, signed_percent, signed_usd, usd};
pub use menu::WalletMenu;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://app.zerion.io";
/// The network chosen last on the page of a wallet.
const LOOK: &str = "look";
/// Label, name in the API, and the words after a change.
const PERIODS: [(&str, &str, &str); 6] = [("1H", "hour", "Past hour"), ("1D", "day", "Past 24 hours"), ("1W", "week", "Past week"), ("1M", "month", "Past month"), ("1Y", "year", "Past year"), ("Max", "max", "All time")];
/// A page of the history, and how many are kept on the screen.
const PAGE: u32 = 20;
const MOST_MOVES: usize = 2000;

/// The commands that open a page of the web app.
fn site_page(command: &str, payload: &Value) -> Result<Option<String>, String> {
    let path = match command {
        "favorites" => "favorites".to_owned(),
        "top-gainers" => "explore/top_movers?sort=top_gainers_1d".into(),
        "top-losers" => "explore/top_movers?sort=top_losers_1d".into(),
        "market" => "explore/top_tokens".into(),
        "top-movers" => "explore/top_movers".into(),
        "trending-tokens" => "trending".into(),
        "stocks" => "stocks".into(),
        "perps" => "perps".into(),
        "collection" => {
            let name = kit::text(&payload["argumentValues"], "collection").to_lowercase();
            let name: String = name.split_whitespace().collect::<Vec<_>>().join("-").chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
            if name.trim_matches('-').is_empty() {
                return Err("Enter the name of a collection in Latin letters".into());
            }
            format!("collections/{name}")
        }
        _ => return Ok(None),
    };
    Ok(Some(format!("{SITE}/{path}")))
}

/// Price or value as a headline, its change, and the line of it.
fn card(value: Option<String>, change: Option<(f64, Option<f64>)>, caption: &str, points: &[(i64, f64)]) -> String {
    let mut out = value.map(|value| format!("# {}\n\n", ui::escape_markdown(&value))).unwrap_or_default();
    if let Some((dollars, percent)) = change {
        let text = match percent {
            Some(percent) => format!("{} ({})", signed_percent(percent), usd(dollars.abs())),
            None => signed_usd(dollars),
        };
        out += &format!("**{}** · {caption}\n\n", ui::escape_markdown(&text));
    }
    let values: Vec<f64> = points.iter().map(|(_, value)| *value).collect();
    let picture = kit::chart(&values);
    if picture.is_empty() {
        return out + "*No chart data*";
    }
    let (low, high) = values.iter().fold((f64::MAX, f64::MIN), |(low, high), value| (low.min(*value), high.max(*value)));
    let ends = [points.first(), points.last()].map(|point| point.map_or(String::new(), |(at, _)| kit::local(at.saturating_mul(1000), "%b %-d, %Y %-I:%M %p")));
    format!("{out}{picture}\n\nLow {} · High {}\n\n{} – {}", ui::escape_markdown(&price(low)), ui::escape_markdown(&price(high)), ends[0], ends[1])
}

/// From the first to the last point: dollars, and percent if there was something at first.
fn difference(points: &[(i64, f64)]) -> Option<(f64, Option<f64>)> {
    let ((_, first), (_, last)) = (points.first()?, points.last()?);
    (points.len() > 1).then(|| (last - first, (*first != 0.0).then(|| (last - first) / first * 100.0)))
}

struct Wallets;

impl Wallets {
    fn wallet_screen(address: &str) -> Value {
        json!({"kind": "wallet", "search": "here", "who": address})
    }

    fn remember(screen: &mut Value, saved: (Vec<String>, String)) {
        (screen["saved"], screen["bar"], screen["version"]) = (json!(saved.0), json!(saved.1), json!(menu::version()));
    }

    async fn load_wallets(ctx: &ExtensionContext, zerion: &Zerion, screen: &mut Value) -> Result<(), Fault> {
        let saved = menu::saved(ctx).await?;
        let one = |address: String| {
            let zerion = zerion.clone();
            async move {
                let (who, worth) = tokio::join!(resolve(&address), zerion.portfolio(&address));
                (who.ok().flatten().unwrap_or(Identity { address, ..Identity::default() }), worth)
            }
        };
        let found = kit::fan_out(saved.0.clone(), 5, one).await;
        // What concerns the key concerns all of them, and one that works shows that it does.
        let fault = found.iter().filter_map(|(_, worth)| worth.as_ref().err()).find(|fault| fault.settings || matches!(fault.status, 402 | 429));
        let nothing = found.iter().all(|(_, worth)| worth.is_err()).then(|| found.first().and_then(|(_, worth)| worth.as_ref().err())).flatten();
        if let Some(fault) = fault.or(nothing) {
            return Err(fault.clone());
        }
        let row = |(who, worth): &(Identity, Result<api::Portfolio, Fault>)| json!({"who": who.json(), "worth": worth.as_ref().ok().map(api::Portfolio::json)});
        screen["wallets"] = found.iter().map(row).collect();
        Self::remember(screen, saved);
        Ok(())
    }

    async fn load_wallet(ctx: &ExtensionContext, zerion: &Zerion, screen: &mut Value) -> Result<(), Fault> {
        let wanted = kit::text(screen, "who").to_owned();
        let who = resolve(&wanted).await?.ok_or_else(|| Fault::titled("Incorrect Address", format!("\"{}\" is not the address of a wallet or a known ENS name.", ui::clean_line(&wanted, 100))))?;
        let (worth, chains) = tokio::try_join!(zerion.portfolio(&who.address), zerion.chains())?;
        if screen["chain"].is_null() {
            screen["chain"] = sdk::read_store(ctx, LOOK).await.unwrap_or_default()["chain"].clone();
        }
        // A network that this wallet does not use would only show an empty page.
        let chain = worth.chains.iter().find(|chain| screen["chain"] == chain.as_str()).map_or(ALL, String::as_str);
        let (rows, recent) = tokio::join!(zerion.positions(&who.address, chain), zerion.moves(&who.address, chain, 2, None));
        screen["chain"] = json!(chain);
        screen["rows"] = json!(rows?);
        // Without the last transactions the page still shows what matters most.
        screen["recent"] = json!(recent.ok().map(|(rows, _)| rows));
        screen["chains"] = chains;
        screen["used"] = json!(worth.chains);
        screen["wallet"] = json!({"who": who.json(), "worth": worth.json()});
        Self::remember(screen, menu::saved(ctx).await?);
        Ok(())
    }

    async fn load_history(zerion: &Zerion, screen: &mut Value) -> Result<(), Fault> {
        let next = screen["next"].as_str().filter(|_| screen["appending"] == true).map(str::to_owned);
        let (rows, after) = zerion.moves(kit::text(screen, "address"), kit::text(screen, "chain"), PAGE, next.as_deref()).await?;
        let mut all = if next.is_some() { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        // The same page again would never end.
        let stuck = after.is_some() && after == next;
        all.extend(rows);
        screen["next"] = json!(after.filter(|_| all.len() < MOST_MOVES && !stuck));
        screen["more"] = json!(screen["next"].is_string());
        screen["rows"] = json!(all);
        Ok(())
    }

    async fn load_token(zerion: &Zerion, screen: &mut Value) -> Result<(), Fault> {
        let token = &screen["token"];
        let id = kit::text(token, "token").to_owned();
        let (address, chain) = (kit::text(screen, "address").to_owned(), kit::text(screen, "chain").to_owned());
        // On a network without this token there is nothing to say about gains.
        let (single, place) = (!address.is_empty() && chain != ALL, token["place"].as_str().map(str::to_owned));
        let gains = async {
            match (address.is_empty(), single, &place) {
                (true, ..) => json!(null),
                (_, true, None) => json!("Unavailable for this chain"),
                (_, _, place) => zerion.gains(&address, &id, place.as_deref().filter(|_| single)).await.unwrap_or(json!("PnL unavailable")),
            }
        };
        let whose = format!("fungibles/{}", sdk::encode_component(&id));
        let (market, points, gains) = tokio::join!(zerion.market(&id), zerion.chart(&whose, "day"), gains);
        screen["market"] = market?;
        screen["points"] = json!(points.unwrap_or_default());
        screen["gains"] = gains;
        Ok(())
    }

    async fn load_performance(zerion: &Zerion, screen: &mut Value) -> Result<(), Fault> {
        let address = kit::text(screen, "address").to_owned();
        let whose = format!("wallets/{address}");
        let (worth, points) = tokio::try_join!(zerion.portfolio(&address), zerion.chart(&whose, PERIODS[Self::period(screen)].1))?;
        (screen["worth"], screen["points"]) = (worth.json(), json!(points));
        Ok(())
    }

    fn period(screen: &Value) -> usize {
        screen["period"].as_u64().and_then(|index| usize::try_from(index).ok()).filter(|index| *index < PERIODS.len()).unwrap_or(1)
    }

    fn points(screen: &Value) -> Vec<(i64, f64)> {
        kit::array(&screen["points"]).iter().filter_map(|point| Some((point[0].as_i64()?, point[1].as_f64()?))).collect()
    }

    /// The row of a wallet. In the list of wallets its first action opens it.
    fn wallet_row(screen: &Value, wallet: &Value, listed: bool, view: &mut View) -> Value {
        let (who, worth) = (&wallet["who"], &wallet["worth"]);
        let (address, name) = (kit::text(who, "address"), kit::text(who, "name"));
        let brief = short(address, 5, 6);
        let shown = if name.is_empty() { brief.as_str() } else { name };
        let web = kit::open(view, "Open in Zerion Web App", &format!("{SITE}/{address}"));
        let mut actions = if listed { vec![view.action("Go to Wallet", "push", Self::wallet_screen(address)), web] } else { vec![web] };
        actions.push(if screen["bar"] == address { view.action("Remove from Menu Bar", "bar", "") } else { view.action("Select for Menu Bar", "bar", address) });
        actions.push(Self::keep_action(screen, address, view));
        actions.push(view.action("Show Performance", "push", json!({"kind": "performance", "address": address, "name": shown})));
        actions.push(kit::refresh(view));
        let number = |part: &str| worth[part].as_f64().unwrap_or(0.0);
        let extras = if worth.is_object() { vec![format!("${:.2}", number("total")), if number("total") == 0.0 { "0% ($0.00)".into() } else { figures::change(number("percent"), number("absolute")) }] } else { vec!["Not available now".into()] };
        let icon = kit::picture_or(kit::text(who, "picture"), kit::icon("👛", "blue"));
        Row { id: address, title: shown, subtitle: if name.is_empty() { "" } else { &brief }, icon, extras, actions }.build()
    }

    fn keep_action(screen: &Value, address: &str, view: &mut View) -> String {
        if kit::array(&screen["saved"]).iter().any(|one| one == address) { kit::danger(view, "Remove Wallet", "forget", json!(address)) } else { view.action("Save Wallet", "save", address) }
    }

    fn token_row(screen: &Value, row: &Value, index: usize, view: &mut View) -> Value {
        let (token, address) = (kit::text(row, "token"), kit::text(&screen["wallet"]["who"], "address"));
        let actions = vec![
            kit::open(view, "Open in Zerion Web App", &format!("{SITE}/tokens/{}?address={address}", sdk::encode_component(token))),
            view.action("Show Details", "push", json!({"kind": "token", "token": row, "address": address, "chain": screen["chain"], "chains": Self::networks(screen, &row["chains"])})),
        ];
        let (value, percent) = (row["value"].as_f64().unwrap_or(0.0), row["percent"].as_f64().unwrap_or(0.0));
        let dollars = if percent == -100.0 { value } else { percent / 100.0 * value / (1.0 + percent / 100.0) };
        let networks = Self::networks(screen, &row["chains"]);
        let place = match networks.as_slice() {
            [one] => one.clone(),
            several => format!("{} networks", several.len()),
        };
        let extras = vec![format!("{:.2} {}", row["quantity"].as_f64().unwrap_or(0.0), kit::text(row, "symbol")), format!("${value:.2}"), if value == 0.0 { "0% ($0.00)".into() } else { figures::change(percent, dollars) }, place];
        let kind = Some(kit::text(row, "kind")).filter(|kind| *kind != "wallet").unwrap_or_default();
        let icon = kit::picture_or(kit::text(row, "icon"), kit::icon("🪙", "blue"));
        Row { id: &format!("t{index}"), title: kit::text(row, "name"), subtitle: kind, icon, extras, actions }.build()
    }

    fn networks(screen: &Value, ids: &Value) -> Vec<String> {
        kit::array(ids).iter().filter_map(Value::as_str).map(|id| moves::network(&screen["chains"], id)).collect()
    }

    /// A transaction. In the history a panel shows its details, elsewhere a page.
    fn move_row(screen: &Value, entry: &Value, id: &str, wallet: &str, view: &mut View) -> Value {
        let history = screen["kind"] == "history";
        let panel = history && screen["detail"] == true;
        let (url, known) = moves::page(entry, &screen["chains"], wallet);
        let mut actions = vec![kit::open(view, if known { "Open in Explorer" } else { "Open in Zerion Web App" }, &url)];
        actions.push(match (history, panel) {
            (true, true) => view.action("Hide Details", "toggle", Value::Null),
            (true, false) => view.action("Show Details", "toggle", Value::Null),
            _ => view.action("Show Details", "push", json!({"kind": "move", "entry": entry, "address": wallet, "chains": {(kit::text(entry, "chain")): screen["chains"][kit::text(entry, "chain")]}})),
        });
        actions.push(kit::copy(view, "Copy Transaction Hash", kit::text(entry, "hash"), "Copied the hash"));
        let party = kit::text(entry, "party");
        if !party.is_empty() {
            actions.push(kit::copy(view, "Copy Counterparty Address", party, "Copied the address"));
            actions.push(view.action("Open Counterparty Wallet", "push", Self::wallet_screen(party)));
        }
        let app = kit::text(entry, "app");
        let subtitle = if panel { String::new() } else if !app.is_empty() || party.is_empty() { app.into() } else { format!("{} {}", kit::text(entry, "label"), short(party, 6, 4)) };
        let extras = moves::extras(entry, &moves::network(&screen["chains"], kit::text(entry, "chain")), history, panel);
        let mut item = Row { id, title: &moves::title(entry), subtitle: &subtitle, icon: moves::sign(entry), extras, actions }.build();
        if panel {
            kit::aside(&mut item, "", moves::facts(entry, &screen["chains"], wallet));
        }
        item
    }

    fn wallet_page(screen: &Value, view: &mut View) -> Value {
        let wallet = &screen["wallet"];
        let address = kit::text(&wallet["who"], "address");
        let finds = |text: String| {
            let one = json!(text);
            let found = kit::visible(screen, std::iter::once(&one), kit::show).0.len();
            found > 0
        };
        let mut children = vec![];
        if finds(format!("{address} {}", kit::text(&wallet["who"], "name"))) {
            children.push(Self::wallet_row(screen, wallet, false, view));
        }
        let mut rows = vec![];
        let part = || "Recent Activity".to_owned();
        for (index, entry) in kit::array(&screen["recent"]).iter().enumerate().filter(|(_, entry)| finds(moves::words(entry))) {
            rows.push((part(), Self::move_row(screen, entry, &format!("m{index}"), address, view)));
        }
        if screen["recent"].is_array() && finds("history activity transactions view full".into()) {
            let none = kit::array(&screen["recent"]).is_empty();
            let history = json!({"kind": "history", "search": "here", "address": address, "chain": screen["chain"], "chains": screen["chains"], "used": screen["used"]});
            let actions = if none { vec![kit::refresh(view)] } else { vec![view.action("View Full History", "push", history)] };
            rows.push((part(), Row { id: "history", title: if none { "No activity yet" } else { "View Full History" }, icon: kit::icon("🕘", "blue"), actions, ..Row::default() }.build()));
        }
        let (tokens, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {} {}", kit::text(row, "name"), kit::text(row, "symbol"), kit::text(row, "part")));
        for (index, row) in tokens.into_iter().enumerate() {
            rows.push((kit::text(row, "part").to_owned(), Self::token_row(screen, row, index, view)));
        }
        children.extend(kit::sections(rows));
        if children.is_empty() {
            let again = kit::refresh(view);
            children.push(kit::nothing("Nothing Found", "Nothing in this wallet matches these words.", &[again]));
        }
        kit::list(children, kit::props(screen, "Filter Tokens", more))
    }

    fn history_page(screen: &Value, view: &mut View) -> Value {
        let (rows, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), moves::words);
        let (today, address) = (Local::now().date_naive(), kit::text(screen, "address"));
        let mut out = vec![];
        for (index, entry) in rows.into_iter().enumerate() {
            out.push((moves::day(entry["at"].as_i64(), today), Self::move_row(screen, entry, &index.to_string(), address, view)));
        }
        // While something is searched, no more pages are loaded: they would use up the requests.
        let props = kit::props(screen, "Filter Transactions", more || (screen["more"] == true && kit::text(screen, "query").trim().is_empty()));
        if out.is_empty() {
            let again = kit::refresh(view);
            return kit::list(vec![kit::nothing("No Activity", "There is no transaction to show here.", &[again])], props);
        }
        kit::list(kit::sections(out), if screen["detail"] == true { kit::with_panel(props) } else { props })
    }

    fn find_page(screen: &Value, view: &mut View) -> Value {
        let mut rows = vec![];
        let who = &screen["who"];
        if who.is_object() {
            let (address, name) = (kit::text(who, "address"), kit::text(who, "name"));
            let brief = short(address, 3, 6);
            let actions = vec![view.action("Go to Wallet", "push", Self::wallet_screen(address)), kit::open(view, "Open in Zerion Web App", &format!("{SITE}/{address}")), Self::keep_action(screen, address, view)];
            let icon = kit::picture_or(kit::text(who, "picture"), kit::icon("👛", "blue"));
            rows.push(("Wallets".to_owned(), Row { id: "wallet", title: if name.is_empty() { &brief } else { name }, subtitle: if name.is_empty() { "" } else { &brief }, icon, extras: vec![], actions }.build()));
        }
        for token in kit::array(&screen["tokens"]) {
            let id = kit::text(token, "id");
            let detail = json!({"token": id, "name": token["name"], "symbol": token["symbol"], "price": token["price"], "percent": token["percent"]});
            let actions = vec![kit::open(view, "Open in Zerion Web App", &format!("{SITE}/tokens/{}", sdk::encode_component(id))), view.action("Show Details", "push", json!({"kind": "token", "token": detail}))];
            let percent = format!("{:.0}%", token["percent"].as_f64().unwrap_or(0.0));
            let extras = vec![format!("${:.2}", token["price"].as_f64().unwrap_or(0.0)), if percent == "-0%" { "0%".into() } else { percent }];
            rows.push(("Tokens".into(), Row { id, title: kit::text(token, "name"), subtitle: kit::text(token, "symbol"), icon: kit::picture_or(kit::text(token, "icon"), kit::icon("🪙", "blue")), extras, actions }.build()));
        }
        let children = if rows.is_empty() {
            let empty = kit::text(screen, "query").trim().is_empty();
            let again = kit::refresh(view);
            let (title, message) = if empty { ("Search Web3", "Type the name of a token, the address of a wallet or an ENS name.") } else { ("Nothing Found", "No token and no wallet has this name.") };
            vec![kit::nothing(title, message, &[again])]
        } else {
            kit::sections(rows)
        };
        kit::list(children, kit::props(screen, "Token, Address or Domain", false))
    }

    fn token_page(screen: &Value, view: &mut View) -> Value {
        let (token, market) = (&screen["token"], &screen["market"]);
        let known = |name: &str| market[name].as_f64().or(token[name].as_f64());
        let change = known("price").zip(known("percent")).map(|(price, percent)| (if percent == -100.0 { -price } else { price - price / (1.0 + percent / 100.0) }, Some(percent)));
        let text = card(known("price").map(price), change, PERIODS[1].2, &Self::points(screen));
        let show = |name: &str, form: fn(f64) -> String| market[name].as_f64().map(form).unwrap_or_default();
        let dollars = |number: f64| format!("${}", compact(number));
        let changes: Vec<String> = kit::array(&market["changes"]).iter().filter_map(|one| Some(format!("{} {}", one[0].as_str()?, signed_percent(one[1].as_f64()?)))).collect();
        let mut facts = vec![
            Fact::Label("Market Cap", show("cap", dollars)),
            Fact::Label("Fully Diluted Valuation", show("diluted", dollars)),
            Fact::Label("24h Volume", show("volume", dollars)),
            Fact::Label("Circulating Supply", show("circulating", compact)),
            Fact::Label("Total Supply", show("supply", compact)),
            Fact::Label("Price Change", changes.join(" · ")),
        ];
        let address = kit::text(screen, "address");
        if !address.is_empty() {
            let networks: Vec<&str> = kit::array(&screen["chains"]).iter().filter_map(Value::as_str).collect();
            facts.extend([
                Fact::Line,
                Fact::Label("Balance", format!("{} {}", quantity(token["quantity"].as_f64().unwrap_or(0.0)), kit::text(token, "symbol"))),
                Fact::Label("Value", token["value"].as_f64().map(usd).unwrap_or_default()),
                Fact::Label(if networks.len() > 1 { "Chains" } else { "Chain" }, networks.join(", ")),
                Fact::Line,
            ]);
            facts.extend(Self::gains(&screen["gains"]));
        }
        let links = kit::array(&market["links"]);
        if !links.is_empty() {
            facts.push(Fact::Line);
        }
        facts.extend(links.iter().map(|link| Fact::Link("Link", kit::show(&link[0]), link[1].as_str().unwrap_or_default().into())));
        let tail = if address.is_empty() { String::new() } else { format!("?address={address}") };
        let actions = vec![kit::open(view, "Open in Zerion Web App", &format!("{SITE}/tokens/{}{tail}", sdk::encode_component(kit::text(token, "token")))), kit::refresh(view)];
        kit::detail(&text, facts, actions)
    }

    fn gains(gains: &Value) -> Vec<Fact> {
        if let Some(message) = gains.as_str() {
            return vec![Fact::Label("PnL", message.into())];
        }
        let show = |name: &str, form: fn(f64) -> String| gains[name].as_f64().map(form).unwrap_or_default();
        let total = match gains["percent"].as_f64() {
            Some(percent) => format!("{} ({})", show("total", signed_usd), signed_percent(percent)),
            None => show("total", signed_usd),
        };
        vec![
            Fact::Label("Total Gain", total),
            Fact::Label("Realized", show("realized", signed_usd)),
            Fact::Label("Unrealized", show("unrealized", signed_usd)),
            Fact::Label("Total Invested", show("invested", usd)),
            Fact::Label("Net Invested", show("net", usd)),
            Fact::Label("Avg. Buy Price", show("bought", price)),
        ]
    }

    fn performance_page(screen: &Value, view: &mut View) -> Value {
        let (index, points, worth) = (Self::period(screen), Self::points(screen), &screen["worth"]);
        // The change of a day is the one on the row of the wallet.
        let change = if index == 1 { worth["absolute"].as_f64().map(|dollars| (dollars, worth["percent"].as_f64())) } else { difference(&points) };
        let total = worth["total"].as_f64().map(usd).unwrap_or_default();
        let text = card(Some(total.clone()), change, PERIODS[index].2, &points);
        let last = PERIODS.len() - 1;
        let mut actions = vec![view.action("Next Period", "period", json!(if index == last { 0 } else { index + 1 })), view.action("Previous Period", "period", json!(if index == 0 { last } else { index - 1 }))];
        actions.extend(PERIODS.iter().enumerate().map(|(other, (label, ..))| view.action(&format!("Show {label}{}", if other == index { " ✓" } else { "" }), "period", json!(other))));
        actions.extend([kit::copy(view, "Copy Total Value", &total, "Copied the value"), kit::open(view, "Open in Zerion Web App", &format!("{SITE}/{}", kit::text(screen, "address"))), kit::refresh(view)]);
        kit::detail(&text, vec![], actions)
    }
}

impl App for Wallets {
    fn home(&self, command: &str, payload: &Value) -> Value {
        let given = |name: &str| ui::clean_line(kit::text(&payload["argumentValues"], name), 300);
        match command {
            "address-info" => Self::wallet_screen(&given("account")),
            "find-token-or-address" => {
                let query = Some(given("query")).filter(|query| !query.is_empty()).unwrap_or_else(|| ui::clean_line(kit::text(payload, "searchText"), 300));
                json!({"kind": "find", "search": "remote", "query": query})
            }
            _ => json!({"kind": "wallets", "search": "here"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let zerion = Zerion::open(&payload["preferences"])?;
        match kit::text(screen, "kind") {
            "wallet" => Self::load_wallet(ctx, &zerion, screen).await,
            "history" => Self::load_history(&zerion, screen).await,
            "token" => Self::load_token(&zerion, screen).await,
            "performance" => Self::load_performance(&zerion, screen).await,
            "move" => Ok(()),
            "find" => {
                Self::remember(screen, menu::saved(ctx).await?);
                let query = kit::text(screen, "query").trim().to_owned();
                (screen["tokens"], screen["who"]) = (json!([]), Value::Null);
                if !query.is_empty() {
                    let (tokens, who) = tokio::join!(zerion.tokens(&query), resolve(&query));
                    // Without the name service the tokens can still be found.
                    (screen["tokens"], screen["who"]) = (json!(tokens?), json!(who.ok().flatten().map(|who| who.json())));
                }
                Ok(())
            }
            _ => Self::load_wallets(ctx, &zerion, screen).await,
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let used = kit::array(&screen["used"]);
        if used.is_empty() || !matches!(kit::text(screen, "kind"), "wallet" | "history") {
            return None;
        }
        let ids = std::iter::once(ALL).chain(used.iter().filter_map(Value::as_str));
        let options: Vec<(String, String)> = ids.map(|id| (id.to_owned(), moves::network(&screen["chains"], id))).collect();
        Some(view.dropdown("Filter portfolio by network", kit::text(screen, "chain"), "chain", options.iter().map(|(id, name)| (id.as_str(), name.as_str()))))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "wallet" => {
                let who = &screen["wallet"]["who"];
                let title = Some(kit::text(who, "name")).filter(|name| !name.is_empty()).map_or_else(|| short(kit::text(who, "address"), 5, 6), str::to_owned);
                (title, Self::wallet_page(screen, view))
            }
            "history" => ("History".into(), Self::history_page(screen, view)),
            "find" => ("Search Web3".into(), Self::find_page(screen, view)),
            "token" => (kit::text(&screen["token"], "name").into(), Self::token_page(screen, view)),
            "performance" => (format!("{} · Performance", kit::text(screen, "name")), Self::performance_page(screen, view)),
            "move" => {
                let (entry, wallet) = (&screen["entry"], kit::text(screen, "address"));
                let (url, known) = moves::page(entry, &screen["chains"], wallet);
                let actions = vec![kit::open(view, if known { "Open in Explorer" } else { "Open in Zerion Web App" }, &url), kit::copy(view, "Copy Transaction Hash", kit::text(entry, "hash"), "Copied the hash")];
                (moves::title(entry), kit::detail(&format!("# {}", ui::escape_markdown(&moves::title(entry))), moves::facts(entry, &screen["chains"], wallet), actions))
            }
            _ => {
                let words = |row: &Value| format!("{} {}", kit::text(&row["who"], "address"), kit::text(&row["who"], "name"));
                let (wallets, more) = kit::visible(screen, kit::array(&screen["wallets"]).iter(), words);
                let mut rows: Vec<Value> = wallets.into_iter().map(|wallet| Self::wallet_row(screen, wallet, true, view)).collect();
                if rows.is_empty() {
                    let find = view.action("Search Web3", "push", json!({"kind": "find", "search": "remote"}));
                    let (title, message) = if kit::text(screen, "query").trim().is_empty() { ("No Saved Wallets Yet", "Search for any wallet, then choose Save Wallet in its actions.") } else { ("Nothing Found", "No saved wallet matches these words.") };
                    rows.push(kit::nothing(title, message, &[find]));
                }
                ("My Wallets".into(), kit::list(rows, kit::props(screen, "Filter Wallets", more)))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let address = data.as_str().unwrap_or_default().to_owned();
        let said = match verb {
            "toggle" => {
                screen["detail"] = json!(screen["detail"] != true);
                return Ok(After::Redraw);
            }
            "period" => {
                screen["period"] = data;
                return Ok(After::Reload);
            }
            "chain" => {
                let chain = kit::text(&payload["formValues"], "value").to_owned();
                if screen["chain"] == chain.as_str() {
                    return Ok(After::Redraw);
                }
                screen["chain"] = json!(chain);
                if screen["kind"] == "wallet" {
                    kit::change(ctx, LOOK, "chain", move |_| json!(chain)).await?;
                }
                return Ok(After::Reload);
            }
            "bar" => {
                menu::choose(ctx, &address).await?;
                if address.is_empty() {
                    tray::wake();
                    "Removed from the menu bar".to_owned()
                } else {
                    tray::enable::<WalletMenu>(ctx, wanted(payload)).await?
                }
            }
            "save" => {
                menu::save(ctx, address).await?;
                tray::wake();
                "Wallet saved".into()
            }
            "forget" => {
                if !kit::confirm(ctx, "Remove Wallet?", &format!("{} will no longer be in My Wallets.", short(&address, 5, 6)), "Remove").await? {
                    return Ok(After::Stay);
                }
                menu::remove(ctx, address.clone()).await?;
                tray::wake();
                if let Some(wallets) = screen["wallets"].as_array_mut() {
                    wallets.retain(|wallet| wallet["who"]["address"] != address.as_str());
                }
                "Wallet removed".into()
            }
            _ => return Ok(After::Redraw),
        };
        Self::remember(screen, menu::saved(ctx).await?);
        Ok(After::Said(said))
    }

    /// A wallet was saved or removed on another screen.
    fn due(&self, screen: &Value) -> bool {
        screen["kind"] == "wallets" && screen["version"].is_u64() && screen["version"] != menu::version()
    }
}

/// What the menu needs of the settings.
fn wanted(payload: &Value) -> Value {
    json!({"apiKey": payload["preferences"]["apiKey"]})
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let starts = op == "extension:run-command";
    if let Some(url) = site_page(command, payload).or_else(|message| if starts { Err(message) } else { Ok(Some(String::new())) })? {
        if !starts {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, &url).await?;
        return Ok(sdk::no_view("Opened in the browser"));
    }
    if command == "menu-bar-wallet" {
        if !starts {
            return Ok(sdk::unchanged());
        }
        Zerion::open(&payload["preferences"]).map_err(|fault| fault.message)?;
        return tray::enable::<WalletMenu>(ctx, wanted(payload)).await.map(|said| sdk::no_view(&said));
    }
    if starts {
        tray::learn(ctx, wanted(payload)).await;
    }
    kit::serve(&Wallets, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_of_the_web_app() {
        let collection = |name: &str| site_page("collection", &json!({"argumentValues": {"collection": name}}));
        assert_eq!(collection("  Bored  Ape Yacht_Club! ").unwrap().unwrap(), "https://app.zerion.io/collections/bored-ape-yacht_club");
        assert!(collection("../..").is_err() && collection("обезьяны").is_err() && collection("").is_err());
        assert_eq!(site_page("market", &Value::Null).unwrap().unwrap(), "https://app.zerion.io/explore/top_tokens");
        assert_eq!(site_page("my-wallets", &Value::Null), Ok(None));
    }

    #[test]
    fn cards() {
        let text = card(Some(usd(1234.5)), Some((-12.0, Some(-0.96))), "Past week", &[(0, 10.0), (60, 5.0)]);
        assert!(text.starts_with("# $1,234\\.50\n\n**\u{2212}0\\.96% \\($12\\.00\\)** · Past week\n\n![Chart]"), "{text}");
        assert!(text.contains("Low $5\\.00 · High $10\\.00"));
        assert!(card(None, None, "", &[(0, 1.0)]).starts_with("*No chart"));
        assert_eq!((difference(&[(0, 10.0), (1, 15.0)]), difference(&[(0, 0.0), (1, 5.0)]), difference(&[(0, 1.0)])), (Some((5.0, Some(50.0))), Some((5.0, None)), None));
    }
}
