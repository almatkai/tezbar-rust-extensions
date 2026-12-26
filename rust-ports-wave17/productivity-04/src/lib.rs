mod advanced_speech_to_text;
mod browsers;
mod dash_off;
mod getsound;
mod google;
mod kit;
mod lastpass;
mod lease;
mod mistral;
mod morning_coffee;
mod multilinks;
mod programs;
mod raycast_ia_writer;
mod raytaskwarrior;
mod rsync_commands;
mod stream;
mod task;
mod tree;
mod vault;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    let (id, commands): (&str, &[&str]) = match slug {
        "lastpass" => ("com.tezbar.native.lastpass", &["index"]),
        "morning-coffee" => ("com.tezbar.native.morning-coffee", &["setup", "index"]),
        // iA Writer takes commands only on a Mac.
        "raycast-ia-writer" if cfg!(target_os = "macos") => ("com.tezbar.native.raycast-ia-writer", &["daily-note", "quick-note", "quick-search"]),
        "raycast-ia-writer" => ("com.tezbar.native.raycast-ia-writer", &[]),
        "mistral" => ("com.tezbar.native.mistral", &["ask", "conversations", "system-prompt"]),
        "advanced-speech-to-text" => ("com.tezbar.native.advanced-speech-to-text", &["dictate", "recording-history"]),
        "getsound" => ("com.tezbar.native.getsound", &["play", "stop", "skip"]),
        "rsync-commands" => ("com.tezbar.native.rsync-commands", &["rsync-commands"]),
        "raytaskwarrior" => ("com.tezbar.native.raytaskwarrior", &["list-active-tasks", "addTaskSimple", "addTaskAdvanced"]),
        "multilinks" => ("com.tezbar.native.multilinks", &["multi-links", "create-link", "open-multilink"]),
        "dash-off" => ("com.tezbar.native.dash-off", &["email-selected-text", "email-form"]),
        _ => return None,
    };
    Some(Port { id, commands })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        match self.0 {
            "advanced-speech-to-text" | "mistral" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        lease::set_root(ctx);
        Box::pin(async { Ok(json!({"ready": true})) })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async {
            getsound::silence();
            Ok(json!({}))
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
                "lastpass" => lastpass::handle(ctx, command, op, payload, state).await,
                "morning-coffee" => morning_coffee::handle(ctx, command, op, payload, state).await,
                "raycast-ia-writer" => raycast_ia_writer::handle(ctx, command, op, payload, state).await,
                "mistral" => mistral::handle(ctx, command, op, payload, state).await,
                "advanced-speech-to-text" => advanced_speech_to_text::handle(ctx, command, op, payload, state).await,
                "getsound" => getsound::handle(ctx, command, op, payload, state).await,
                "rsync-commands" => rsync_commands::handle(ctx, command, op, payload, state).await,
                "raytaskwarrior" => raytaskwarrior::handle(ctx, command, op, payload, state).await,
                "multilinks" => multilinks::handle(ctx, command, op, payload, state).await,
                "dash-off" => dash_off::handle(ctx, command, op, payload, state).await,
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
