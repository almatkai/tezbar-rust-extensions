mod youdao_translate;
mod papago_translate;
mod linguee;
mod jisho;
mod oxford_collocation_dictionary;
mod french_verb_conjugation;
mod deepl_api_usage;
mod grammari_x;
mod korean_spell_checker;
mod raycast_urbandictionary_word_of_the_day;
mod dlmoji;
mod esv_bible;
mod youversion_suggest;
mod secrets;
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
        "youdao-translate" => Port {
            id: "com.tezbar.native.youdao-translate",
            commands: &["youdao_translate"],
        },
        "papago-translate" => Port {
            id: "com.tezbar.native.papago-translate",
            commands: &["index"],
        },
        "linguee" => Port {
            id: "com.tezbar.native.linguee",
            commands: &["english-chinese", "english-german", "english-italian", "english-spanish", "english-french"],
        },
        "jisho" => Port {
            id: "com.tezbar.native.jisho",
            commands: &["search", "history"],
        },
        "oxford-collocation-dictionary" => Port {
            id: "com.tezbar.native.oxford-collocation-dictionary",
            commands: &["search", "search-selected-word"],
        },
        "french-verb-conjugation" => Port {
            id: "com.tezbar.native.french-verb-conjugation",
            commands: &["index"],
        },
        "deepl-api-usage" => Port {
            id: "com.tezbar.native.deepl-api-usage",
            commands: &["index"],
        },
        "grammari-x" => Port {
            id: "com.tezbar.native.grammari-x",
            commands: &["grammariX", "grammariX-selected", "history", "saved"],
        },
        "korean-spell-checker" => Port {
            id: "com.tezbar.native.korean-spell-checker",
            commands: &["check-spelling"],
        },
        "raycast-urbandictionary-word-of-the-day" => Port {
            id: "com.tezbar.native.raycast-urbandictionary-word-of-the-day",
            commands: &["word-of-the-day", "define-word-of-the-day", "random-word"],
        },
        "dlmoji" => Port {
            id: "com.tezbar.native.dlmoji",
            commands: &["dlmoji"],
        },
        "esv-bible" => Port {
            id: "com.tezbar.native.esv-bible",
            commands: &["passage-lookup", "passage-search"],
        },
        "youversion-suggest" => Port {
            id: "com.tezbar.native.youversion-suggest",
            commands: &["lookup-reference", "search-bible", "set-preferences"],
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
                "youdao-translate" => youdao_translate::handle(ctx, command, op, payload, state).await,
                "papago-translate" => papago_translate::handle(ctx, command, op, payload, state).await,
                "linguee" => linguee::handle(ctx, command, op, payload, state).await,
                "jisho" => jisho::handle(ctx, command, op, payload, state).await,
                "oxford-collocation-dictionary" => oxford_collocation_dictionary::handle(ctx, command, op, payload, state).await,
                "french-verb-conjugation" => french_verb_conjugation::handle(ctx, command, op, payload, state).await,
                "deepl-api-usage" => deepl_api_usage::handle(ctx, command, op, payload, state).await,
                "grammari-x" => grammari_x::handle(ctx, command, op, payload, state).await,
                "korean-spell-checker" => korean_spell_checker::handle(ctx, command, op, payload, state).await,
                "raycast-urbandictionary-word-of-the-day" => raycast_urbandictionary_word_of_the_day::handle(ctx, command, op, payload, state).await,
                "dlmoji" => dlmoji::handle(ctx, command, op, payload, state).await,
                "esv-bible" => esv_bible::handle(ctx, command, op, payload, state).await,
                "youversion-suggest" => youversion_suggest::handle(ctx, command, op, payload, state).await,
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
