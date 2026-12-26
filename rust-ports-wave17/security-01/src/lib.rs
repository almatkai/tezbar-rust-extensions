mod ente_auth;
mod pass;
mod password_store;
mod mullvad;
mod substack;
mod sourcetree;
mod speech_to_text;
mod kubens;
mod baidu_ocr;
mod dot_new;
mod nanoid;
#[cfg(windows)]
mod detached;
mod groq;
mod otp;
mod secrets;
mod shared;
mod tools;
mod vault;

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
        "ente-auth" => Port {
            id: "com.tezbar.native.ente-auth",
            commands: &["index", "sign-in", "export", "import", "delete"],
        },
        "pass" => Port {
            id: "com.tezbar.native.pass",
            commands: &["index"],
        },
        "password-store" => Port {
            id: "com.tezbar.native.password-store",
            commands: &["pass"],
        },
        "mullvad" => Port {
            id: "com.tezbar.native.mullvad",
            commands: &["mullvad", "selectLocation", "connect", "disconnect", "reconnect"],
        },
        "substack" => Port {
            id: "com.tezbar.native.substack",
            commands: &["search-substack-posts", "search-substack-profiles", "create-substack-draft", "manage-accounts", "list-my-drafts"],
        },
        "sourcetree" => Port {
            id: "com.tezbar.native.sourcetree",
            commands: &["index"],
        },
        "speech-to-text" => Port {
            id: "com.tezbar.native.speech-to-text",
            commands: &["record-transcription", "transcription-history"],
        },
        "kubens" => Port {
            id: "com.tezbar.native.kubens",
            commands: &["kubens"],
        },
        "baidu-ocr" => Port {
            id: "com.tezbar.native.baidu-ocr",
            commands: &["clipboard-ocr"],
        },
        "dot-new" => Port {
            id: "com.tezbar.native.dot-new",
            commands: &["index"],
        },
        "nanoid" => Port {
            id: "com.tezbar.native.nanoid",
            commands: &["nanoid"],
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
        match self.0 {
            "speech-to-text" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "ente-auth" => ente_auth::handle(ctx, command, op, payload, state).await,
                "pass" => pass::handle(ctx, command, op, payload, state).await,
                "password-store" => password_store::handle(ctx, command, op, payload, state).await,
                "mullvad" => mullvad::handle(ctx, command, op, payload, state).await,
                "substack" => substack::handle(ctx, command, op, payload, state).await,
                "sourcetree" => sourcetree::handle(ctx, command, op, payload, state).await,
                "speech-to-text" => speech_to_text::handle(ctx, command, op, payload, state).await,
                "kubens" => kubens::handle(ctx, command, op, payload, state).await,
                "baidu-ocr" => baidu_ocr::handle(ctx, command, op, payload, state).await,
                "dot-new" => dot_new::handle(ctx, command, op, payload, state).await,
                "nanoid" => nanoid::handle(ctx, command, op, payload, state).await,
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
