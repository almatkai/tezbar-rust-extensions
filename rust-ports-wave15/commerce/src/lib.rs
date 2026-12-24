mod html;
mod kit;
mod secrets;

mod paperform;
mod shopify_shop;
mod woocommerce_quicker;
mod customer_io;
mod docuseal;
mod subnoto;
mod tunnel;
mod paynow;
mod marble;
mod sendy;
mod zoho_mail;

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
        "paperform" => Port {
            id: "com.tezbar.native.paperform",
            commands: &["list-paperforms"],
        },
        "shopify-shop" => Port {
            id: "com.tezbar.native.shopify-shop",
            commands: &["browse-shop", "search"],
        },
        "woocommerce-quicker" => Port {
            id: "com.tezbar.native.woocommerce-quicker",
            commands: &["woocommerce-orders", "woocommerce-customers", "woocommerce-products", "manage-stores"],
        },
        "customer-io" => Port {
            id: "com.tezbar.native.customer-io",
            commands: &["campaign-list", "broadcast-list", "segment-list", "customer-search"],
        },
        "docuseal" => Port {
            id: "com.tezbar.native.docuseal",
            commands: &["search-templates"],
        },
        "subnoto" => Port {
            id: "com.tezbar.native.subnoto",
            commands: &["upload-document", "list-workspaces", "list-envelopes"],
        },
        "paynow" => Port {
            id: "com.tezbar.native.paynow",
            commands: &["list-stores", "list-products", "list-tags", "list-orders", "list-webhooks"],
        },
        "marble" => Port {
            id: "com.tezbar.native.marble",
            commands: &["view-posts", "create-post", "view-authors", "create-author", "view-categories", "create-category", "view-tags", "create-tag"],
        },
        "sendy" => Port {
            id: "com.tezbar.native.sendy",
            commands: &["search-brands", "check-subscriber-status"],
        },
        "zoho-mail" => Port {
            id: "com.tezbar.native.zoho-mail",
            commands: &["accounts", "domains"],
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
                "paperform" => paperform::handle(ctx, command, op, payload, state).await,
                "shopify-shop" => shopify_shop::handle(ctx, command, op, payload, state).await,
                "woocommerce-quicker" => woocommerce_quicker::handle(ctx, command, op, payload, state).await,
                "customer-io" => customer_io::handle(ctx, command, op, payload, state).await,
                "docuseal" => docuseal::handle(ctx, command, op, payload, state).await,
                "subnoto" => subnoto::handle(ctx, command, op, payload, state).await,
                "paynow" => paynow::handle(ctx, command, op, payload, state).await,
                "marble" => marble::handle(ctx, command, op, payload, state).await,
                "sendy" => sendy::handle(ctx, command, op, payload, state).await,
                "zoho-mail" => zoho_mail::handle(ctx, command, op, payload, state).await,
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
