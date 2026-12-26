//! Solana Explorer: accounts, transactions, tokens and blocks of three clusters.
//!
//! Everything here is a public read through the public RPC servers of Solana. The original loaded
//! a list of every token at the start; that list has grown to 67 MB, so the search of the same
//! provider is asked instead.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "searches";
const LAMPORTS: f64 = 1e9;

fn cluster(command: &str) -> &'static str {
    match command {
        "testnet" => "testnet",
        "devnet" => "devnet",
        _ => "mainnet-beta",
    }
}

/// Base address of an explorer and its words for a transaction, an address, a block and a token.
fn explorer(payload: &Value) -> [&'static str; 5] {
    match kit::text(&payload["preferences"], "explorer") {
        "SOLANA_EXPLORER" => ["https://explorer.solana.com", "tx", "address", "block", "address"],
        "SOLANA_FM" => ["https://solana.fm", "tx", "address", "block", "address"],
        "SOLANA_BEACH" => ["https://solanabeach.io", "transaction", "address", "block", "token"],
        _ => ["https://solscan.io", "tx", "address", "block", "token"],
    }
}

/// The page of something in the explorer that the screen remembers.
fn link(screen: &Value, kind: &str, input: &str) -> String {
    let word = |at: usize| screen["explorer"][at].as_str().unwrap_or_default();
    let place = match kind {
        "Transaction" => word(1),
        "Address" => word(2),
        "Block" => word(3),
        _ => word(4),
    };
    format!("{}/{place}/{}?cluster={}", word(0), sdk::encode_component(input), kit::text(screen, "cluster"))
}

/// Addresses have 44 characters and signatures 88 in the search; elsewhere they may be a bit shorter.
fn is_base58(text: &str) -> bool {
    (32..=88).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() && !b"0OIl".contains(&b))
}

/// What a typed text can only mean: an account or a transaction.
fn direct(query: &str) -> Option<&'static str> {
    match query.len() {
        44 if is_base58(query) => Some("Address"),
        88 if is_base58(query) => Some("Transaction"),
        _ => None,
    }
}

fn shortened(kind: &str, data: &str) -> String {
    let keep = match kind {
        "Transaction" => 12,
        "Address" => 8,
        _ => return data.to_owned(),
    };
    match (data.get(..keep), data.len().checked_sub(keep).and_then(|at| data.get(at..))) {
        (Some(start), Some(end)) if data.len() > 2 * keep => format!("{start}...{end}"),
        _ => data.to_owned(),
    }
}

/// Big numbers as 1.2k, 3.4M and 5.6B.
fn compact(number: f64) -> String {
    let (size, suffix) = match number.abs() {
        n if n >= 1e9 => (1e9, "B"),
        n if n >= 1e6 => (1e6, "M"),
        n if n >= 1e3 => (1e3, "k"),
        _ => return format!("{number}"),
    };
    format!("{:.1}{suffix}", number / size)
}

fn sol(lamports: &Value) -> String {
    format!("{} SOL", tidy(lamports.as_f64().unwrap_or(0.0) / LAMPORTS))
}

/// At most nine decimals, the most a token usually has, without zeros at the end.
fn tidy(number: f64) -> String {
    let fixed = format!("{number:.9}");
    let short = fixed.trim_end_matches('0').trim_end_matches('.');
    if short == "-0" { "0".into() } else { short.into() }
}

async fn rpc(cluster: &str, method: &str, params: Value) -> Result<Value, Fault> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let reply = web::Request::post(format!("https://api.{cluster}.solana.com/"), body).send().await?;
    let mut answer = kit::judge(&reply, "Solana")?;
    if let Some(error) = answer["error"].as_object() {
        let why = error.get("message").map(kit::show).unwrap_or_default();
        return Err(Fault::titled("Solana Could Not Answer", if why.is_empty() { "The server gave no reason.".into() } else { why }));
    }
    match answer.as_object_mut().and_then(|answer| answer.remove("result")) {
        Some(result) => Ok(result),
        None => Err(kit::unreadable("Solana")),
    }
}

