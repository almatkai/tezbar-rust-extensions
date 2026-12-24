//! Wise Quotes: what a transfer from US dollars costs with Wise, and the rate in the menu bar.
use crate::{
    kit::{self, num, pref, text, Act, After, App, Fault, Meta, View},
    tray::{self, Menu, Source},
};
use chrono::Utc;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://wise.com/gateway/v3/quotes";
const TRANSFER: &str = "https://wise.com/send#/enterpayment";
/// Target currency of the menu and its last rate.
const RATE: &str = "rate";
const MINUTES: i64 = 30;

struct Quotes;
pub struct RateMenu;

fn currency(raw: &str) -> Result<String, Fault> {
    let code = raw.trim().to_uppercase();
    if code.is_empty() {
        return Err(Fault::setup("Set the default target currency in the extension settings, for example EUR.", None));
    }
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Fault::setup("The target currency must be a code of three letters, for example EUR.", None));
    }
    Ok(code)
}

/// The amount to send: the argument, else the setting, else one dollar.
fn sending(argument: &str, setting: &str) -> Result<f64, Fault> {
    let raw = [argument, setting].into_iter().find(|raw| !raw.trim().is_empty()).unwrap_or("1");
    kit::amount(raw).and_then(|a| a.parse().ok()).ok_or_else(|| "Enter an amount above zero, for example 250 or 99.50.".into())
}

async fn quote(amount: f64, target: &str) -> Result<Value, Fault> {
    let order = json!({"preferredPayIn": "DIRECT_DEBIT", "sourceCurrency": "USD", "targetCurrency": target, "sourceAmount": amount});
    let reply = web::Request::post(API, order).send().await?;
    if reply.status == 400 || reply.status == 422 {
        let error = reply.json().unwrap_or_default()["errors"][0].clone();
        return Err(match text(&error, "code") {
            "CurrencyCode" => Fault::setup(&format!("Wise does not know the currency {target}. Use a code such as EUR or MXN."), None),
            _ => kit::first([kit::show(&error["message"]), "Wise did not accept this amount or currency".into()]).into(),
        });
    }
    shape(&reply.success()?.json()?).map_err(Fault::from)
}

fn shape(body: &Value) -> Result<Value, String> {
    let rate = num(&body["rate"]).filter(|r| *r > 0.0).ok_or("Wise sent no exchange rate. Try again later.")?;
    let option = |option: &Value| {
        let price = &option["price"];
        let fees: Vec<Value> = kit::array(&price["items"]).iter().map(|item| json!([item["type"], num(&item["value"]["amount"])])).collect();
        json!({"way": kit::show(&option["payIn"]), "gets": num(&option["targetAmount"]), "fees": fees, "total": num(&price["total"]["value"]["amount"]),
            "arrives": kit::show(&option["formattedEstimatedDelivery"]), "off": option["disabled"] == true, "reason": kit::show(&option["disabledReason"]["message"])})
    };
    let options: Vec<Value> = kit::array(&body["paymentOptions"]).iter().map(option).collect();
    Ok(json!({"rate": rate, "sent": num(&body["sourceAmount"]), "options": options}))
}

/// `INTERNATIONAL_CREDIT` as `International credit`.
fn way(code: &str) -> String {
    let words = code.replace('_', " ").to_lowercase();
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

fn fee(kind: &str) -> &'static str {
    match kind {
        "PAYIN" => "Payment Fee",
        "TRANSFERWISE" => "Wise Fee",
        "DISCOUNT" => "Discount",
        _ => "Other Fee",
    }
}

