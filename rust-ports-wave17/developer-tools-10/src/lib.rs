mod pulsemcp;
mod jsr;
mod nuget;
mod agent_ecosystem_map;
mod raycast_nrm;
mod helm_chart;
mod daisyui;
mod geoping;
mod shadcn_svelte;
mod hephaestus;
mod design_skills;
mod storybook_search;
mod shadcn_vue;
mod asyncapi;

mod kit;
mod places;
mod process;
mod shadcn;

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
        "pulsemcp" => Port {
            id: "com.tezbar.native.pulsemcp",
            commands: &["search-servers"],
        },
        "jsr" => Port {
            id: "com.tezbar.native.jsr",
            commands: &["search-jsr"],
        },
        "nuget" => Port {
            id: "com.tezbar.native.nuget",
            commands: &["index"],
        },
        "agent-ecosystem-map" => Port {
            id: "com.tezbar.native.agent-ecosystem-map",
            commands: &["search-ecosystem", "agents", "rules"],
        },
        "raycast-nrm" => Port {
            id: "com.tezbar.native.raycast-nrm",
            commands: &["main"],
        },
        "helm-chart" => Port {
            id: "com.tezbar.native.helm-chart",
            commands: &["index"],
        },
        "daisyui" => Port {
            id: "com.tezbar.native.daisyui",
            commands: &["daisyui-colors", "daisyui-components"],
        },
        "geoping" => Port {
            id: "com.tezbar.native.geoping",
            commands: &["ping"],
        },
        "shadcn-svelte" => Port {
            id: "com.tezbar.native.shadcn-svelte",
            commands: &["search-documentation", "search-components"],
        },
        "hephaestus" => Port {
            id: "com.tezbar.native.hephaestus",
            commands: &["json2Swift", "json2ObjectiveC", "jsonFormat", "json2Typescript"],
        },
        "design-skills" => Port {
            id: "com.tezbar.native.design-skills",
            commands: &["search-design-skills"],
        },
        "storybook-search" => Port {
            id: "com.tezbar.native.storybook-search",
            commands: &["index"],
        },
        "shadcn-vue" => Port {
            id: "com.tezbar.native.shadcn-vue",
            commands: &["search-documentation", "search-components"],
        },
        "asyncapi" => Port {
            id: "com.tezbar.native.asyncapi",
            commands: &["validate", "validate-clipboard", "open-in-studio", "open-in-studio-clipboard"],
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
                "pulsemcp" => pulsemcp::handle(ctx, command, op, payload, state).await,
                "jsr" => jsr::handle(ctx, command, op, payload, state).await,
                "nuget" => nuget::handle(ctx, command, op, payload, state).await,
                "agent-ecosystem-map" => agent_ecosystem_map::handle(ctx, command, op, payload, state).await,
                "raycast-nrm" => raycast_nrm::handle(ctx, command, op, payload, state).await,
                "helm-chart" => helm_chart::handle(ctx, command, op, payload, state).await,
                "daisyui" => daisyui::handle(ctx, command, op, payload, state).await,
                "geoping" => geoping::handle(ctx, command, op, payload, state).await,
                "shadcn-svelte" => shadcn_svelte::handle(ctx, command, op, payload, state).await,
                "hephaestus" => hephaestus::handle(ctx, command, op, payload, state).await,
                "design-skills" => design_skills::handle(ctx, command, op, payload, state).await,
                "storybook-search" => storybook_search::handle(ctx, command, op, payload, state).await,
                "shadcn-vue" => shadcn_vue::handle(ctx, command, op, payload, state).await,
                "asyncapi" => asyncapi::handle(ctx, command, op, payload, state).await,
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
