//! NEAR Rewards: balances, staking and lockup of a NEAR account, read from public nodes.
//! Token amounts are whole numbers of the smallest unit all the way to the screen.
use crate::kit::{self, ACT, RUN};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const TITLE: &str = "Near Rewards";
const NODES: [&str; 2] = ["https://free.rpc.fastnear.com", "https://rpc.mainnet.near.org"];
const PRICE: &str = "https://api.binance.com/api/v3/ticker/price?symbol=NEARUSDT";
/// Symbol, name, contract. Both count in millionths.
const TOKENS: [(&str, &str, &str); 2] = [
    ("USDT", "Tether USD", "usdt.tether-token.near"),
    ("USDC", "USD Coin", "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1"),
];
const NEAR_DECIMALS: u32 = 24;
const PRICE_DECIMALS: u32 = 8;
const MOST_SAVED: usize = 10;
/// The code hash of an account without a contract.
const NO_CODE: &str = "11111111111111111111111111111111";
/// The command may run for a minute; this leaves time to say what went wrong.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(50);

/// Why a node gave no result: it said something about the account, or it did not work.
#[derive(Debug, PartialEq)]
enum Fault {
    Refused(String),
    Down(String),
}

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Down(reason) => reason,
            Fault::Refused(name) if name == "UNKNOWN_ACCOUNT" => "This account does not exist on NEAR".into(),
            Fault::Refused(_) => "NEAR could not answer this question about the account".into(),
        }
    }
}

/// The answer of one node. Trouble of the node itself is `Down`, so another one gets asked.
fn answer(reply: &Value) -> Result<Value, Fault> {
    let result = &reply["result"];
    if result["error"].is_string() {
        return Err(Fault::Refused("CONTRACT_EXECUTION_ERROR".into()));
    }
    if !result.is_null() {
        return Ok(result.clone());
    }
    let name = ui::text(&reply["error"]["cause"], "name");
    if matches!(name, "UNKNOWN_ACCOUNT" | "INVALID_ACCOUNT" | "NO_CONTRACT_CODE" | "CONTRACT_EXECUTION_ERROR") {
        return Err(Fault::Refused(name.into()));
    }
    Err(Fault::Down("The NEAR nodes have a problem. Try again later.".into()))
}

async fn rpc(method: &str, params: Value) -> Result<Value, Fault> {
    let question = json!({"jsonrpc": "2.0", "id": "tezbar", "method": method, "params": params});
    let mut last = Fault::Down(String::new());
    for node in NODES {
        last = match web::Request::post(node, question.clone()).timeout(10).send().await {
            Err(reason) => Fault::Down(reason),
            Ok(reply) => match answer(&reply.json().unwrap_or_default()) {
                Err(fault @ Fault::Down(_)) => fault,
                known => return known,
            },
        };
    }
    Err(last)
}

/// Now, or as it was at an older block.
fn at(block: Option<u64>) -> (&'static str, Value) {
    block.map_or(("finality", json!("final")), |height| ("block_id", json!(height)))
}

async fn view_account(account: &str, block: Option<u64>) -> Result<Value, Fault> {
    let mut params = json!({"request_type": "view_account", "account_id": account});
    let (name, value) = at(block);
    params[name] = value;
    rpc("query", params).await
}

/// Reads a contract. Nothing is signed or changed by this.
async fn ask(contract: &str, method: &str, arguments: Value, block: Option<u64>) -> Result<Value, Fault> {
    let mut params = json!({
        "request_type": "call_function",
        "account_id": contract,
        "method_name": method,
        "args_base64": STANDARD.encode(arguments.to_string()),
    });
    let (name, value) = at(block);
    params[name] = value;
    let reply = rpc("query", params).await?;
    let bytes: Option<Vec<u8>> =
        kit::list(&reply["result"]).iter().map(|b| b.as_u64().and_then(|b| u8::try_from(b).ok())).collect();
    bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| Fault::Down("A NEAR contract gave an answer that cannot be read".into()))
}

