mod nmbs_planner;
mod bikeshare_station_status;
mod spirii_go;
mod tesla;
mod tesla_energy;
mod wled_controller;
mod ring_intercom;
mod yandex_smart_home;
mod bsr_entsorgung;
mod hue_palette;
mod kit;
mod secrets;
mod tokens;
mod tray;

use bikeshare_station_status::Favorites;
use serde_json::{json, Value};
use tesla_energy::Solar;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "nmbs-planner" => Port {
            id: "com.tezbar.native.nmbs-planner",
            commands: &["trainride"],
        },
        "bikeshare-station-status" => Port {
            id: "com.tezbar.native.bikeshare-station-status",
            commands: &["station-status", "favorite-stations"],
        },
        "spirii-go" => Port {
            id: "com.tezbar.native.spirii-go",
            commands: &["nearby-locations", "my-chargepoint"],
        },
        "tesla" => Port {
            id: "com.tezbar.native.tesla",
            commands: &["viewCar", "carStatus", "turnClimateOn", "turnClimateOff", "turnSentryOn", "turnSentryOff", "honk", "fart", "openChargeDoor", "closeChargeDoor", "startCharging", "stopCharging", "viewCharges", "viewDrives", "changeImage", "flashLights", "tires", "startDefrost", "stopDefrost"],
        },
        "tesla-energy" => Port {
            id: "com.tezbar.native.tesla-energy",
            commands: &["view-solar-production", "menu-bar-status"],
        },
        "wled-controller" => Port {
            id: "com.tezbar.native.wled-controller",
            commands: &["index", "create-scene", "set-scene"],
        },
        "ring-intercom" => Port {
            id: "com.tezbar.native.ring-intercom",
            commands: &["unlock", "select-intercom", "authenticate"],
        },
        "yandex-smart-home" => Port {
            id: "com.tezbar.native.yandex-smart-home",
            commands: &["devices", "scenarios"],
        },
        "bsr-entsorgung" => Port {
            id: "com.tezbar.native.bsr-entsorgung",
            commands: &["search-waste", "collection-calendar"],
        },
        "hue-palette" => Port {
            id: "com.tezbar.native.hue-palette",
            commands: &["hue-palette", "hue-generator", "random-hue-generator", "hue-generate-record"],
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
                "bikeshare-station-status" => tray::start::<Favorites>(ctx)?,
                "tesla-energy" => tray::start::<Solar>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bikeshare-station-status" => tray::activate::<Favorites>(ctx, params).await,
                "tesla-energy" => tray::activate::<Solar>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bikeshare-station-status" => tray::event::<Favorites>(ctx, params).await,
                "tesla-energy" => tray::event::<Solar>(ctx, params).await,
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
                "nmbs-planner" => nmbs_planner::handle(ctx, command, op, payload, state).await,
                "bikeshare-station-status" => bikeshare_station_status::handle(ctx, command, op, payload, state).await,
                "spirii-go" => spirii_go::handle(ctx, command, op, payload, state).await,
                "tesla" => tesla::handle(ctx, command, op, payload, state).await,
                "tesla-energy" => tesla_energy::handle(ctx, command, op, payload, state).await,
                "wled-controller" => wled_controller::handle(ctx, command, op, payload, state).await,
                "ring-intercom" => ring_intercom::handle(ctx, command, op, payload, state).await,
                "yandex-smart-home" => yandex_smart_home::handle(ctx, command, op, payload, state).await,
                "bsr-entsorgung" => bsr_entsorgung::handle(ctx, command, op, payload, state).await,
                "hue-palette" => hue_palette::handle(ctx, command, op, payload, state).await,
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