impl App for Quotes {
    fn home(&self, _command: &str, payload: &Value) -> Value {
        let arguments = &payload["argumentValues"];
        json!({"amount": pref(arguments, "amount"), "target": pref(arguments, "targetCurrency")})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let target = currency(kit::first([text(screen, "target").into(), pref(prefs, "defaultTargetCurrency").into()]).as_str())?;
        let amount = sending(text(screen, "amount"), pref(prefs, "defaultAmount"))?;
        screen["quote"] = quote(amount, &target).await?;
        screen["to"] = json!(target);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let (quote, to) = (&screen["quote"], text(screen, "to"));
        let options = kit::array(&quote["options"]);
        let best = options.iter().find(|o| o["off"] != true && num(&o["gets"]).is_some());
        let money = |value: &Value, code: &str| num(value).map_or_else(|| "-".into(), |v| kit::cash(v, code));
        let bold = |shown: String| format!("**{}**", ui::escape_markdown(&shown));
        let rate = kit::fine(num(&quote["rate"]).unwrap_or(0.0));
        let mut markdown = format!("# Transfer with Wise\n\nYou send {}\n\n", bold(money(&quote["sent"], "USD")));
        let mut facts = vec![];
        let mut actions = vec![view.action("Start Transfer in Browser", "open", TRANSFER)];
        if let Some(best) = best {
            markdown += &format!("They get {}\n\n", bold(money(&best["gets"], to)));
            for item in kit::array(&best["fees"]) {
                facts.push(Meta::Label(fee(item[0].as_str().unwrap_or_default()), money(&item[1], "USD")));
            }
            facts.push(Meta::Label("Total Fees", money(&best["total"], "USD")));
            facts.push(Meta::Label("Paid By", way(text(best, "way"))));
            facts.push(Meta::Label("Arrives", text(best, "arrives").into()));
            facts.push(Meta::Rule);
            let gets = num(&best["gets"]).unwrap_or(0.0);
            actions.push(kit::copy(view, "Copy Target Amount", &format!("{gets:.2}"), "Amount copied"));
        } else {
            let reason = options.iter().map(|o| text(o, "reason")).find(|r| !r.is_empty()).unwrap_or("Try another amount or currency.");
            markdown += &format!("**No way to pay is available.** {}\n\n", ui::escape_markdown(reason));
        }
        facts.push(Meta::Label("Rate", format!("1 USD = {rate} {to}")));
        let others: Vec<&Value> = options.iter().filter(|o| o["off"] != true && num(&o["gets"]).is_some()).collect();
        if others.len() > 1 {
            markdown += "## Ways to Pay\n\n| Paid by | Fees | They get | Arrives |\n| --- | --- | --- | --- |\n";
            for option in others.iter().take(30) {
                let cells = [way(text(option, "way")), money(&option["total"], "USD"), money(&option["gets"], to), text(option, "arrives").to_owned()];
                markdown += &format!("| {} |\n", cells.map(|c| ui::escape_markdown(&c)).join(" | "));
            }
        }
        actions.push(kit::refresh(view));
        actions.push(view.action("Open Settings", "settings", Value::Null));
        (format!("USD to {to}"), kit::detail(&markdown, &facts, actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, _act: Act<'_>, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

/// Fetches the rate for the menu and keeps it. A failure leaves the last rate in place.
async fn renew(ctx: &ExtensionContext, target: &str) -> Result<Value, String> {
    let quote = quote(1.0, target).await.map_err(|fault| fault.message)?;
    let (rate, wanted) = (quote["rate"].clone(), target.to_owned());
    sdk::update_store(ctx, RATE, move |store| {
        // The currency can have changed while the request was on its way.
        if store["target"] == *wanted {
            store["rate"] = rate;
            store["at"] = json!(Utc::now().timestamp());
        }
        Ok(())
    })
    .await
}

impl Source for RateMenu {
    const KEY: &'static str = "current-rate";
    const EVERY: Duration = if cfg!(feature = "fixture-network") { Duration::from_millis(400) } else { Duration::from_secs(MINUTES as u64 * 60) };
    const REFRESH: &'static str = "Refresh Rate";
    const REMOVE: &'static str = "Remove This Item";

    async fn build(ctx: &ExtensionContext, fresh: bool) -> Menu {
        let mut store = sdk::read_store(ctx, RATE).await.unwrap_or_default();
        let target = kit::show(&store["target"]);
        let age = Utc::now().timestamp() - store["at"].as_i64().unwrap_or(0);
        let mut failed = None;
        if fresh || num(&store["rate"]).is_none() || !(0..MINUTES * 60).contains(&age) {
            match renew(ctx, &target).await {
                Ok(new) => store = new,
                Err(error) => failed = Some(error),
            }
        }
        let mut menu = Menu { title: "Wise".into(), ..Menu::default() };
        if let Some(rate) = num(&store["rate"]) {
            // Two decimals are not enough where one dollar buys little.
            let shown = if rate >= 1.0 { kit::grouped(rate, 2) } else { kit::fine(rate) };
            menu.title = format!("1 USD = {shown} {target}");
            menu.label(&menu.title.clone());
        }
        if let Some(reason) = &failed {
            menu.label(&format!("Not updated: {reason}"));
        }
        menu.tooltip = format!("Wise rate: {}", failed.filter(|_| menu.title == "Wise").unwrap_or_else(|| menu.title.clone()));
        menu.separator();
        menu.command("Get Wise Quote", "get-wise-quote");
        menu
    }

    async fn clicked(_ctx: &ExtensionContext, _data: &Value) -> Result<(), String> {
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != RateMenu::KEY {
        return kit::serve(&Quotes, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    // The menu refreshes itself without the settings, so the currency is kept with the rate.
    let target = currency(pref(&payload["preferences"], "defaultTargetCurrency")).map_err(|fault| fault.message)?;
    sdk::update_store(ctx, RATE, move |store| {
        if store["target"] != *target {
            *store = json!({"target": target});
        }
        Ok(())
    })
    .await?;
    tray::enable::<RateMenu>(ctx).await?;
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&format!("The Wise rate is now in the {place}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_argument_comes_before_the_setting() {
        assert_eq!((sending("1,250.50", "7").unwrap(), sending(" ", "7").unwrap(), sending("", "").unwrap()), (1250.5, 7.0, 1.0));
        for bad in ["abc", "0", "-5", "💰"] {
            assert!(sending(bad, "7").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_currency_is_three_letters() {
        assert_eq!(currency(" mxn ").unwrap(), "MXN");
        for bad in ["", "peso", "тнг", "M1N"] {
            assert!(currency(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn a_quote_needs_a_rate() {
        assert!(shape(&json!({})).is_err() && shape(&json!({"rate": 0})).is_err() && shape(&json!([])).is_err());
        assert_eq!(kit::array(&shape(&json!({"rate": 1.5})).unwrap()["options"]).len(), 0);
        assert_eq!((way("INTERNATIONAL_CREDIT"), way("")), ("International credit".into(), String::new()));
    }
}
