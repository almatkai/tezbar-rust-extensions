mod cache;
#[cfg(windows)]
mod detached;
mod kit;
mod markup;
mod secrets;
mod sites_xml;
mod vcenter;
mod yr_met;
mod yr_places;

mod one_tab_group;
mod daily_sites;
mod rize_io_sessions;
mod vmware_vcenter;
mod yr_weather_forecast;
mod distraction_tracker;
mod masscode;
mod wrike;
mod snapask;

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
        "one-tab-group" => Port {
            id: "com.tezbar.native.one-tab-group",
            commands: &["index"],
        },
        "daily-sites" => Port {
            id: "com.tezbar.native.daily-sites",
            commands: &["dailysites", "addsite", "importsites", "exportsites"],
        },
        "rize-io-sessions" => Port {
            id: "com.tezbar.native.rize-io-sessions",
            commands: &["start-session", "stop-session", "extend-session"],
        },
        "vmware-vcenter" => Port {
            id: "com.tezbar.native.vmware-vcenter",
            commands: &["vm", "host", "network", "datastore"],
        },
        "yr-weather-forecast" => Port {
            id: "com.tezbar.native.yr-weather-forecast",
            commands: &["yr"],
        },
        "distraction-tracker" => Port {
            id: "com.tezbar.native.distraction-tracker",
            commands: &["track-distraction", "list-distractions"],
        },
        "masscode" => Port {
            id: "com.tezbar.native.masscode",
            commands: &["index"],
        },
        "wrike" => Port {
            id: "com.tezbar.native.wrike",
            commands: &["search"],
        },
        "snapask" => Port {
            id: "com.tezbar.native.snapask",
            commands: &["snap-ask"],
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
                "one-tab-group" => one_tab_group::handle(ctx, command, op, payload, state).await,
                "daily-sites" => daily_sites::handle(ctx, command, op, payload, state).await,
                "rize-io-sessions" => rize_io_sessions::handle(ctx, command, op, payload, state).await,
                "vmware-vcenter" => vmware_vcenter::handle(ctx, command, op, payload, state).await,
                "yr-weather-forecast" => yr_weather_forecast::handle(ctx, command, op, payload, state).await,
                "distraction-tracker" => distraction_tracker::handle(ctx, command, op, payload, state).await,
                "masscode" => masscode::handle(ctx, command, op, payload, state).await,
                "wrike" => wrike::handle(ctx, command, op, payload, state).await,
                "snapask" => snapask::handle(ctx, command, op, payload, state).await,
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
