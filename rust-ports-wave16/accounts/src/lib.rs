mod guerrilla_mail;
mod fastmail_masked_email;
mod hubspot;
mod webflow_sites;
mod postman;
mod firecrawl;
mod tana;
mod upnote;
mod oura;
mod whoop;
mod lifx;
mod elgato_key_light;
mod github_profile;
mod html;
mod kit;
mod oauth;
mod secrets;
mod tokens;
mod tray;

use oura::Scores;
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
        "guerrilla-mail" => Port {
            id: "com.tezbar.native.guerrilla-mail",
            commands: &["generate_random_email_address", "create_email_address", "email_accounts"],
        },
        "fastmail-masked-email" => Port {
            id: "com.tezbar.native.fastmail-masked-email",
            commands: &["create", "list", "create-quick"],
        },
        "hubspot" => Port {
            id: "com.tezbar.native.hubspot",
            commands: &["contacts", "companies", "deals", "calls", "communications"],
        },
        "webflow-sites" => Port {
            id: "com.tezbar.native.webflow-sites",
            commands: &["index"],
        },
        "postman" => Port {
            id: "com.tezbar.native.postman",
            commands: &["sendRequest"],
        },
        "firecrawl" => Port {
            id: "com.tezbar.native.firecrawl",
            commands: &["open-firecrawl", "generate-llms-txt"],
        },
        "tana" => Port {
            id: "com.tezbar.native.tana",
            commands: &["quickAddCommand", "manageTargetNodesCommand", "manageSupertagsCommand"],
        },
        "upnote" => Port {
            id: "com.tezbar.native.upnote",
            commands: &["create-note", "view-tag", "create-notebook"],
        },
        "oura" => Port {
            id: "com.tezbar.native.oura",
            commands: &["index", "summary", "workouts", "readiness", "sleep", "activity", "resilience", "stress", "menu-bar"],
        },
        "whoop" => Port {
            id: "com.tezbar.native.whoop",
            commands: &["overview", "biometrics", "workouts"],
        },
        "lifx" => Port {
            id: "com.tezbar.native.lifx",
            commands: &["index", "viewScenes", "viewEffects", "turnOnAllLights", "turnOffAllLights"],
        },
        "elgato-key-light" => Port {
            id: "com.tezbar.native.elgato-key-light",
            commands: &["configure-target-lights", "discoverLights", "toggle", "increaseBrightness", "decreaseBrightness", "increaseTemperature", "decreaseTemperature", "apply-preset"],
        },
        "github-profile" => Port {
            id: "com.tezbar.native.github-profile",
            commands: &["show-github-profile"],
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
            if self.0 == "oura" {
                tray::start::<Scores>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "oura" => tray::activate::<Scores>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "oura" => tray::event::<Scores>(ctx, params).await,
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
                "guerrilla-mail" => guerrilla_mail::handle(ctx, command, op, payload, state).await,
                "fastmail-masked-email" => fastmail_masked_email::handle(ctx, command, op, payload, state).await,
                "hubspot" => hubspot::handle(ctx, command, op, payload, state).await,
                "webflow-sites" => webflow_sites::handle(ctx, command, op, payload, state).await,
                "postman" => postman::handle(ctx, command, op, payload, state).await,
                "firecrawl" => firecrawl::handle(ctx, command, op, payload, state).await,
                "tana" => tana::handle(ctx, command, op, payload, state).await,
                "upnote" => upnote::handle(ctx, command, op, payload, state).await,
                "oura" => oura::handle(ctx, command, op, payload, state).await,
                "whoop" => whoop::handle(ctx, command, op, payload, state).await,
                "lifx" => lifx::handle(ctx, command, op, payload, state).await,
                "elgato-key-light" => elgato_key_light::handle(ctx, command, op, payload, state).await,
                "github-profile" => github_profile::handle(ctx, command, op, payload, state).await,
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