/// A token amount, which contracts send as text because it does not fit ordinary numbers.
fn units(value: &Value) -> Result<u128, Fault> {
    let digits = value.as_str().filter(|text| text.bytes().all(|b| b.is_ascii_digit()));
    digits
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| Fault::Down("NEAR sent an amount that cannot be read".into()))
}

/// `1.791` with 8 decimals becomes 179100000. More decimals than that are cut off.
fn scaled(text: &str, decimals: u32) -> Option<u128> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || !(whole.len() + fraction.len() <= 60 && (whole.bytes().chain(fraction.bytes())).all(|b| b.is_ascii_digit())) {
        return None;
    }
    let width = decimals as usize;
    let fraction = &fraction[..fraction.len().min(width)];
    format!("{whole}{fraction:0<width$}").parse().ok()
}

/// An amount with two decimals, rounded half up: `1,234.57`.
fn amount(units: u128, decimals: u32) -> String {
    let step = 10_u128.pow(decimals.saturating_sub(2));
    let hundredths = units / step + u128::from(units % step >= step.div_ceil(2));
    if hundredths == 0 && units > 0 {
        return "<0.01".into();
    }
    format!("{}.{:02}", kit::group(&(hundredths / 100).to_string(), ','), hundredths % 100)
}

fn near(yocto: u128) -> String {
    format!("{} NEAR", amount(yocto, NEAR_DECIMALS))
}

