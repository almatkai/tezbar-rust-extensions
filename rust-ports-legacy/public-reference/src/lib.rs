pub mod f1;
pub mod icons;
pub mod trends;
pub mod ui;
pub mod web;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
pub enum Port {
    F1Standings,
    GoogleTrends,
    MaterialIcons,
}

struct Adapter(Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.0 {
            Port::F1Standings => "com.tezbar.native.f1-standings",
            Port::GoogleTrends => "com.tezbar.native.google-trends",
            Port::MaterialIcons => "com.tezbar.native.material-icons",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.0 {
            Port::F1Standings => &["driver", "constructor", "schedule"],
            Port::GoogleTrends => &["daily", "realtime"],
            Port::MaterialIcons => &["index"],
        }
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
            match self.0 {
                Port::F1Standings => f1::handle(ctx, command, op, payload, state).await,
                Port::GoogleTrends => trends::handle(ctx, command, op, payload, state).await,
                Port::MaterialIcons => icons::handle(ctx, command, op, payload, state).await,
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter(port)).await
}
