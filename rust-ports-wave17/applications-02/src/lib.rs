mod files;
mod jobs;
mod kit;
mod secrets;
mod instagram_media_downloader;
mod ffmpeg;
mod react_icons;
mod microsoft_onedrive;
mod laravel_livewire;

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
        "instagram-media-downloader" => Port {
            id: "com.tezbar.native.instagram-media-downloader",
            commands: &["download-instagram-media", "download-instagram-story", "download-instagram-highlight-story"],
        },
        "ffmpeg" => Port {
            id: "com.tezbar.native.ffmpeg",
            commands: &["index"],
        },
        "react-icons" => Port {
            id: "com.tezbar.native.react-icons",
            commands: &["index"],
        },
        "microsoft-onedrive" => Port {
            id: "com.tezbar.native.microsoft-onedrive",
            commands: &["search-files", "my-recent-files"],
        },
        "laravel-livewire" => Port {
            id: "com.tezbar.native.laravel-livewire",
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
                "instagram-media-downloader" => instagram_media_downloader::handle(ctx, command, op, payload, state).await,
                "ffmpeg" => ffmpeg::handle(ctx, command, op, payload, state).await,
                "react-icons" => react_icons::handle(ctx, command, op, payload, state).await,
                "microsoft-onedrive" => microsoft_onedrive::handle(ctx, command, op, payload, state).await,
                "laravel-livewire" => laravel_livewire::handle(ctx, command, op, payload, state).await,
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
