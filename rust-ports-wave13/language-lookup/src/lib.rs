mod simple_dictionary;
mod dict_cc;
mod wordreference;
mod naver_search;
mod deepcast;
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
        "simple-dictionary" => Port {
            id: "com.tezbar.native.simple-dictionary",
            commands: &["history", "list", "search"],
        },
        "dict-cc" => Port {
            id: "com.tezbar.native.dict-cc",
            commands: &["translate", "translate-from-clipboard", "translate-from-selection"],
        },
        "wordreference" => Port {
            id: "com.tezbar.native.wordreference",
            commands: &["searchTranslations"],
        },
        "naver-search" => Port {
            id: "com.tezbar.native.naver-search",
            commands: &["naver-search", "naver-search-selected", "naver-shopping-search", "naver-koreng-dict", "naver-korean-dict", "naver-sinokor-dict"],
        },
        "deepcast" => Port {
            id: "com.tezbar.native.deepcast",
            commands: &["index", "arabic", "bulgarian", "norwegian", "indonesian", "korean", "turkish", "thai", "chinese", "czech", "danish", "dutch", "englishUK", "englishUS", "estonian", "finnish", "french", "german", "greek", "hungarian", "italian", "japanese", "latvian", "lithuanian", "polish", "portuguese", "portugueseBrazil", "romanian", "russian", "slovak", "slovenian", "spanish", "swedish", "ukrainian"],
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
                "simple-dictionary" => simple_dictionary::handle(ctx, command, op, payload, state).await,
                "dict-cc" => dict_cc::handle(ctx, command, op, payload, state).await,
                "wordreference" => wordreference::handle(ctx, command, op, payload, state).await,
                "naver-search" => naver_search::handle(ctx, command, op, payload, state).await,
                "deepcast" => deepcast::handle(ctx, command, op, payload, state).await,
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

