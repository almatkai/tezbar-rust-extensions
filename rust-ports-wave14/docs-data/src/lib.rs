mod lapack_blas_documentation_search;
mod pandas_documentation_search;
mod polars_documentation_search;
mod numpy_documentation_search;
mod css_tricks;
mod planning_center_api_docs;
mod roblox_creator_docs;
mod badges;
mod djangopackages;
mod open_props;
mod html;
mod shared;
mod sphinx;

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
        "lapack-blas-documentation-search" => Port {
            id: "com.tezbar.native.lapack-blas-documentation-search",
            commands: &["lapack-blas-docs"],
        },
        "pandas-documentation-search" => Port {
            id: "com.tezbar.native.pandas-documentation-search",
            commands: &["pandas-docs"],
        },
        "polars-documentation-search" => Port {
            id: "com.tezbar.native.polars-documentation-search",
            commands: &["polars-docs"],
        },
        "numpy-documentation-search" => Port {
            id: "com.tezbar.native.numpy-documentation-search",
            commands: &["numpy-docs"],
        },
        "css-tricks" => Port {
            id: "com.tezbar.native.css-tricks",
            commands: &["search-css-tricks"],
        },
        "planning-center-api-docs" => Port {
            id: "com.tezbar.native.planning-center-api-docs",
            commands: &["search-docs"],
        },
        "roblox-creator-docs" => Port {
            id: "com.tezbar.native.roblox-creator-docs",
            commands: &["creator-docs"],
        },
        "badges" => Port {
            id: "com.tezbar.native.badges",
            commands: &["createDynamicBadge", "createEndpointBadge", "createSocialBadge", "createStaticBadge"],
        },
        "djangopackages" => Port {
            id: "com.tezbar.native.djangopackages",
            commands: &["search-packages"],
        },
        "open-props" => Port {
            id: "com.tezbar.native.open-props",
            commands: &["search-css-variables", "search-colors"],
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
            if op == shared::DISPOSE {
                // Nothing runs in the background, so there is nothing to stop.
                return Ok(sdk::unchanged());
            }
            let before = reply::before(op, state);
            let result = match self.0 {
                "lapack-blas-documentation-search" => lapack_blas_documentation_search::handle(ctx, command, op, payload, state).await,
                "pandas-documentation-search" => pandas_documentation_search::handle(ctx, command, op, payload, state).await,
                "polars-documentation-search" => polars_documentation_search::handle(ctx, command, op, payload, state).await,
                "numpy-documentation-search" => numpy_documentation_search::handle(ctx, command, op, payload, state).await,
                "css-tricks" => css_tricks::handle(ctx, command, op, payload, state).await,
                "planning-center-api-docs" => planning_center_api_docs::handle(ctx, command, op, payload, state).await,
                "roblox-creator-docs" => roblox_creator_docs::handle(ctx, command, op, payload, state).await,
                "badges" => badges::handle(ctx, command, op, payload, state).await,
                "djangopackages" => djangopackages::handle(ctx, command, op, payload, state).await,
                "open-props" => open_props::handle(ctx, command, op, payload, state).await,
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