/// Up to ten tokens with the text in their symbol, as the original filtered its list.
async fn tokens(query: &str) -> Result<Vec<Value>, Fault> {
    let url = format!("https://lite-api.jup.ag/tokens/v2/search?query={}", sdk::encode_component(query));
    let answer = kit::judge(&web::Request::get(url).send().await?, "Jupiter")?;
    let found = answer.as_array().ok_or_else(|| kit::unreadable("Jupiter"))?;
    let wanted = query.to_lowercase();
    let fits = |token: &&Value| kit::text(token, "symbol").to_lowercase().contains(&wanted) && is_base58(kit::text(token, "id"));
    let part = |token: &Value| {
        json!({
            "address": token["id"], "symbol": kit::show(&token["symbol"]), "name": kit::show(&token["name"]), "decimals": token["decimals"].as_u64(),
            "icon": ui::bounded(kit::text(token, "icon"), 1000), "verified": token["isVerified"] == true,
            "price": token["usdPrice"].as_f64(), "cap": token["mcap"].as_f64(), "change": token["stats24h"]["priceChange"].as_f64(),
            "bought": token["stats24h"]["buyVolume"].as_f64(), "sold": token["stats24h"]["sellVolume"].as_f64(),
        })
    };
    Ok(found.iter().filter(fits).take(10).map(part).collect())
}

/// Remembers a search and forgets the oldest ones beyond the number in the settings.
async fn remember(ctx: &ExtensionContext, payload: &Value, screen: &Value, kind: &'static str, data: &str) -> Result<(), Fault> {
    let most = kit::setting(payload, "maxStorage").and_then(|most| most.parse::<usize>().ok()).unwrap_or(20).clamp(1, 100);
    let (cluster, data) = (kit::text(screen, "cluster").to_owned(), data.to_owned());
    let add = move |old: Value| {
        let mut all = kit::array(&old).to_vec();
        all.retain(|one| one["data"] != data || one["cluster"] != cluster);
        all.insert(0, json!({"data": data, "type": kind, "cluster": cluster}));
        let mut room = most;
        all.retain(|one| {
            let keep = one["cluster"] != cluster || room > 0;
            if one["cluster"] == cluster {
                room = room.saturating_sub(1);
            }
            keep
        });
        json!(all)
    };
    kit::change(ctx, STORE, "searches", add).await.map(|_| ())
}

async fn account(cluster: &str, address: &str) -> Result<Value, Fault> {
    let info = rpc(cluster, "getAccountInfo", json!([address, {"encoding": "base64", "dataSlice": {"offset": 0, "length": 0}}]));
    let list = rpc(cluster, "getSignaturesForAddress", json!([address, {"limit": 1000}]));
    let (info, list) = tokio::try_join!(info, list)?;
    let value = &info["value"];
    let row = |one: &Value| json!({"signature": kit::text(one, "signature"), "slot": one["slot"].as_u64(), "memo": kit::show(&one["memo"]), "time": one["blockTime"].as_i64()});
    let rows: Vec<Value> = kit::array(&list).iter().filter(|one| is_base58(kit::text(one, "signature"))).map(row).collect();
    Ok(json!({"lamports": value["lamports"].as_u64().unwrap_or(0), "owner": kit::show(&value["owner"]), "executable": value["executable"] == true, "transactions": rows}))
}

async fn transaction(cluster: &str, signature: &str) -> Result<Value, Fault> {
    let found = rpc(cluster, "getTransaction", json!([signature, {"encoding": "jsonParsed", "maxSupportedTransactionVersion": 0}])).await?;
    if found.is_null() {
        return Err(Fault::titled("Transaction Not Found", "This cluster does not know the signature."));
    }
    read_transaction(&found).ok_or_else(|| kit::unreadable("Solana"))
}

