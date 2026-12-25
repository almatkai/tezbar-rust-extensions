mod copee;
mod git_buddy;
mod google_maven_repository;
mod html_clipboard;
mod justcolorpicker_raycast;
mod kit;
mod markdown_converter;
#[cfg(windows)]
mod microsoft_office;
mod places;
mod process;
mod qmd;
mod ruby_evaluate;
mod saved_items;
mod tana_paste;
mod zalgo_text;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "markdown-converter" => Port {
            id: "com.tezbar.native.markdown-converter",
            commands: &["convert-clipboard", "convert-clipboard-org", "convert-to-html", "convert-to-google-docs", "convert-to-word", "convert-to-slack"],
        },
        "tana-paste" => Port { id: "com.tezbar.native.tana-paste", commands: &["convert-markdown-to-tana-paste"] },
        "qmd" => Port {
            id: "com.tezbar.native.qmd",
            commands: &["keyword-search", "vsearch", "query", "add-collection", "manage-collections", "update-collections", "add-context", "manage-contexts", "get-document", "status", "generate-embeddings", "cleanup", "reset"],
        },
        "microsoft-office" => Port {
            id: "com.tezbar.native.microsoft-office",
            // The lists of recent files are in the Windows registry.
            commands: if cfg!(windows) { &["recent-powerpoint-slides", "recent-word", "recent-excel"] } else { &[] },
        },
        "justcolorpicker-raycast" => Port { id: "com.tezbar.native.justcolorpicker-raycast", commands: &["color-picker"] },
        "saved-items" => Port { id: "com.tezbar.native.saved-items", commands: &["index"] },
        "google-maven-repository" => Port {
            id: "com.tezbar.native.google-maven-repository",
            commands: &["show-google-maven-repository", "search-google-maven-repository"],
        },
        "git-buddy" => Port { id: "com.tezbar.native.git-buddy", commands: &["write-commit-message", "write-pr-description", "list-branches"] },
        "copee" => Port { id: "com.tezbar.native.copee", commands: &["copy-text-as-file", "generate-file-from-clipboard", "paste-file-from-clipboard"] },
        "ruby-evaluate" => Port { id: "com.tezbar.native.ruby-evaluate", commands: &["index"] },
        "zalgo-text" => Port { id: "com.tezbar.native.zalgo-text", commands: &["index"] },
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

    fn handle<'a>(&'a self, ctx: &'a ExtensionContext, command: &'a str, op: &'a str, payload: &'a Value, state: &'a mut Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match self.0 {
                "markdown-converter" => markdown_converter::handle(ctx, command, op, payload, state).await,
                "tana-paste" => tana_paste::handle(ctx, command, op, payload, state).await,
                "qmd" => qmd::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "microsoft-office" => microsoft_office::handle(ctx, command, op, payload, state).await,
                "justcolorpicker-raycast" => justcolorpicker_raycast::handle(ctx, command, op, payload, state).await,
                "saved-items" => saved_items::handle(ctx, command, op, payload, state).await,
                "google-maven-repository" => google_maven_repository::handle(ctx, command, op, payload, state).await,
                "git-buddy" => git_buddy::handle(ctx, command, op, payload, state).await,
                "copee" => copee::handle(ctx, command, op, payload, state).await,
                "ruby-evaluate" => ruby_evaluate::handle(ctx, command, op, payload, state).await,
                "zalgo-text" => zalgo_text::handle(ctx, command, op, payload, state).await,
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
