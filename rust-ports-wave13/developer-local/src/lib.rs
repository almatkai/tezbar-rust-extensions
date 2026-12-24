mod docker;
mod get_ssh_key;
mod cron_description;
mod gitignore;
mod ping;

use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "docker" => Port {
            id: "com.tezbar.native.docker",
            commands: &["container_list", "projects_list", "image_list"],
        },
        "get-ssh-key" => Port {
            id: "com.tezbar.native.get-ssh-key",
            commands: &["index", "list"],
        },
        "cron-description" => Port {
            id: "com.tezbar.native.cron-description",
            commands: &["index"],
        },
        "gitignore" => Port {
            id: "com.tezbar.native.gitignore",
            commands: &["gitignore"],
        },
        "ping" => Port {
            id: "com.tezbar.native.ping",
            commands: &["index"],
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
                "docker" => docker::handle(ctx, command, op, payload, state).await,
                "get-ssh-key" => get_ssh_key::handle(ctx, command, op, payload, state).await,
                "cron-description" => cron_description::handle(ctx, command, op, payload, state).await,
                "gitignore" => gitignore::handle(ctx, command, op, payload, state).await,
                "ping" => ping::handle(ctx, command, op, payload, state).await,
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

/// The user's home folder. The environment wins, as it does for `ssh` and `docker` themselves.
pub(crate) fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
}

/// Adds a short notice to a new view. The app ignores effects on an `unchanged` reply, so a
/// notice without a new view is an `sdk::no_view` instead.
pub(crate) fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

/// A code block whose fence is longer than any run of backticks inside it.
pub(crate) fn code_block(text: &str, max_bytes: usize) -> String {
    let text = tezbar_port_kit::ui::bounded(text, max_bytes);
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fence_inside_the_text_cannot_close_the_block() {
        assert_eq!(super::code_block("a\n```\nb", 100), "````\na\n```\nb\n````");
        assert_eq!(super::code_block("", 100), "```\n\n```");
        assert_eq!(super::code_block("приветпривет", 6), "```\nпри\n```");
    }
}