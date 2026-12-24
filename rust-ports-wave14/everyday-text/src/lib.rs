mod comma_separator;
mod wrap_text;
mod reading_time;
mod link_transformer;
mod chinese_character_converter;
mod rule_of_three;
mod math_functions;
mod convt;
mod paste_safely;
mod minecraft_color_codes;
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
        "comma-separator" => Port {
            id: "com.tezbar.native.comma-separator",
            commands: &["comma-separator"],
        },
        "wrap-text" => Port {
            id: "com.tezbar.native.wrap-text",
            commands: &["wrap_brackets", "wrap_single_quotes", "wrap_double_quotes", "wrap_curly", "wrap_parentheses", "wrap_custom"],
        },
        "reading-time" => Port {
            id: "com.tezbar.native.reading-time",
            commands: &["clipboard-reading-time"],
        },
        "link-transformer" => Port {
            id: "com.tezbar.native.link-transformer",
            commands: &["list-links", "list-actions", "add-link"],
        },
        "chinese-character-converter" => Port {
            id: "com.tezbar.native.chinese-character-converter",
            commands: &["chconvert"],
        },
        "rule-of-three" => Port {
            id: "com.tezbar.native.rule-of-three",
            commands: &["index"],
        },
        "math-functions" => Port {
            id: "com.tezbar.native.math-functions",
            commands: &["math-functions", "toggle-degree-radian-mode"],
        },
        "convt" => Port {
            id: "com.tezbar.native.convt",
            commands: &["convt"],
        },
        "paste-safely" => Port {
            id: "com.tezbar.native.paste-safely",
            commands: &["configure", "paste"],
        },
        "minecraft-color-codes" => Port {
            id: "com.tezbar.native.minecraft-color-codes",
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
                "comma-separator" => comma_separator::handle(ctx, command, op, payload, state).await,
                "wrap-text" => wrap_text::handle(ctx, command, op, payload, state).await,
                "reading-time" => reading_time::handle(ctx, command, op, payload, state).await,
                "link-transformer" => link_transformer::handle(ctx, command, op, payload, state).await,
                "chinese-character-converter" => chinese_character_converter::handle(ctx, command, op, payload, state).await,
                "rule-of-three" => rule_of_three::handle(ctx, command, op, payload, state).await,
                "math-functions" => math_functions::handle(ctx, command, op, payload, state).await,
                "convt" => convt::handle(ctx, command, op, payload, state).await,
                "paste-safely" => paste_safely::handle(ctx, command, op, payload, state).await,
                "minecraft-color-codes" => minecraft_color_codes::handle(ctx, command, op, payload, state).await,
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