fn read_transaction(found: &Value) -> Option<Value> {
    let (meta, message) = (found["meta"].as_object()?, &found["transaction"]["message"]);
    let (before, after) = (meta.get("preBalances")?.as_array()?, meta.get("postBalances")?.as_array()?);
    let mut accounts = vec![];
    for (index, key) in message["accountKeys"].as_array()?.iter().enumerate() {
        let (pre, post) = (before.get(index).and_then(Value::as_i64).unwrap_or(0), after.get(index).and_then(Value::as_i64).unwrap_or(0));
        accounts.push(json!({
            "address": kit::text(key, "pubkey"), "signer": key["signer"] == true, "writable": key["writable"] == true,
            "before": pre, "after": post, "change": post.saturating_sub(pre),
        }));
    }
    let meta = &found["meta"];
    // The balance before belongs to the same account and token, wherever it is in its list.
    let same = |a: &Value, b: &Value| a["accountIndex"] == b["accountIndex"] && a["mint"] == b["mint"];
    let amount = |one: &Value| one["uiTokenAmount"]["uiAmountString"].as_str().and_then(|raw| raw.parse::<f64>().ok()).unwrap_or(0.0);
    let token = |one: &Value| {
        let old = kit::array(&meta["preTokenBalances"]).iter().find(|old| same(old, one)).map_or(0.0, amount);
        let owner = one["accountIndex"].as_u64().and_then(|at| accounts.get(usize::try_from(at).ok()?)).map(|account| account["address"].clone());
        json!({"address": owner, "before": old, "after": kit::show(&one["uiTokenAmount"]["uiAmountString"]), "change": amount(one) - old})
    };
    let balances: Vec<Value> = kit::array(&meta["postTokenBalances"]).iter().take(100).map(token).collect();
    let error = if meta["err"].is_null() { String::new() } else { ui::clean_line(&meta["err"].to_string(), 500) };
    accounts.truncate(500);
    Some(json!({
        "error": error, "fee": meta["fee"].as_u64(), "time": found["blockTime"].as_i64(), "blockhash": kit::show(&message["recentBlockhash"]),
        "slot": found["slot"].as_u64(), "version": kit::show(&found["version"]), "accounts": accounts, "balances": balances,
    }))
}

fn moment(seconds: &Value) -> String {
    seconds.as_i64().and_then(|at| at.checked_mul(1000)).map(|at| kit::local(at, "%b %-d, %Y %H:%M:%S")).unwrap_or_default()
}

fn plain(value: &Value) -> String {
    value.as_u64().map(|number| number.to_string()).unwrap_or_default()
}

/// A change with an arrow that shows its direction.
fn arrow(change: f64, unit: &str) -> String {
    let sign = if change > 0.0 { "▲" } else if change < 0.0 { "▼" } else { "●" };
    format!("{sign} {}{unit}", tidy(change))
}

struct Solana;

impl Solana {
    /// A screen that looks at one thing and remembers where it belongs.
    fn target(screen: &Value, kind: &str, data: &str) -> Value {
        json!({"kind": kind, "data": data, "cluster": screen["cluster"], "explorer": screen["explorer"]})
    }

    fn home_page(screen: &Value, view: &mut View) -> Value {
        let query = kit::text(screen, "query");
        let mut rows = vec![];
        if query.is_empty() {
            for (index, one) in kit::array(&screen["searches"]).iter().enumerate() {
                let (kind, data) = (kit::text(one, "type"), kit::text(one, "data"));
                let action = match kind {
                    "Address" => view.action("View Account Details", "push", Self::target(screen, "Address", data)),
                    "Transaction" => view.action("View Transaction Details", "push", Self::target(screen, "Transaction", data)),
                    "Token" => view.action("View Token Details", "again", json!(data)),
                    _ => kit::open(view, "Open in Explorer", &link(screen, "Block", data)),
                };
                let icon = kit::icon(match kind { "Address" => "person", "Transaction" => "document", "Token" => "🪙", _ => "📦" }, "purple");
                let actions = vec![action, kit::danger(view, "Forget This Search", "forget", one.clone())];
                rows.push(("Previous Searches".to_owned(), Row { id: &index.to_string(), title: &shortened(kind, data), icon, extras: vec![kind.into()], actions, ..Row::default() }.build()));
            }
        }
        for token in kit::array(&screen["tokens"]) {
            let actions = vec![view.action("View Token Details", "token", token.clone()), kit::copy(view, "Copy Address", kit::text(token, "address"), "Address copied")];
            let icon = kit::picture_or(kit::text(token, "icon"), kit::icon("🪙", "yellow"));
            let extras = vec![if token["verified"] == true { "Verified" } else { "" }.to_owned()];
            rows.push(("Tokens".to_owned(), Row { id: kit::text(token, "address"), title: kit::text(token, "symbol"), subtitle: kit::text(token, "name"), icon, extras, actions }.build()));
        }
        if !query.is_empty() && query.len() <= 20 && query.bytes().all(|b| b.is_ascii_digit()) {
            let actions = vec![view.action("Open in Explorer", "block", json!(query))];
            rows.push(("Block".to_owned(), Row { id: "block", title: &format!("Slot #{query}"), icon: kit::icon("📦", "purple"), actions, ..Row::default() }.build()));
        }
        let children = if !rows.is_empty() {
            kit::sections(rows)
        } else if query.is_empty() {
            vec![kit::nothing("Look Something Up", "Type an account address, a transaction signature, a slot number or the symbol of a token.", &[])]
        } else if kit::text(screen, "cluster") != "mainnet-beta" {
            vec![kit::nothing("Nothing Found", "Tokens can be searched only on the mainnet. Here you can enter a whole address, a signature or a slot number.", &[])]
        } else {
            vec![kit::nothing("Nothing Found", &format!("No token has “{query}” in its symbol."), &[])]
        };
        kit::list(children, kit::props(screen, "Search by address, transaction signature, slot or token", false))
    }

