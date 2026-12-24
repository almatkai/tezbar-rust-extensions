mod xkcd;
mod nasa;
mod duckduckgo_image_search;
mod hdri_library;
mod try_museum;
mod cover_art_search;
mod your_name_in_landsat;
mod pick_your_wallpaper;
mod windows_default_wallpapers;
mod mozaika;
mod shared;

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
        "xkcd" => Port {
            id: "com.tezbar.native.xkcd",
            commands: &["index"],
        },
        "nasa" => Port {
            id: "com.tezbar.native.nasa",
            commands: &["apod", "news", "astronauts", "spacecrafts", "launches"],
        },
        "duckduckgo-image-search" => Port {
            id: "com.tezbar.native.duckduckgo-image-search",
            commands: &["search-image"],
        },
        "hdri-library" => Port {
            id: "com.tezbar.native.hdri-library",
            commands: &["find-hdri"],
        },
        "try-museum" => Port {
            id: "com.tezbar.native.try-museum",
            commands: &["find-art-by-color", "search-art-from-clipboard", "pick-color-from-screen", "random-artwork"],
        },
        "cover-art-search" => Port {
            id: "com.tezbar.native.cover-art-search",
            commands: &["search-cover-art"],
        },
        "your-name-in-landsat" => Port {
            id: "com.tezbar.native.your-name-in-landsat",
            commands: &["generate-name", "show-history"],
        },
        "pick-your-wallpaper" => Port {
            id: "com.tezbar.native.pick-your-wallpaper",
            commands: &["choose-wallpaper", "set-as-wallpaper"],
        },
        "windows-default-wallpapers" => Port {
            id: "com.tezbar.native.windows-default-wallpapers",
            // Other systems do not come with these pictures.
            commands: if cfg!(windows) { &["browse-wallpapers"] } else { &[] },
        },
        "mozaika" => Port {
            id: "com.tezbar.native.mozaika",
            commands: &["decode-site", "search-references"],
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
                "xkcd" => xkcd::handle(ctx, command, op, payload, state).await,
                "nasa" => nasa::handle(ctx, command, op, payload, state).await,
                "duckduckgo-image-search" => duckduckgo_image_search::handle(ctx, command, op, payload, state).await,
                "hdri-library" => hdri_library::handle(ctx, command, op, payload, state).await,
                "try-museum" => try_museum::handle(ctx, command, op, payload, state).await,
                "cover-art-search" => cover_art_search::handle(ctx, command, op, payload, state).await,
                "your-name-in-landsat" => your_name_in_landsat::handle(ctx, command, op, payload, state).await,
                "pick-your-wallpaper" => pick_your_wallpaper::handle(ctx, command, op, payload, state).await,
                "windows-default-wallpapers" => windows_default_wallpapers::handle(ctx, command, op, payload, state).await,
                "mozaika" => mozaika::handle(ctx, command, op, payload, state).await,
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
