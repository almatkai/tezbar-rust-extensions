mod cyberchef;
mod text_shortcuts;
mod transform;
mod hexlify;
mod exif;
mod skills;
mod sesh;
mod svgr;
mod quick_latex;
mod copied_files;
mod js;
mod program;
mod shared;
mod tab;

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
        "cyberchef" => Port {
            id: "com.tezbar.native.cyberchef",
            commands: &["search", "to-base64", "from-base64", "csv-to-json", "json-to-csv", "jwt-decode", "url-encode", "url-decode", "generate-uuid", "generate-qr-code", "generate-lorem-ipsum", "convert-area", "convert-mass", "parse-color-code", "unescape-string", "escape-string", "pseudo", "convert-speed", "convert-distance", "to-upper-case", "regular-expression", "find-replace", "pad-lines", "sort", "count-occurrences", "unique", "tail", "head", "split", "shuffle", "reverse", "to-table", "add-line-numbers", "remove-line-numbers", "swap-case", "to-lower-case", "remove-whitespace", "translate-date-time-format", "get-time", "to-unix-timestamp", "from-unix-timestamp", "parse-date-time", "extract-file-paths", "extract-dates", "extract-email-addresses", "extract-domains", "extract-ip-addresses", "generic-code-beautify", "md5", "syntax-highlighter", "render-markdown", "javascript-minify", "javascript-beautify", "json-beautify", "json-minify", "sql-beautify", "css-beautify", "css-minify", "diff", "to-snake-case", "to-kebab-case", "to-camel-case"],
        },
        "text-shortcuts" => Port {
            id: "com.tezbar.native.text-shortcuts",
            commands: &["run-shortcut-now", "shortcut-library", "shortcut-library-menu-bar", "create-shortcut"],
        },
        "transform" => Port {
            id: "com.tezbar.native.transform",
            commands: &["css-to-js", "html-to-jsx", "html-to-markdown", "html-to-pug", "markdown-to-pug", "js-object-to-json", "json-to-big-query", "json-to-go-bson", "json-to-go-struct", "json-to-graphql", "json-to-js-object", "json-to-jsdoc", "json-to-json-schema", "json-to-kotlin", "json-to-toml", "json-to-typescript-type", "json-to-typescript-interface", "json-to-yaml", "json-to-string", "markdown-to-html", "pug-to-html", "pug-to-markdown", "string-to-color", "string-to-regex", "string-to-json", "toml-to-json", "toml-to-yaml", "yaml-to-json", "yaml-to-toml"],
        },
        "hexlify" => Port {
            id: "com.tezbar.native.hexlify",
            commands: &["hexlify", "unhexlify"],
        },
        "exif" => Port {
            id: "com.tezbar.native.exif",
            commands: &["show-exif-data-for-image", "show-exif-data-for-image-browser"],
        },
        "skills" => Port {
            id: "com.tezbar.native.skills",
            commands: &["search-skills", "manage-skills", "manage-plugins", "inspect-agent-package"],
        },
        "sesh" => Port {
            id: "com.tezbar.native.sesh",
            commands: &["cmd-connect", "cmd-connect-window", "cmd-search", "cmd-connect-browser-worktree", "cmd-connect-clipboard-worktree"],
        },
        "svgr" => Port {
            id: "com.tezbar.native.svgr",
            commands: &["index"],
        },
        "quick-latex" => Port {
            id: "com.tezbar.native.quick-latex",
            commands: &["quick-latex"],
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

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "text-shortcuts" => text_shortcuts::tray::activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "text-shortcuts" => text_shortcuts::tray::event(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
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
                "cyberchef" => cyberchef::handle(ctx, command, op, payload, state).await,
                "text-shortcuts" => text_shortcuts::handle(ctx, command, op, payload, state).await,
                "transform" => transform::handle(ctx, command, op, payload, state).await,
                "hexlify" => hexlify::handle(ctx, command, op, payload, state).await,
                "exif" => exif::handle(ctx, command, op, payload, state).await,
                "skills" => skills::handle(ctx, command, op, payload, state).await,
                "sesh" => sesh::handle(ctx, command, op, payload, state).await,
                "svgr" => svgr::handle(ctx, command, op, payload, state).await,
                "quick-latex" => quick_latex::handle(ctx, command, op, payload, state).await,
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