    fn account_page(screen: &Value, view: &mut View) -> Value {
        let (found, address) = (&screen["found"], kit::text(screen, "data"));
        let again = kit::refresh(view);
        let actions = vec![kit::copy(view, "Copy Address", address, "Address copied"), kit::open(view, "Open in Explorer", &link(screen, "Address", address)), again.clone()];
        let mut details = Row { id: "details", title: "Details", icon: kit::icon("person", "purple"), actions, ..Row::default() }.build();
        let facts = vec![
            Fact::Label("Address", address.into()),
            Fact::Label("Balance", sol(&found["lamports"])),
            Fact::Label("Owner", kit::text(found, "owner").into()),
            Fact::Tags("Executable", vec![if found["executable"] == true { "Yes" } else { "No" }.into()]),
        ];
        kit::aside(&mut details, "", facts);
        let mut children = vec![details];
        let (shown, more) = kit::visible(screen, kit::array(&found["transactions"]).iter(), |one| format!("{} {}", kit::text(one, "signature"), kit::text(one, "memo")));
        let mut rows = vec![];
        for one in shown {
            let signature = kit::text(one, "signature");
            let actions = vec![
                view.action("View Transaction Details", "push", Self::target(screen, "Transaction", signature)),
                kit::copy(view, "Copy Signature", signature, "Signature copied"),
                kit::open(view, "Open in Explorer", &link(screen, "Transaction", signature)),
                again.clone(),
            ];
            let mut row = Row { id: signature, title: signature, icon: kit::icon("document", "purple"), actions, ..Row::default() }.build();
            let facts = vec![Fact::Label("Signature", signature.into()), Fact::Label("Memo", kit::text(one, "memo").into()), Fact::Label("Block Time", moment(&one["time"])), Fact::Label("Slot", plain(&one["slot"]))];
            kit::aside(&mut row, "", facts);
            rows.push(row);
        }
        if !rows.is_empty() {
            children.push(ui::section("Transactions", rows));
        }
        let mut props = kit::props(screen, "Search the transactions", more);
        props["isShowingDetail"] = json!(true);
        kit::list(children, props)
    }

