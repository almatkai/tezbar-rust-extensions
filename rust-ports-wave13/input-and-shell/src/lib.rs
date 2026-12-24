mod lease;
#[cfg(all(windows, feature = "fixture-network"))]
mod fake;
mod shell;
mod say;
mod typer;
#[cfg(windows)]
mod clean_keyboard;
mod secret_browser_commands;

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
        "shell" => Port {
            id: "com.tezbar.native.shell",
            commands: &["index"],
        },
        "say" => Port {
            id: "com.tezbar.native.say",
            commands: &["configureSay", "selectedTextToSay", "stopRunningSay", "textToSay", "typeToSay"],
        },
        "typer" => Port {
            id: "com.tezbar.native.typer",
            commands: &["command1", "command2", "command3", "command4", "command5"],
        },
        "clean-keyboard" => Port {
            id: "com.tezbar.native.clean-keyboard",
            commands: if cfg!(windows) { &["clean-keyboard"] } else { &[] },
        },
        "secret-browser-commands" => Port {
            id: "com.tezbar.native.secret-browser-commands",
            commands: &["listCommands"],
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
        lease::set_root(ctx);
        Box::pin(async { Ok(json!({"ready": true})) })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async {
            #[cfg(windows)]
            clean_keyboard::release_now();
            shell::stop_everything();
            say::silence().await;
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
                "shell" => shell::handle(ctx, command, op, payload, state).await,
                "say" => say::handle(ctx, command, op, payload, state).await,
                "typer" => typer::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "clean-keyboard" => clean_keyboard::handle(ctx, command, op, payload, state).await,
                "secret-browser-commands" => secret_browser_commands::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

/// Draws a screen that refreshes by itself. Every drawing gives the actions new ids, and a click
/// can cross with a refresh, so the actions of the drawing before stay valid. Otherwise a click on
/// Stop or Unlock would now and then do nothing.
fn refreshed(state: &mut Value, draw: impl FnOnce(&mut Value) -> Value) -> Value {
    let mut before = state["actions"].as_object().cloned().unwrap_or_default();
    if let Some(older) = state["older"].as_array() {
        before.retain(|id, _| !older.iter().any(|known| known == id));
    }
    let reply = draw(state);
    state["older"] = before.keys().cloned().collect();
    if let Some(actions) = state["actions"].as_object_mut() {
        actions.extend(before);
    }
    reply
}

#[cfg(test)]
#[test]
fn a_click_that_crosses_with_a_refresh_still_counts() {
    let draw = |id: &'static str| move |state: &mut Value| {
        state["actions"] = json!({id: {"verb": "stop"}});
        json!(id)
    };
    let mut state = json!({});
    draw("one")(&mut state);
    assert_eq!(refreshed(&mut state, draw("two")), "two");
    assert_eq!(state["actions"], json!({"one": {"verb": "stop"}, "two": {"verb": "stop"}}));
    refreshed(&mut state, draw("three"));
    assert_eq!(state["actions"], json!({"two": {"verb": "stop"}, "three": {"verb": "stop"}}));
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
