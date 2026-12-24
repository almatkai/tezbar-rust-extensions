mod air_quality;
mod brand_dev;
mod dataset;
mod email_verifier;
mod ens_name_lookup;
mod iata_code_decoder;
mod just_delete_me;
mod openweathermap;
mod package_tracker;
mod parcel_tracker;
mod regions;
mod secrets;
mod shared;
mod trackflight;
mod tray;
mod verify_number;
mod what_happened_today;
mod zipcodebase;

use air_quality::Index;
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
        "trackflight" => Port {
            id: "com.tezbar.native.trackflight",
            commands: &["trackFlight"],
        },
        "iata-code-decoder" => Port {
            id: "com.tezbar.native.iata-code-decoder",
            commands: &["airports", "airlines", "aircraft"],
        },
        "air-quality" => Port {
            id: "com.tezbar.native.air-quality",
            commands: &["show-air-quality", "air-quality-menu"],
        },
        "openweathermap" => Port {
            id: "com.tezbar.native.openweathermap",
            commands: &["weather"],
        },
        "package-tracker" => Port {
            id: "com.tezbar.native.package-tracker",
            commands: &["trackParcel"],
        },
        "parcel-tracker" => Port {
            id: "com.tezbar.native.parcel-tracker",
            commands: &["track", "myPackages"],
        },
        "zipcodebase" => Port {
            id: "com.tezbar.native.zipcodebase",
            commands: &["get-postal-code-location-information", "get-postal-code-distance", "get-postal-codes-within-radius", "get-postal-codes-within-distance", "get-postal-codes-by-city", "get-postal-codes-by-state", "get-states-by-country", "get-remaining-requests"],
        },
        "verify-number" => Port {
            id: "com.tezbar.native.verify-number",
            commands: &["countries", "validate-number"],
        },
        "email-verifier" => Port {
            id: "com.tezbar.native.email-verifier",
            commands: &["email-verifier"],
        },
        "what-happened-today" => Port {
            id: "com.tezbar.native.what-happened-today",
            commands: &["get-events-today"],
        },
        "just-delete-me" => Port {
            id: "com.tezbar.native.just-delete-me",
            commands: &["index"],
        },
        "ens-name-lookup" => Port {
            id: "com.tezbar.native.ens-name-lookup",
            commands: &["index"],
        },
        "brand-dev" => Port {
            id: "com.tezbar.native.brand-dev",
            commands: &["retrieve-styleguides", "retrieve-brands", "take-screenshots"],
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
            if self.0 == "air-quality" {
                tray::start::<Index>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "air-quality" => tray::activate::<Index>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "air-quality" => tray::event::<Index>(ctx, params).await,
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
                "trackflight" => trackflight::handle(ctx, command, op, payload, state).await,
                "iata-code-decoder" => iata_code_decoder::handle(ctx, command, op, payload, state).await,
                "air-quality" => air_quality::handle(ctx, command, op, payload, state).await,
                "openweathermap" => openweathermap::handle(ctx, command, op, payload, state).await,
                "package-tracker" => package_tracker::handle(ctx, command, op, payload, state).await,
                "parcel-tracker" => parcel_tracker::handle(ctx, command, op, payload, state).await,
                "zipcodebase" => zipcodebase::handle(ctx, command, op, payload, state).await,
                "verify-number" => verify_number::handle(ctx, command, op, payload, state).await,
                "email-verifier" => email_verifier::handle(ctx, command, op, payload, state).await,
                "what-happened-today" => what_happened_today::handle(ctx, command, op, payload, state).await,
                "just-delete-me" => just_delete_me::handle(ctx, command, op, payload, state).await,
                "ens-name-lookup" => ens_name_lookup::handle(ctx, command, op, payload, state).await,
                "brand-dev" => brand_dev::handle(ctx, command, op, payload, state).await,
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