    fn transaction_page(screen: &Value, view: &mut View) -> Value {
        let (found, signature) = (&screen["found"], kit::text(screen, "data"));
        let again = kit::refresh(view);
        let actions = vec![kit::copy(view, "Copy Signature", signature, "Signature copied"), kit::open(view, "Open in Explorer", &link(screen, "Transaction", signature)), again.clone()];
        let mut main = Row { id: "transaction", title: "Transaction", icon: kit::icon("document", "purple"), actions, ..Row::default() }.build();
        let fee = if found["fee"].is_null() { String::new() } else { sol(&found["fee"]) };
        let facts = vec![
            Fact::Label("Error", kit::text(found, "error").into()),
            Fact::Label("Fee", fee),
            Fact::Label("Block Time", moment(&found["time"])),
            Fact::Label("Recent Blockhash", kit::text(found, "blockhash").into()),
            Fact::Label("Slot", plain(&found["slot"])),
            Fact::Label("Version", kit::text(found, "version").into()),
        ];
        kit::aside(&mut main, "", facts);
        let mut children = vec![main];
        let balances = kit::array(&found["balances"]);
        if !balances.is_empty() {
            let mut row = Row { id: "tokens", title: "Token Balances", icon: kit::icon("🪙", "yellow"), actions: vec![again.clone()], ..Row::default() }.build();
            let mut facts = vec![];
            for one in balances {
                let (before, change) = (one["before"].as_f64().unwrap_or(0.0), one["change"].as_f64().unwrap_or(0.0));
                facts.extend([Fact::Label("Address", kit::text(one, "address").into()), Fact::Label("Pre Balance", tidy(before)), Fact::Label("Post Balance", kit::text(one, "after").into()), Fact::Label("Change", arrow(change, "")), Fact::Line]);
            }
            kit::aside(&mut row, "", facts);
            children.push(row);
        }
        let mut rows = vec![];
        for (index, one) in kit::array(&found["accounts"]).iter().enumerate() {
            let address = kit::text(one, "address");
            let actions = vec![
                view.action("View Account Details", "push", Self::target(screen, "Address", address)),
                kit::copy(view, "Copy Address", address, "Address copied"),
                kit::open(view, "Open in Explorer", &link(screen, "Address", address)),
                again.clone(),
            ];
            let mut row = Row { id: &index.to_string(), title: address, icon: kit::icon("person", "purple"), actions, ..Row::default() }.build();
            let tags = [("signer", "Signer"), ("writable", "Writable")].iter().filter(|(name, _)| one[*name] == true).map(|(_, tag)| (*tag).to_owned()).collect();
            let change = one["change"].as_f64().unwrap_or(0.0) / LAMPORTS;
            let facts = vec![Fact::Label("Address", address.into()), Fact::Tags("Details", tags), Fact::Line, Fact::Label("Balance Change", arrow(change, " SOL")), Fact::Label("Pre Balance", sol(&one["before"])), Fact::Label("Post Balance", sol(&one["after"]))];
            kit::aside(&mut row, "", facts);
            rows.push(row);
        }
        children.push(ui::section("Accounts", rows));
        kit::list(children, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search the accounts"}))
    }

    fn token_page(screen: &Value, view: &mut View) -> Value {
        let (token, address) = (&screen["token"], kit::text(&screen["token"], "address"));
        let markdown = format!("# {}\n\n{}", kit::md(&token["name"]), kit::picture(kit::text(token, "icon")));
        let money = |name: &str| token[name].as_f64().filter(|n| *n != 0.0).map(|n| format!("${}", compact(n))).unwrap_or_default();
        let price = token["price"].as_f64();
        // The service gives percent; the price a day ago follows from it.
        let change = price.zip(token["change"].as_f64()).filter(|(_, percent)| *percent > -100.0).map(|(price, percent)| (price - price / (1.0 + percent / 100.0), percent));
        let volume = token["bought"].as_f64().unwrap_or(0.0) + token["sold"].as_f64().unwrap_or(0.0);
        let facts = vec![
            Fact::Label("Name", kit::text(token, "name").into()),
            Fact::Label("Symbol", kit::text(token, "symbol").into()),
            Fact::Label("Address", address.into()),
            Fact::Label("Decimals", plain(&token["decimals"])),
            Fact::Label("Price", price.map(|price| format!("${price}")).unwrap_or_default()),
            Fact::Label("Price Change (24 hours)", change.map(|(dollars, percent)| format!("{} (${dollars:.8})", arrow((percent * 100.0).round() / 100.0, "%"))).unwrap_or_default()),
            Fact::Label("Market Cap", money("cap")),
            Fact::Label("Total Volume (24 hours)", if volume > 0.0 { format!("${}", compact(volume)) } else { String::new() }),
        ];
        let actions = vec![view.action("Reload", "refresh", Value::Null), kit::copy(view, "Copy Address", address, "Address copied"), kit::open(view, "Open in Explorer", &link(screen, "Token", address))];
        kit::detail(&markdown, facts, actions)
    }
}

impl App for Solana {
    fn home(&self, command: &str, payload: &Value) -> Value {
        json!({"kind": "home", "search": "remote", "query": ui::clean_line(kit::text(payload, "searchText"), 300), "cluster": cluster(command), "explorer": explorer(payload)})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (cluster, data) = (kit::text(screen, "cluster").to_owned(), kit::text(screen, "data").to_owned());
        match kit::text(screen, "kind") {
            "Address" => {
                screen["found"] = account(&cluster, &data).await?;
                screen["search"] = json!("here");
            }
            "Transaction" => screen["found"] = transaction(&cluster, &data).await?,
            "Token" => {
                // Fresh numbers; the token itself was found before.
                let fresh = tokens(kit::text(&screen["token"], "symbol")).await?.into_iter().find(|token| token["address"] == screen["token"]["address"]);
                if let Some(fresh) = fresh {
                    screen["token"] = fresh;
                }
            }
            _ if screen["appending"] == true => {
                // All transactions are here already; only more of them are drawn.
                let shown = screen["shown"].as_u64().unwrap_or(kit::ROWS as u64) + kit::ROWS as u64;
                screen["shown"] = json!(shown);
                screen["more"] = json!(kit::array(&screen["found"]["transactions"]).len() as u64 > shown);
            }
            _ => {
                let query = kit::text(screen, "query").trim().replace('"', "");
                screen["query"] = json!(query);
                screen["tokens"] = json!([]);
                screen["more"] = json!(false);
                if let Some(kind) = direct(&query) {
                    // The answer opens in the place of the search, as soon as the text is complete.
                    remember(ctx, payload, screen, kind, &query).await?;
                    screen["direct"] = json!(kind);
                    screen["data"] = json!(query);
                    screen["found"] = if kind == "Address" { account(&cluster, &query).await? } else { transaction(&cluster, &query).await? };
                    screen["more"] = json!(kit::array(&screen["found"]["transactions"]).len() > kit::ROWS);
                    return Ok(());
                }
                screen["direct"] = Value::Null;
                if query.is_empty() {
                    let store = sdk::read_store(ctx, STORE).await?;
                    screen["searches"] = kit::array(&store["searches"]).iter().filter(|one| one["cluster"] == cluster).cloned().collect();
                } else if cluster == "mainnet-beta" && query.parse::<u64>().is_err() {
                    screen["tokens"] = json!(tokens(&query).await?);
                }
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let direct = kit::text(screen, "direct");
        match if direct.is_empty() { kit::text(screen, "kind") } else { direct } {
            kind @ ("Address" | "Transaction") => {
                // The search field may still hold the address, whose text must not filter the rows.
                let mut found = screen.clone();
                if !direct.is_empty() {
                    found["query"] = json!("");
                }
                let mut page = if kind == "Address" { Self::account_page(&found, view) } else { Self::transaction_page(&found, view) };
                if !direct.is_empty() {
                    let mut props = kit::props(screen, "Search by address, transaction signature, slot or token", screen["more"] == true);
                    props["isShowingDetail"] = json!(true);
                    page["props"] = props;
                }
                (if kind == "Address" { "Account" } else { "Transaction" }.into(), page)
            }
            "Token" => (kit::text(&screen["token"], "name").into(), Self::token_page(screen, view)),
            _ => ("Solana Explorer".into(), Self::home_page(screen, view)),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let open = |token: &Value| json!({"kind": "Token", "token": token, "cluster": screen["cluster"], "explorer": screen["explorer"]});
        match verb {
            "token" => {
                remember(ctx, payload, screen, "Token", kit::text(&data, "symbol")).await?;
                Ok(After::Push(open(&data)))
            }
            "again" => {
                let symbol = data.as_str().unwrap_or_default();
                let found = tokens(symbol).await?;
                let token = found.iter().find(|token| kit::text(token, "symbol") == symbol);
                token.map(|token| After::Push(open(token))).ok_or_else(|| Fault::titled("Token Not Found", format!("There is no token {symbol} any more.")))
            }
            "block" => {
                let slot = data.as_str().unwrap_or_default();
                remember(ctx, payload, screen, "Block", slot).await?;
                ui::open_url(ctx, &link(screen, "Block", slot)).await?;
                Ok(After::Stay)
            }
            "forget" => {
                let cluster = screen["cluster"].clone();
                let left = kit::change(ctx, STORE, "searches", move |old| kit::array(&old).iter().filter(|one| **one != data).cloned().collect()).await?;
                screen["searches"] = kit::array(&left).iter().filter(|one| one["cluster"] == cluster).cloned().collect();
                Ok(After::Said("Search forgotten".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Solana, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "DezXAZ8z7PnrnRJjz3wXBoRgixCa6xjnB7YaB1pPB263";

    #[test]
    fn a_text_says_what_it_is() {
        assert_eq!((direct(ADDRESS), direct(&"5".repeat(88))), (Some("Address"), Some("Transaction")));
        for other in ["", "bonk", "123", &"0".repeat(44), &"й".repeat(22), &"5".repeat(87)] {
            assert_eq!(direct(other), None, "{other}");
        }
        assert_eq!(shortened("Address", ADDRESS), "DezXAZ8z...B1pPB263");
        assert_eq!((shortened("Address", "й"), shortened("Token", ADDRESS)), ("й".into(), ADDRESS.into()));
    }

    #[test]
    fn every_explorer_has_its_own_words() {
        let page = |name: &str, kind: &str| link(&json!({"cluster": "devnet", "explorer": explorer(&json!({"preferences": {"explorer": name}}))}), kind, "x/y");
        assert_eq!(page("SOLSCAN", "Token"), "https://solscan.io/token/x%2Fy?cluster=devnet");
        assert_eq!(page("SOLANA_BEACH", "Transaction"), "https://solanabeach.io/transaction/x%2Fy?cluster=devnet");
        assert_eq!(page("SOLANA_FM", "Token"), "https://solana.fm/address/x%2Fy?cluster=devnet");
        assert_eq!(page("SOLANA_EXPLORER", "Block"), "https://explorer.solana.com/block/x%2Fy?cluster=devnet");
        assert_eq!(page("", "Address"), "https://solscan.io/address/x%2Fy?cluster=devnet");
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!([compact(999.5), compact(-1200.0), compact(3.45e6), compact(7e12)], ["999.5", "-1.2k", "3.5M", "7000.0B"]);
        assert_eq!((sol(&json!(1_500_000_000_u64)), sol(&Value::Null)), ("1.5 SOL".into(), "0 SOL".into()));
        assert_eq!((arrow(-0.5, " SOL"), arrow(0.0, "")), ("▼ -0.5 SOL".into(), "● 0".into()));
    }

    #[test]
    fn a_transaction_is_read_with_its_changes() {
        let balance = |index: u64, mint: &str, amount: &str| json!({"accountIndex": index, "mint": mint, "uiTokenAmount": {"uiAmountString": amount}});
        let found = read_transaction(&json!({
            "slot": 5, "blockTime": 1700000000, "version": "legacy",
            "transaction": {"message": {"recentBlockhash": "h", "accountKeys": [{"pubkey": "A", "signer": true, "writable": true}, {"pubkey": "B"}]}},
            "meta": {"err": {"InstructionError": [0, "Custom"]}, "fee": 5000, "preBalances": [100, 5], "postBalances": [40], "preTokenBalances": [balance(1, "m", "1"), balance(0, "m", "4")], "postTokenBalances": [balance(0, "m", "2.5"), balance(9, "m", "x")]},
        }))
        .unwrap();
        assert_eq!((&found["accounts"][0]["change"], &found["accounts"][1]["change"]), (&json!(-60), &json!(-5)));
        assert_eq!(found["balances"][0], json!({"address": "A", "before": 4.0, "after": "2.5", "change": -1.5}));
        assert_eq!((&found["balances"][1]["address"], found["error"].as_str()), (&Value::Null, Some("{\"InstructionError\":[0,\"Custom\"]}")));
        assert_eq!(read_transaction(&json!({"meta": null})), None);
    }
}
