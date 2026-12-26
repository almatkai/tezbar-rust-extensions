mod vocabulary_builder;
mod leitnerbox;
mod flashcards;
mod word4you;
mod word_research;
mod pronounce_the_word;
mod language_detector;
mod finnish_dictionary;
mod phonetic_typing;
mod manglish_keyboard;
mod google_input;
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
        "vocabulary-builder" => Port {
            id: "com.tezbar.native.vocabulary-builder",
            commands: &["search-words", "manage-languages", "statistics-and-overview", "quick-add"],
        },
        "leitnerbox" => Port {
            id: "com.tezbar.native.leitnerbox",
            commands: &["create-a-question", "daily-question", "information"],
        },
        "flashcards" => Port {
            id: "com.tezbar.native.flashcards",
            commands: &["create-card", "list-cards", "tags", "quiz", "import-cards", "export-cards"],
        },
        "word4you" => Port {
            id: "com.tezbar.native.word4you",
            commands: &["learn-word", "compose-words", "flash-cards"],
        },
        "word-research" => Port {
            id: "com.tezbar.native.word-research",
            commands: &["discover-word", "view-stats"],
        },
        "pronounce-the-word" => Port {
            id: "com.tezbar.native.pronounce-the-word",
            commands: &["pronounce"],
        },
        "language-detector" => Port {
            id: "com.tezbar.native.language-detector",
            commands: &["selectedTextToDetect", "textToDetect", "typeToDetect"],
        },
        "finnish-dictionary" => Port {
            id: "com.tezbar.native.finnish-dictionary",
            commands: &["fe", "ef", "general-lookup"],
        },
        "phonetic-typing" => Port {
            id: "com.tezbar.native.phonetic-typing",
            commands: &["phonetic-typing"],
        },
        "manglish-keyboard" => Port {
            id: "com.tezbar.native.manglish-keyboard",
            commands: &["type-in-manglish", "history"],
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
        match self.0 {
            "word4you" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "vocabulary-builder" => vocabulary_builder::handle(ctx, command, op, payload, state).await,
                "leitnerbox" => leitnerbox::handle(ctx, command, op, payload, state).await,
                "flashcards" => flashcards::handle(ctx, command, op, payload, state).await,
                "word4you" => word4you::handle(ctx, command, op, payload, state).await,
                "word-research" => word_research::handle(ctx, command, op, payload, state).await,
                "pronounce-the-word" => pronounce_the_word::handle(ctx, command, op, payload, state).await,
                "language-detector" => language_detector::handle(ctx, command, op, payload, state).await,
                "finnish-dictionary" => finnish_dictionary::handle(ctx, command, op, payload, state).await,
                "phonetic-typing" => phonetic_typing::handle(ctx, command, op, payload, state).await,
                "manglish-keyboard" => manglish_keyboard::handle(ctx, command, op, payload, state).await,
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
