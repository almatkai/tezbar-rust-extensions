mod advanced_replace;
mod append_clipboard;
mod clipboard_utilities;
mod invisible_text_detector;
mod clean_text;
mod deduplicator;
mod chinese_character;
mod chinese_numbers;
mod nato_phonetic_alphabet;
mod wiggle_text;
mod large_type;
mod fix_link_embeds;
mod utm_campaign_builder;

mod hidden;
mod js;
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
        "advanced-replace" => Port {
            id: "com.tezbar.native.advanced-replace",
            commands: &["advanced-replace", "quick-slot-1", "quick-slot-2", "quick-slot-3", "quick-slot-4", "quick-slot-5", "quick-slot-6"],
        },
        "append-clipboard" => Port {
            id: "com.tezbar.native.append-clipboard",
            commands: &["append-to-clipboard", "prepend-to-clipboard", "merge-clipboard"],
        },
        "clipboard-utilities" => Port {
            id: "com.tezbar.native.clipboard-utilities",
            commands: &["perform-action-on-last-n-clipboard-items"],
        },
        "invisible-text-detector" => Port {
            id: "com.tezbar.native.invisible-text-detector",
            commands: &["open-invisible-text-detector", "fix-invisible-characters", "analyze-clipboard-invisible-characters"],
        },
        "clean-text" => Port {
            id: "com.tezbar.native.clean-text",
            commands: &["clean-text", "combo1", "combo2"],
        },
        "deduplicator" => Port {
            id: "com.tezbar.native.deduplicator",
            commands: &["deduplicator"],
        },
        "chinese-character" => Port {
            id: "com.tezbar.native.chinese-character",
            commands: &["simplified-to-traditional", "traditional-to-simplified", "chinese-to-pinyin"],
        },
        "chinese-numbers" => Port {
            id: "com.tezbar.native.chinese-numbers",
            commands: &["index"],
        },
        "nato-phonetic-alphabet" => Port {
            id: "com.tezbar.native.nato-phonetic-alphabet",
            commands: &["full-alphabet", "spell"],
        },
        "wiggle-text" => Port {
            id: "com.tezbar.native.wiggle-text",
            commands: &["index"],
        },
        "large-type" => Port {
            id: "com.tezbar.native.large-type",
            commands: &["index", "show-clipboard", "show-selected-text"],
        },
        "fix-link-embeds" => Port {
            id: "com.tezbar.native.fix-link-embeds",
            commands: &["selected", "clipboard", "args"],
        },
        "utm-campaign-builder" => Port {
            id: "com.tezbar.native.utm-campaign-builder",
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
                "advanced-replace" => advanced_replace::handle(ctx, command, op, payload, state).await,
                "append-clipboard" => append_clipboard::handle(ctx, command, op, payload, state).await,
                "clipboard-utilities" => clipboard_utilities::handle(ctx, command, op, payload, state).await,
                "invisible-text-detector" => invisible_text_detector::handle(ctx, command, op, payload, state).await,
                "clean-text" => clean_text::handle(ctx, command, op, payload, state).await,
                "deduplicator" => deduplicator::handle(ctx, command, op, payload, state).await,
                "chinese-character" => chinese_character::handle(ctx, command, op, payload, state).await,
                "chinese-numbers" => chinese_numbers::handle(ctx, command, op, payload, state).await,
                "nato-phonetic-alphabet" => nato_phonetic_alphabet::handle(ctx, command, op, payload, state).await,
                "wiggle-text" => wiggle_text::handle(ctx, command, op, payload, state).await,
                "large-type" => large_type::handle(ctx, command, op, payload, state).await,
                "fix-link-embeds" => fix_link_embeds::handle(ctx, command, op, payload, state).await,
                "utm-campaign-builder" => utm_campaign_builder::handle(ctx, command, op, payload, state).await,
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
