mod domain;
mod storage;

use crate::{copy, host, no_view, text, ui, Call};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};
use tezbar_extension_sdk::CoreResult;

fn actions(view: &mut ui::View, address: &str, detail: bool) -> Vec<String> {
    vec![
        view.action(
            if detail {
                "Refresh Balance"
            } else {
                "View Balance"
            },
            "balance",
            json!(address),
        ),
        view.action("Copy Address", "copy", json!(address)),
        view.action("Remove from Portfolio", "remove", json!(address)),
    ]
}

pub async fn handle(client: &Client, call: &mut Call<'_>) -> CoreResult {
    if call.command == "add-ethereum-address" {
        let args = &call.input["argumentValues"];
        let address = text(args, "address").trim();
        if !domain::valid_address(address) {
            return Ok(no_view(
                "Invalid Ethereum Address",
                "Use a valid 0x-prefixed Ethereum address.",
                false,
            ));
        }
        let name = domain::name(address, &ui::clean(text(args, "name"), 120));
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        storage::put(
            call.ctx,
            storage::Entry {
                address: address.to_owned(),
                name,
                timestamp,
            },
        )?;
        return Ok(no_view("Ethereum Address Added", "", true));
    }
    let address = call.data().as_str().unwrap_or_default().to_owned();
    match call.verb() {
        "copy" => return copy(call.ctx, &address).await,
        "remove" => {
            let confirmed = host(
                call.ctx,
                "host.dialog.confirm",
                json!({
                    "title":"Remove Ethereum Address","message":address,"type":"warning",
                    "buttons":["Cancel","Remove"],"cancelId":0,"defaultId":0,
                }),
            )
            .await?;
            if confirmed["response"] != 1 {
                return Ok(tezbar_extension_sdk::unchanged());
            }
            storage::remove(call.ctx, &address)?;
            call.state["detail"] = Value::Null;
        }
        "balance" => {
            let wallets = storage::entries(call.ctx)?;
            let entry = wallets
                .iter()
                .find(|entry| entry.address == address)
                .ok_or("This wallet is no longer in your portfolio.")?;
            let quote = domain::price(client).await;
            let balance = match quote {
                Ok(quote) => domain::balance(client, &entry.address, quote).await,
                Err(error) => Err(error),
            };
            call.state["detail"] = match balance {
                Ok(b) => json!({"address":entry.address,"name":entry.name,"eth":domain::eth(b.eth),
                    "usd":domain::usd(b.usd),"price":domain::usd(b.price),"endpoint":b.endpoint}),
                Err(error) => json!({"address":entry.address,"name":entry.name,"error":error}),
            };
        }
        "back" => call.state["detail"] = Value::Null,
        _ => {}
    }
    let mut view = ui::View::default();
    if let Some(detail) = call
        .state
        .get("detail")
        .filter(|detail| detail.is_object())
        .cloned()
    {
        let address = text(&detail, "address");
        let ids = actions(&mut view, address, true);
        view.global("Back to Portfolio", "back", Value::Null);
        let heading = if detail["error"].is_string() {
            format!(
                "## Balance unavailable\n\n{}",
                ui::markdown(text(&detail, "error"))
            )
        } else {
            format!(
                "# {}\n\n## {}\n\n**ETH price** {}\n\n**RPC** {}",
                text(&detail, "usd"),
                text(&detail, "eth"),
                text(&detail, "price"),
                text(&detail, "endpoint")
            )
        };
        let markdown = format!("{heading}\n\n**Address** `{address}`");
        return Ok(view.render(
            call.state,
            text(&detail, "name"),
            "Detail",
            json!({"markdown":markdown,"actionIds":ids}),
            vec![],
        ));
    }
    let query = call.query();
    let term = query.to_lowercase();
    let mut wallets = storage::entries(call.ctx)?;
    wallets.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));
    let count = wallets.len();
    let mut rows = Vec::new();
    for wallet in wallets {
        if !wallet.name.to_lowercase().contains(&term)
            && !wallet.address.to_lowercase().contains(&term)
        {
            continue;
        }
        let ids = actions(&mut view, &wallet.address, false);
        rows.push(view.row(&wallet.name, &wallet.address, ids));
    }
    let section = if rows.is_empty() {
        Vec::new()
    } else {
        vec![ui::node(
            "List.Section",
            json!({"title":"Ethereum","subtitle":format!("{count} address(es)")}),
            rows,
        )]
    };
    Ok(view.list(
        call.state,
        "View Portfolio",
        Some(&query),
        section,
        if count == 0 {
            "Add an Ethereum address to start tracking it."
        } else {
            "No matching addresses."
        },
    ))
}
