mod bed_time_calculator;
mod nepali_calendar;
mod vietnamese_calendar;
mod date_inserter;
mod dated_folder;
mod real_calc;
mod yield_calculator;
mod unsure_calc;
mod qalc;
mod graphcalc;
#[cfg(windows)]
mod detached;
mod formula;
mod kit;
mod languages;
mod scene;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "bed-time-calculator" => Port {
            id: "com.tezbar.native.bed-time-calculator",
            commands: &["sleep-now", "sleep-at", "wake-up-at"],
        },
        "nepali-calendar" => Port {
            id: "com.tezbar.native.nepali-calendar",
            commands: &["index"],
        },
        "vietnamese-calendar" => Port {
            id: "com.tezbar.native.vietnamese-calendar",
            commands: &["view-calendar", "view-events", "convert-date"],
        },
        "date-inserter" => Port {
            id: "com.tezbar.native.date-inserter",
            commands: &["insert-date"],
        },
        "dated-folder" => Port {
            id: "com.tezbar.native.dated-folder",
            commands: &["create-dated-folder"],
        },
        "real-calc" => Port {
            id: "com.tezbar.native.real-calc",
            commands: &["update-value-by-index", "get-adjustment-factors"],
        },
        "yield-calculator" => Port {
            id: "com.tezbar.native.yield-calculator",
            commands: &["yield-calculator"],
        },
        "unsure-calc" => Port {
            id: "com.tezbar.native.unsure-calc",
            commands: &["calc"],
        },
        "qalc" => Port {
            id: "com.tezbar.native.qalc",
            commands: &["qalc"],
        },
        "graphcalc" => Port {
            id: "com.tezbar.native.graphcalc",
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
                "bed-time-calculator" => bed_time_calculator::handle(ctx, command, op, payload, state).await,
                "nepali-calendar" => nepali_calendar::handle(ctx, command, op, payload, state).await,
                "vietnamese-calendar" => vietnamese_calendar::handle(ctx, command, op, payload, state).await,
                "date-inserter" => date_inserter::handle(ctx, command, op, payload, state).await,
                "dated-folder" => dated_folder::handle(ctx, command, op, payload, state).await,
                "real-calc" => real_calc::handle(ctx, command, op, payload, state).await,
                "yield-calculator" => yield_calculator::handle(ctx, command, op, payload, state).await,
                "unsure-calc" => unsure_calc::handle(ctx, command, op, payload, state).await,
                "qalc" => qalc::handle(ctx, command, op, payload, state).await,
                "graphcalc" => graphcalc::handle(ctx, command, op, payload, state).await,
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
