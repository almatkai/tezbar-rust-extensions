#[path = "0x0.rs"]
mod x0x0;
mod files;
mod kit;
mod paste_rs;
mod pastefy;
mod one_time_secret;
mod litterbox;
mod simple_login;
mod anonaddy;
mod purelymail;
mod inbound;
mod mailersend;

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
        "0x0" => Port {
            id: "com.tezbar.native.0x0",
            commands: &["index", "history"],
        },
        "paste-rs" => Port {
            id: "com.tezbar.native.paste-rs",
            commands: &["create-paste", "paste-clipboard", "paste-selected-text", "recent-pastes"],
        },
        "pastefy" => Port {
            id: "com.tezbar.native.pastefy",
            commands: &["pastefy", "pastefy-list"],
        },
        "one-time-secret" => Port {
            id: "com.tezbar.native.one-time-secret",
            commands: &["index", "send-from-clipboard", "recent-secrets"],
        },
        "litterbox" => Port {
            id: "com.tezbar.native.litterbox",
            commands: &["upload-to-litterbox", "upload-selected-finder-files", "recent-uploads"],
        },
        "simple-login" => Port {
            id: "com.tezbar.native.simple-login",
            commands: &["create-random-alias", "create-custom-alias", "my-aliases"],
        },
        "anonaddy" => Port {
            id: "com.tezbar.native.anonaddy",
            commands: &["create-alias", "generate-alias", "list-aliases", "create-sender", "create-alias-ai"],
        },
        "purelymail" => Port {
            id: "com.tezbar.native.purelymail",
            commands: &["list-domains", "add-domain", "get-ownership-code", "update-domain-settings", "list-users", "create-user", "list-routing-rules", "create-routing-rule", "check-account-credit", "create-app-password", "delete-app-password"],
        },
        "inbound" => Port {
            id: "com.tezbar.native.inbound",
            commands: &["domains-and-addresses", "endpoints", "send-email"],
        },
        "mailersend" => Port {
            id: "com.tezbar.native.mailersend",
            commands: &["api-quota", "domains", "templates", "tokens", "users"],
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
                "0x0" => x0x0::handle(ctx, command, op, payload, state).await,
                "paste-rs" => paste_rs::handle(ctx, command, op, payload, state).await,
                "pastefy" => pastefy::handle(ctx, command, op, payload, state).await,
                "one-time-secret" => one_time_secret::handle(ctx, command, op, payload, state).await,
                "litterbox" => litterbox::handle(ctx, command, op, payload, state).await,
                "simple-login" => simple_login::handle(ctx, command, op, payload, state).await,
                "anonaddy" => anonaddy::handle(ctx, command, op, payload, state).await,
                "purelymail" => purelymail::handle(ctx, command, op, payload, state).await,
                "inbound" => inbound::handle(ctx, command, op, payload, state).await,
                "mailersend" => mailersend::handle(ctx, command, op, payload, state).await,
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