/// The value in dollars. The first division drops far less than a cent and leaves room to multiply.
fn dollars(yocto: u128, price: Option<u128>) -> String {
    let drop = 10_u128.pow(12);
    match price.and_then(|price| (yocto / drop).checked_mul(price)) {
        Some(value) => format!("≈ ${}", amount(value, NEAR_DECIMALS - 12 + PRICE_DECIMALS)),
        None => "Price not available".into(),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Position {
    native: u128,
    liquid: u128,
    staked: u128,
    unstaked: u128,
    locked: u128,
    can_withdraw: bool,
}

impl Position {
    /// What the account has beyond the locked amount. For an account that stakes directly this
    /// is simply everything in the pool.
    fn earned(&self) -> u128 {
        let own = if self.locked > 0 { self.native } else { 0 };
        self.staked.saturating_add(self.unstaked).saturating_add(own).saturating_sub(self.locked)
    }
}

struct Account<'a> {
    id: &'a str,
    pool: Option<String>,
    lockup: bool,
}

impl<'a> Account<'a> {
    /// Finds out whether this is a lockup contract, which also knows its staking pool.
    async fn find(id: &'a str, pool: &str) -> Result<Self, Fault> {
        let given = Some(pool.to_owned()).filter(|pool| !pool.is_empty());
        let account = view_account(id, None).await?;
        if ui::text(&account, "code_hash") == NO_CODE {
            return Ok(Self { id, pool: given, lockup: false });
        }
        match ask(id, "get_staking_pool_account_id", json!({}), None).await {
            Ok(found) => {
                let found = found.as_str().filter(|pool| is_account(pool)).map(str::to_owned);
                Ok(Self { id, pool: given.or(found), lockup: true })
            }
            Err(Fault::Refused(_)) => Ok(Self { id, pool: given, lockup: false }),
            Err(down) => Err(down),
        }
    }

    async fn position(&self, block: Option<u64>) -> Result<Position, Fault> {
        let staked = async {
            match &self.pool {
                Some(pool) => ask(pool, "get_account", json!({"account_id": self.id}), block).await.map(Some),
                None => Ok(None),
            }
        };
        let lockup = async {
            if !self.lockup {
                return Ok((0, 0));
            }
            let (locked, liquid) = tokio::join!(
                ask(self.id, "get_locked_amount", json!({}), block),
                ask(self.id, "get_liquid_owners_balance", json!({}), block),
            );
            Ok((units(&locked?)?, units(&liquid?)?))
        };
        let (account, staked, lockup) = tokio::join!(view_account(self.id, block), staked, lockup);
        let (locked, liquid) = lockup?;
        let mut position = Position { native: units(&account?["amount"])?, locked, liquid, ..Position::default() };
        if let Some(pool) = staked? {
            position.staked = units(&pool["staked_balance"])?;
            position.unstaked = units(&pool["unstaked_balance"])?;
            position.can_withdraw = pool["can_withdraw"] == true;
        }
        Ok(position)
    }

    /// The change since the last blocks of the epoch before. A block can be missing, so a few
    /// neighbours get tried.
    async fn change(&self, now: &Position, epoch_start: u64) -> Option<i128> {
        self.pool.as_ref()?;
        for back in 6..=8 {
            if let Ok(before) = self.position(Some(epoch_start.checked_sub(back)?)).await {
                let (now, before) = (i128::try_from(now.earned()).ok()?, i128::try_from(before.earned()).ok()?);
                return now.checked_sub(before);
            }
        }
        None
    }
}

struct Epoch {
    start: u64,
    height: u64,
    length: u64,
}

impl Epoch {
    async fn now() -> Option<Self> {
        let last = json!({"finality": "final"});
        let (block, validators, config) = tokio::join!(
            rpc("block", last.clone()),
            rpc("validators", json!([null])),
            rpc("EXPERIMENTAL_protocol_config", last),
        );
        Some(Self {
            start: validators.ok()?["epoch_start_height"].as_u64()?,
            height: block.ok()?["header"]["height"].as_u64()?,
            length: config.ok()?["epoch_length"].as_u64().filter(|length| *length > 0)?,
        })
    }

    fn rows(&self) -> Vec<Value> {
        let number = |n: u64| kit::group(&n.to_string(), ',');
        let done = self.height.saturating_sub(self.start);
        let percent = (u128::from(done) * 100 / u128::from(self.length)).min(100) as usize;
        let bar = format!("{}{}", "█".repeat(percent / 10), "░".repeat(10 - percent / 10));
        vec![
            row("Current Block", &number(self.height), ""),
            row("Epoch Start", &number(self.start), ""),
            row(
                "Epoch Progress",
                &format!("{percent}% {bar}"),
                &format!("{} of {} blocks", number(done), number(self.length)),
            ),
        ]
    }
}

fn row(title: &str, text: &str, note: &str) -> Value {
    json!({"title": title, "text": text, "note": note})
}

async fn price() -> Option<u128> {
    let reply = web::Request::get(PRICE).json().await.ok()?;
    scaled(ui::text(&reply, "price"), PRICE_DECIMALS).filter(|price| *price > 0)
}

async fn tokens(account: &str) -> Vec<Value> {
    let question = json!({"account_id": account});
    let (first, second) = tokio::join!(
        ask(TOKENS[0].2, "ft_balance_of", question.clone(), None),
        ask(TOKENS[1].2, "ft_balance_of", question, None),
    );
    TOKENS
        .iter()
        .zip([first, second])
        .filter_map(|((symbol, name, _), balance)| match balance.and_then(|value| units(&value)) {
            Ok(0) => None,
            Ok(balance) => Some(row(symbol, &format!("{} {symbol}", amount(balance, 6)), name)),
            Err(_) => Some(row(symbol, "Not available", name)),
        })
        .collect()
}

fn signed(yocto: i128) -> String {
    let sign = match yocto {
        0 => "",
        n if n > 0 => "+",
        _ => "-",
    };
    format!("{sign}{}", near(yocto.unsigned_abs()))
}

/// Sections of rows, ready for the screen.
fn describe(account: &Account<'_>, position: &Position, change: Option<i128>, price: Option<u128>) -> Vec<Value> {
    let money = |title: &str, yocto: u128| row(title, &near(yocto), &dollars(yocto, price));
    let mut balance = vec![money("Native Balance", position.native)];
    if account.lockup {
        balance.push(money("Liquid Balance", position.liquid));
    }
    let mut sections = vec![json!({"title": "Balance", "rows": balance})];
    if let Some(pool) = &account.pool {
        let mut staking = vec![
            money("Staked Balance", position.staked),
            money("Unstaked Balance", position.unstaked),
            row("Pool Account", pool, ""),
        ];
        if position.unstaked > 0 {
            staking.push(row("Can Withdraw", if position.can_withdraw { "Yes" } else { "Not yet" }, ""));
        }
        sections.push(json!({"title": "Staking", "rows": staking}));
        // A pool does not say how much of a direct stake was paid in, only a lockup has a base.
        let (total, epoch) = if account.lockup {
            ("Total Rewards", "This Epoch Reward")
        } else {
            ("Total in Pool", "Change This Epoch")
        };
        let change = match change {
            Some(yocto) => row(epoch, &signed(yocto), &dollars(yocto.unsigned_abs(), price)),
            None => row(epoch, "Not available", ""),
        };
        sections.push(json!({"title": "Rewards", "rows": [money(total, position.earned()), change]}));
    }
    if position.locked > 0 {
        sections.push(json!({"title": "Lockup", "rows": [money("Locked Amount", position.locked)]}));
    }
    sections
}

async fn report(id: &str, pool: &str) -> Result<Vec<Value>, String> {
    let account = Account::find(id, pool).await?;
    let (position, epoch, price, tokens) =
        tokio::join!(account.position(None), Epoch::now(), price(), tokens(id));
    let position = position.map_err(|fault| match fault {
        Fault::Refused(_) if account.pool.is_some() => "The staking pool did not accept this account".to_owned(),
        fault => fault.into(),
    })?;
    let change = match &epoch {
        Some(epoch) => account.change(&position, epoch.start).await,
        None => None,
    };
    let mut sections = describe(&account, &position, change, price);
    if !tokens.is_empty() {
        sections.insert(1, json!({"title": "Tokens", "rows": tokens}));
    }
    let epoch = epoch.map_or_else(|| vec![row("Current Epoch", "Not available", "")], |epoch| epoch.rows());
    sections.push(json!({"title": "Epoch", "rows": epoch}));
    let market = match price {
        Some(price) => {
            let digits = 10_u128.pow(PRICE_DECIMALS);
            row("NEAR Price", &format!("${}.{:04}", price / digits, price % digits / 10_000), "Binance")
        }
        None => row("NEAR Price", "Not available", "Binance"),
    };
    sections.push(json!({"title": "Market", "rows": [market]}));
    Ok(sections)
}

fn is_account(id: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-');
    (2..=64).contains(&id.len()) && id.bytes().all(plain)
}

fn split(saved: &str) -> (&str, &str) {
    saved.split_once('|').unwrap_or((saved, ""))
}

fn form(state: &mut Value, error: (&str, &str)) -> Value {
    state["report"] = Value::Null;
    let mut view = View::default();
    let mut fields = vec![];
    let current = format!("{}|{}", ui::text(state, "account"), ui::text(state, "pool"));
    let saved: Vec<&str> = kit::list(&state["saved"]).iter().filter_map(Value::as_str).collect();
    if !saved.is_empty() {
        let mut options = vec![kit::option("", "Enter a new account")];
        options.extend(saved.iter().map(|entry| match split(entry) {
            (account, "") => kit::option(entry, account),
            (account, pool) => kit::option(entry, &format!("{account} (Pool: {pool})")),
        }));
        let picked = saved.iter().find(|entry| **entry == current.trim_end_matches('|')).copied().unwrap_or_default();
        let id = kit::fixed(&mut view, "saved", "pick", Value::Null);
        let props = json!({"id": "savedAccount", "title": "Saved Accounts", "value": picked, "actionId": id});
        fields.push(ui::node("Form.Dropdown", props, options));
    }
    for (id, title, hint, key) in [
        ("accountId", "NEAR Account ID", "example.near", "account"),
        ("stakingPool", "Staking Pool (Optional)", "example.poolv1.near", "pool"),
    ] {
        let props = json!({"id": id, "title": title, "placeholder": hint, "value": state[key]});
        let error = (error.0 == id).then_some(error.1);
        fields.push(ui::node("Form.TextField", kit::with_error(props, error), vec![]));
    }
    let about = "Shows balances, staking, rewards and the current epoch. \
                 Lockup accounts know their staking pool; for others, enter it to see the stake.";
    fields.push(ui::node("Form.Description", json!({"text": about}), vec![]));
    let submit = view.submit("Check Rewards & Balance", "check", Value::Null);
    kit::finish(view, state, TITLE, ui::node("Form", json!({"actionIds": [submit]}), fields))
}

fn show(state: &mut Value) -> Value {
    let account = ui::text(state, "account").to_owned();
    let mut view = View::default();
    let shared = [
        view.action("Copy Account ID", "copy", account.as_str()),
        view.action("Save Account", "save", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut sections = vec![];
    for section in kit::list(&state["report"]) {
        let rows = kit::list(&section["rows"]).iter().map(|row| {
            let (title, text) = (ui::text(row, "title"), ui::text(row, "text"));
            let mut actions = vec![view.action(&format!("Copy {title}"), "copy", text)];
            actions.extend_from_slice(&shared);
            ui::list_item(title, title, text, Some(ui::text(row, "note")), actions)
        });
        sections.push(ui::section(ui::text(section, "title"), rows.collect()));
    }
    let back = view.callback("back", Value::Null);
    let props = json!({"searchBarPlaceholder": "Search account data", "backActionId": back});
    kit::finish(view, state, &account, ui::node("List", props, sections))
}

/// Loads the account in the form. A problem keeps the form, with everything typed in it.
async fn check(state: &mut Value) -> Value {
    let (account, pool) = (ui::text(state, "account").to_owned(), ui::text(state, "pool").to_owned());
    let rule = "Use 2 to 64 small letters, digits, dots, hyphens and underscores";
    if !is_account(&account) {
        return form(state, ("accountId", rule));
    }
    if !pool.is_empty() && !is_account(&pool) {
        return form(state, ("stakingPool", rule));
    }
    let loaded = tokio::time::timeout(PATIENCE, report(&account, &pool)).await;
    match loaded.unwrap_or_else(|_| Err("The NEAR nodes are too slow now. Try again later.".into())) {
        Ok(sections) => {
            state["report"] = json!(sections);
            show(state)
        }
        Err(reason) if state["report"].is_array() => kit::noticed(show(state), &reason, false),
        Err(reason) => kit::noticed(form(state, ("", "")), &reason, false),
    }
}

async fn save(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (account, pool) = (ui::text(state, "account"), ui::text(state, "pool"));
    let entry = if pool.is_empty() { account.to_owned() } else { format!("{account}|{pool}") };
    sdk::update_store(ctx, "accounts", move |store: &mut Value| -> Result<(), String> {
        let mut saved = kit::list(&store["saved"]).to_vec();
        saved.retain(|known| *known != entry);
        saved.insert(0, json!(entry));
        saved.truncate(MOST_SAVED);
        *store = json!({"saved": saved});
        Ok(())
    })
    .await?;
    state["saved"] = saved(ctx).await?;
    Ok(kit::noticed(show(state), "Account saved", true))
}

async fn saved(ctx: &ExtensionContext) -> Result<Value, String> {
    let store = sdk::read_store(ctx, "accounts").await?;
    let good = |entry: &&Value| {
        let (account, pool) = split(entry.as_str().unwrap_or_default());
        is_account(account) && (pool.is_empty() || is_account(pool))
    };
    Ok(kit::list(&store["saved"]).iter().filter(good).take(MOST_SAVED).cloned().collect())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"account": "", "pool": "", "saved": saved(ctx).await?});
            Ok(form(state, ("", "")))
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
                "save" => save(ctx, state).await,
                "refresh" => Ok(check(state).await),
                "check" => {
                    for (id, key) in [("accountId", "account"), ("stakingPool", "pool")] {
                        state[key] = json!(ui::bounded(kit::field(payload, id).trim(), 200));
                    }
                    Ok(check(state).await)
                }
                "pick" => {
                    let (account, pool) = split(kit::field(payload, "value"));
                    (state["account"], state["pool"]) = (json!(account), json!(pool));
                    Ok(form(state, ("", "")))
                }
                "back" => Ok(form(state, ("", ""))),
                _ if state["report"].is_array() => Ok(show(state)),
                _ => Ok(form(state, ("", ""))),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEAR: u128 = 10_u128.pow(24);

    #[test]
    fn amounts_keep_every_digit_until_the_end() {
        assert_eq!(near(1_234_567 * NEAR + NEAR / 2), "1,234,567.50 NEAR");
        // One unit below and at the half of a hundredth.
        assert_eq!(near(5 * 10_u128.pow(21) - 1), "<0.01 NEAR");
        assert_eq!(near(5 * 10_u128.pow(21)), "0.01 NEAR");
        assert_eq!(near(0), "0.00 NEAR");
        assert_eq!(amount(1_500_000, 6), "1.50");
        amount(u128::MAX, 24);
    }

    #[test]
    fn dollars_are_exact() {
        let price = scaled("1.79100000", 8);
        assert_eq!(price, Some(179_100_000));
        assert_eq!(dollars(100 * NEAR, price), "≈ $179.10");
        // The whole supply at a high price still fits.
        assert_eq!(dollars(1_300_000_000 * NEAR, scaled("1000", 8)), "≈ $1,300,000,000,000.00");
        assert_eq!(dollars(NEAR, None), "Price not available");
        assert_eq!(dollars(u128::MAX, Some(u128::MAX)), "Price not available");
    }

    #[test]
    fn decimal_text_is_read_without_rounding() {
        assert_eq!(scaled("0.1", 8), Some(10_000_000));
        assert_eq!(scaled("2", 8), Some(200_000_000));
        assert_eq!(scaled("1.123456789", 8), Some(112_345_678));
        let long = "9".repeat(9000);
        for bad in ["", ".5", "-1", "1e5", "1.2.3", "٣", "1.é", &long] {
            assert_eq!(scaled(bad, 8), None, "{bad}");
        }
    }

    #[test]
    fn rewards_are_what_exceeds_the_locked_amount() {
        let lockup = Position { native: 40 * NEAR, staked: 1000 * NEAR, locked: 900 * NEAR, ..Position::default() };
        assert_eq!(lockup.earned(), 140 * NEAR);
        let direct = Position { native: 40 * NEAR, staked: 10 * NEAR, unstaked: NEAR, ..Position::default() };
        assert_eq!(direct.earned(), 11 * NEAR);
        assert_eq!(Position { locked: 5, ..Position::default() }.earned(), 0);
        assert_eq!(signed(-(NEAR as i128)), "-1.00 NEAR");
        assert_eq!(signed(NEAR as i128), "+1.00 NEAR");
        signed(i128::MIN);
    }

    #[test]
    fn node_answers_are_sorted_out() {
        assert_eq!(answer(&json!({"result": {"amount": "1"}})), Ok(json!({"amount": "1"})));
        let unknown = answer(&json!({"error": {"cause": {"name": "UNKNOWN_ACCOUNT"}}})).unwrap_err();
        assert!(String::from(unknown).contains("does not exist"));
        assert!(matches!(answer(&json!({"result": {"error": "MethodNotFound"}})), Err(Fault::Refused(_))));
        for broken in [json!(null), json!({"error": {"code": -32601}}), json!([]), json!("x")] {
            assert!(matches!(answer(&broken), Err(Fault::Down(_))), "{broken}");
        }
        assert!(units(&json!("340282366920938463463374607431768211456")).is_err());
        assert!(units(&json!("+1")).is_err() && units(&json!("")).is_err() && units(&json!(5)).is_err());
    }

    #[test]
    fn account_names_follow_the_rules() {
        for good in ["ab", "alice.near", "a-b_c.poolv1.near", &"a".repeat(64)] {
            assert!(is_account(good), "{good}");
        }
        for bad in ["", "a", "Alice.near", "a b", "a|b", "жж", &"a".repeat(65)] {
            assert!(!is_account(bad), "{bad}");
        }
    }

    #[test]
    fn progress_stays_inside_the_bar() {
        for (height, expected) in [(100, "0% ░░░░░░░░░░"), (150, "50% █████░░░░░"), (999, "100% ██████████"), (5, "0% ░")] {
            let rows = Epoch { start: 100, height, length: 100 }.rows();
            assert!(ui::text(&rows[2], "text").starts_with(expected), "{height}");
        }
    }
}
