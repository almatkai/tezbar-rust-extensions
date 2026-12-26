//! Mempool: the Bitcoin fees that mempool.space recommends at the moment.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const FEES: &str = "https://mempool.space/api/v1/fees/recommended";
const SITE: &str = "https://mempool.space";
const LEVELS: [(&str, &str); 5] = [
    ("fastestFee", "High Priority"),
    ("halfHourFee", "Medium Priority"),
    ("hourFee", "Low Priority"),
    ("economyFee", "No Priority"),
    ("minimumFee", "Minimum Fee"),
];

struct Mempool;

impl App for Mempool {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let fees = kit::judge(&web::Request::get(FEES).limit(256 * 1024).send().await?, "mempool.space")?;
        if !LEVELS.iter().any(|(name, _)| fees[name].is_number()) {
            return Err(kit::unreadable("mempool.space"));
        }
        screen["fees"] = fees;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (site, again) = (kit::open(view, "Open in Browser", SITE), kit::refresh(view));
        let rows = LEVELS.iter().filter(|(name, _)| screen["fees"][name].is_number()).map(|(name, title)| {
            let fee = kit::show(&screen["fees"][name]);
            let actions = vec![site.clone(), kit::copy(view, "Copy Fee", &fee, "Copied the fee"), again.clone()];
            Row { id: name, title, icon: kit::icon("₿", "orange"), extras: vec![format!("{fee} sat/vB")], actions, ..Row::default() }.build()
        });
        ("Mempool Fees".into(), kit::list(rows.collect(), json!({})))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Mempool, ctx, command, op, payload, state).await
}
