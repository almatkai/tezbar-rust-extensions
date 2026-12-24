mod stock_tracker;
mod stock_lookup;
mod coingecko;
mod coinpaprika;
mod coinbase_pro;
mod wise_quotes;
mod splitwise;
mod polymarket;
mod banca_d_italia_currency_converter;
mod dex_screener;
mod blockchain_gas_tracker;
mod icloud_global_pricing_comparison;
mod summation;
mod kit;
mod tray;

use serde_json::{json, Value};
use stock_tracker::StockMenu;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use wise_quotes::RateMenu;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "stock-tracker" => Port {
            id: "com.tezbar.native.stock-tracker",
            commands: &["index", "menubar"],
        },
        "stock-lookup" => Port {
            id: "com.tezbar.native.stock-lookup",
            commands: &["stock-lookup"],
        },
        "coingecko" => Port {
            id: "com.tezbar.native.coingecko",
            commands: &["index", "calculate"],
        },
        "coinpaprika" => Port {
            id: "com.tezbar.native.coinpaprika",
            commands: &["coinpaprika"],
        },
        "coinbase-pro" => Port {
            id: "com.tezbar.native.coinbase-pro",
            commands: &["index"],
        },
        "wise-quotes" => Port {
            id: "com.tezbar.native.wise-quotes",
            commands: &["get-wise-quote", "current-rate"],
        },
        "splitwise" => Port {
            id: "com.tezbar.native.splitwise",
            commands: &["add-expense", "list-expenses"],
        },
        "polymarket" => Port {
            id: "com.tezbar.native.polymarket",
            commands: &["search-for-market", "search-for-trader"],
        },
        "banca-d-italia-currency-converter" => Port {
            id: "com.tezbar.native.banca-d-italia-currency-converter",
            commands: &["index"],
        },
        "dex-screener" => Port {
            id: "com.tezbar.native.dex-screener",
            commands: &["index"],
        },
        "blockchain-gas-tracker" => Port {
            id: "com.tezbar.native.blockchain-gas-tracker",
            commands: &["currentGas"],
        },
        "icloud-global-pricing-comparison" => Port {
            id: "com.tezbar.native.icloud-global-pricing-comparison",
            commands: &["index"],
        },
        "summation" => Port {
            id: "com.tezbar.native.summation",
            commands: &["index"],
        },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "stock-tracker" => tray::start::<StockMenu>(ctx)?,
                "wise-quotes" => tray::start::<RateMenu>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "stock-tracker" => tray::activate::<StockMenu>(ctx, params).await,
                "wise-quotes" => tray::activate::<RateMenu>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "stock-tracker" => tray::event::<StockMenu>(ctx, params).await,
                "wise-quotes" => tray::event::<RateMenu>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match self.0 {
                "stock-tracker" => stock_tracker::handle(ctx, command, op, payload, state).await,
                "stock-lookup" => stock_lookup::handle(ctx, command, op, payload, state).await,
                "coingecko" => coingecko::handle(ctx, command, op, payload, state).await,
                "coinpaprika" => coinpaprika::handle(ctx, command, op, payload, state).await,
                "coinbase-pro" => coinbase_pro::handle(ctx, command, op, payload, state).await,
                "wise-quotes" => wise_quotes::handle(ctx, command, op, payload, state).await,
                "splitwise" => splitwise::handle(ctx, command, op, payload, state).await,
                "polymarket" => polymarket::handle(ctx, command, op, payload, state).await,
                "banca-d-italia-currency-converter" => banca_d_italia_currency_converter::handle(ctx, command, op, payload, state).await,
                "dex-screener" => dex_screener::handle(ctx, command, op, payload, state).await,
                "blockchain-gas-tracker" => blockchain_gas_tracker::handle(ctx, command, op, payload, state).await,
                "icloud-global-pricing-comparison" => icloud_global_pricing_comparison::handle(ctx, command, op, payload, state).await,
                "summation" => summation::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
