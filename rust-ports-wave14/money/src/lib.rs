mod kit;
mod tray;
mod unirate_currency;
mod metals_prices;
mod dolar_cripto_ar;
mod ram_prices;
mod zacks_stock_ranking;
mod kalshi;
mod memradar;
mod trustmrr;
mod firefly_iii;
mod gumroad;

use dolar_cripto_ar::Prices;
use ram_prices::RamMenu;
use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "unirate-currency" => Port {
            id: "com.tezbar.native.unirate-currency",
            commands: &["convert", "rates"],
        },
        "metals-prices" => Port {
            id: "com.tezbar.native.metals-prices",
            commands: &["metals-prices"],
        },
        "dolar-cripto-ar" => Port {
            id: "com.tezbar.native.dolar-cripto-ar",
            commands: &["index"],
        },
        "ram-prices" => Port {
            id: "com.tezbar.native.ram-prices",
            commands: &["show-market-trends", "market-trends-menu-bar"],
        },
        "zacks-stock-ranking" => Port {
            id: "com.tezbar.native.zacks-stock-ranking",
            commands: &["zacks-search", "zacks-recents", "zacks-quick"],
        },
        "kalshi" => Port {
            id: "com.tezbar.native.kalshi",
            commands: &["search-markets"],
        },
        "memradar" => Port {
            id: "com.tezbar.native.memradar",
            commands: &["search-memory-prices", "show-market-overview"],
        },
        "trustmrr" => Port {
            id: "com.tezbar.native.trustmrr",
            commands: &["list-startups", "get-startup"],
        },
        "firefly-iii" => Port {
            id: "com.tezbar.native.firefly-iii",
            commands: &["create-transaction", "search-accounts"],
        },
        "gumroad" => Port {
            id: "com.tezbar.native.gumroad",
            commands: &["view-sales", "view-products"],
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
                "dolar-cripto-ar" => tray::start::<Prices>(ctx)?,
                "ram-prices" => tray::start::<RamMenu>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "dolar-cripto-ar" => tray::activate::<Prices>(ctx, params).await,
                "ram-prices" => tray::activate::<RamMenu>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "dolar-cripto-ar" => tray::event::<Prices>(ctx, params).await,
                "ram-prices" => tray::event::<RamMenu>(ctx, params).await,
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
                "unirate-currency" => unirate_currency::handle(ctx, command, op, payload, state).await,
                "metals-prices" => metals_prices::handle(ctx, command, op, payload, state).await,
                "dolar-cripto-ar" => dolar_cripto_ar::handle(ctx, command, op, payload, state).await,
                "ram-prices" => ram_prices::handle(ctx, command, op, payload, state).await,
                "zacks-stock-ranking" => zacks_stock_ranking::handle(ctx, command, op, payload, state).await,
                "kalshi" => kalshi::handle(ctx, command, op, payload, state).await,
                "memradar" => memradar::handle(ctx, command, op, payload, state).await,
                "trustmrr" => trustmrr::handle(ctx, command, op, payload, state).await,
                "firefly-iii" => firefly_iii::handle(ctx, command, op, payload, state).await,
                "gumroad" => gumroad::handle(ctx, command, op, payload, state).await,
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
