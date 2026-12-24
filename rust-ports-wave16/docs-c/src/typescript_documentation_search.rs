//! TypeScript docs: the search of typescriptlang.org.
use crate::{
    algolia,
    docs::{self, Listing, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: algolia::Site =
    algolia::Site { app: "BGCDYOIYZ5", key: "37ee06fa68db6aef451a490df6df7c60", name: "typescriptlang.org" };

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let hits = algolia::search(&SITE, vec![json!({"indexName": "typescriptlang", "query": query, "hitsPerPage": docs::PAGE})]).await?;
    Ok(algolia::unique(hits.iter().flatten().filter_map(algolia::entry).collect()))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(..) => return Ok(sdk::unchanged()),
    }
    docs::pause(op).await;
    let found = search(ui::text(state, "query")).await;
    let listing = Listing {
        title: "TypeScript Documentation",
        placeholder: "Search the TypeScript documentation",
        nothing: "Nothing found",
        ..Listing::default()
    };
    Ok(docs::show_hits(ui::View::default(), state, listing, found, "https://www.typescriptlang.org/docs/", |view, entry| {
        docs::link_row(view, entry, None)
    }))
}