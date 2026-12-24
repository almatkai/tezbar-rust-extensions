mod css_gg;
mod heroicons;
mod catppuccin;
mod easings;
mod text_decorator;
mod px_to_rem_converter;
mod aspect_raytio;
mod tints_and_shades;
mod mynaui_icons;
mod color_studio_picker;
mod golden_ratio;
mod covert_color;
mod dynamic_font_size;
mod color;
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
        "css-gg" => Port {
            id: "com.tezbar.native.css-gg",
            commands: &["css-gg", "css-gg-glyphs"],
        },
        "heroicons" => Port {
            id: "com.tezbar.native.heroicons",
            commands: &["icons"],
        },
        "catppuccin" => Port {
            id: "com.tezbar.native.catppuccin",
            commands: &["open-docs", "search-ports", "search-userstyles", "search-palette"],
        },
        "easings" => Port {
            id: "com.tezbar.native.easings",
            commands: &["index", "add"],
        },
        "text-decorator" => Port {
            id: "com.tezbar.native.text-decorator",
            commands: &["decorate-text", "undecorate-text", "decorate-text-with-font"],
        },
        "px-to-rem-converter" => Port {
            id: "com.tezbar.native.px-to-rem-converter",
            commands: &["index"],
        },
        "aspect-raytio" => Port {
            id: "com.tezbar.native.aspect-raytio",
            commands: &["index", "resize-from-dimensions"],
        },
        "tints-and-shades" => Port {
            id: "com.tezbar.native.tints-and-shades",
            commands: &["index"],
        },
        "mynaui-icons" => Port {
            id: "com.tezbar.native.mynaui-icons",
            commands: &["index"],
        },
        "color-studio-picker" => Port {
            id: "com.tezbar.native.color-studio-picker",
            commands: &["index"],
        },
        "golden-ratio" => Port {
            id: "com.tezbar.native.golden-ratio",
            commands: &["golden-ratio", "silver-ratio"],
        },
        "covert-color" => Port {
            id: "com.tezbar.native.covert-color",
            commands: &["index"],
        },
        "dynamic-font-size" => Port {
            id: "com.tezbar.native.dynamic-font-size",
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
                "css-gg" => css_gg::handle(ctx, command, op, payload, state).await,
                "heroicons" => heroicons::handle(ctx, command, op, payload, state).await,
                "catppuccin" => catppuccin::handle(ctx, command, op, payload, state).await,
                "easings" => easings::handle(ctx, command, op, payload, state).await,
                "text-decorator" => text_decorator::handle(ctx, command, op, payload, state).await,
                "px-to-rem-converter" => px_to_rem_converter::handle(ctx, command, op, payload, state).await,
                "aspect-raytio" => aspect_raytio::handle(ctx, command, op, payload, state).await,
                "tints-and-shades" => tints_and_shades::handle(ctx, command, op, payload, state).await,
                "mynaui-icons" => mynaui_icons::handle(ctx, command, op, payload, state).await,
                "color-studio-picker" => color_studio_picker::handle(ctx, command, op, payload, state).await,
                "golden-ratio" => golden_ratio::handle(ctx, command, op, payload, state).await,
                "covert-color" => covert_color::handle(ctx, command, op, payload, state).await,
                "dynamic-font-size" => dynamic_font_size::handle(ctx, command, op, payload, state).await,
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
