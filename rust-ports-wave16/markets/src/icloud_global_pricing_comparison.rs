//! iCloud+ Global Pricing Comparison: one plan's price in every region, cheapest first.
use crate::kit::{self, num, text, Act, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.owo.nz/prices";
const SITE: &str = "https://icloud.owo.nz/";
const PLANS: [&str; 5] = ["50GB", "200GB", "2TB", "6TB", "12TB"];

struct Prices;

/// Two regional indicator letters, which most systems draw as a flag.
fn flag(code: &str) -> String {
    let letters: Vec<char> = code.bytes().filter(u8::is_ascii_uppercase).filter_map(|b| char::from_u32(0x1f1e6 + u32::from(b - b'A'))).collect();
    if letters.len() == 2 && code.len() == 2 { letters.into_iter().collect() } else { "\u{1f30d}".into() }
}

fn shape(body: &Value) -> Result<Vec<Value>, String> {
    let regions: Vec<Value> = kit::array(body)
        .iter()
        .filter(|r| !text(r, "Country").is_empty())
        .map(|r| {
            let mut plans = json!({});
            for plan in kit::array(&r["Plans"]) {
                if let (Some(name), Some(yuan)) = (PLANS.iter().find(|p| plan["Name"] == **p), num(&plan["PriceInCNY"]).filter(|y| *y > 0.0)) {
                    plans[*name] = json!({"price": kit::show(&plan["Price"]), "yuan": yuan});
                }
            }
            json!({"country": kit::show(&r["Country"]), "code": kit::show(&r["CountryISO"]), "currency": kit::show(&r["Currency"]), "at": kit::show(&r["UpdatedAt"]), "plans": plans})
        })
        .collect();
    if regions.is_empty() { Err("The price service sent no regions. Try again later.".into()) } else { Ok(regions) }
}

/// Regions that offer the plan, cheapest first, with their place. Equal prices share a place and
/// the next one follows directly.
fn ranked<'a>(regions: &'a [Value], plan: &str) -> Vec<(usize, &'a Value)> {
    let yuan = |region: &Value| num(&region["plans"][plan]["yuan"]);
    let mut sorted: Vec<(f64, &Value)> = regions.iter().filter_map(|r| Some((yuan(r)?, r))).collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut place, mut last) = (0, f64::NAN);
    sorted
        .into_iter()
        .map(|(price, region)| {
            if price != last {
                (place, last) = (place + 1, price);
            }
            (place, region)
        })
        .collect()
}

impl App for Prices {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"plan": PLANS[0]})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        screen["regions"] = json!(shape(&web::Request::get(API).timeout(20).json().await?)?);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let plan = text(screen, "plan");
        let regions = kit::array(&screen["regions"]);
        let site = view.action("Open in Browser", "open", SITE);
        let refresh = kit::refresh(view);
        let mut rows = vec![];
        for (place, region) in ranked(regions, plan) {
            let (country, code, currency) = (text(region, "country"), text(region, "code"), text(region, "currency"));
            let price = format!("{} {currency}", text(&region["plans"][plan], "price"));
            let yuan = kit::grouped(num(&region["plans"][plan]["yuan"]).unwrap_or(0.0), 2);
            let actions = vec![site.clone(), kit::copy(view, "Copy Price", &format!("{country}: {price} ({yuan} CNY)"), "Price copied"), refresh.clone()];
            let notes = vec![price, format!("{yuan} CNY"), format!("#{place}")];
            let keywords = vec![code.to_owned(), currency.to_owned()];
            rows.push(Row { id: code, title: country, icon: json!(flag(code)), notes, keywords, actions, ..Row::default() }.build());
        }
        let newest = regions.iter().map(|r| text(r, "at")).max().unwrap_or_default();
        let child = if rows.is_empty() {
            ui::empty("List.EmptyView", "No Prices", &format!("No region has a price for the {plan} plan"), &[refresh])
        } else {
            ui::section(&format!("{plan} per month, prices of {}", kit::day(newest)), rows)
        };
        let titles: Vec<String> = PLANS.iter().map(|p| format!("{p} Plan")).collect();
        let options = PLANS.iter().copied().zip(titles.iter().map(String::as_str));
        let accessory = view.dropdown("iCloud+ Plan", plan, "plan", options);
        ("iCloud+ Prices".into(), kit::list(vec![child], json!({"searchBarPlaceholder": "Search countries and currencies", "searchBarAccessory": accessory})))
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let plan = PLANS.iter().find(|p| act.values["value"] == **p).ok_or("Choose a plan from the list")?;
        screen["plan"] = json!(plan);
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Prices, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_prices_share_a_place() {
        let region = |name: &str, yuan: f64| json!({"Country": name, "Plans": [{"Name": "2TB", "Price": "1", "PriceInCNY": yuan}]});
        let regions = shape(&json!([region("C", 9.0), region("A", 5.0), region("B", 5.0), {"Country": "None", "Plans": []}, region("D", 10.0), 1])).unwrap();
        let found: Vec<(usize, &str)> = ranked(&regions, "2TB").into_iter().map(|(place, r)| (place, text(r, "country"))).collect();
        assert_eq!(found, [(1, "A"), (1, "B"), (2, "C"), (3, "D")]);
        assert!(ranked(&regions, "50GB").is_empty());
        assert!(shape(&json!({})).is_err() && shape(&json!([])).is_err());
    }

    #[test]
    fn a_flag_needs_two_letters() {
        assert_eq!(flag("KZ"), "\u{1f1f0}\u{1f1ff}");
        for bad in ["", "K", "KAZ", "кз", "k1"] {
            assert_eq!(flag(bad), "\u{1f30d}", "{bad}");
        }
    }
}
