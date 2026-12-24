use crate::sphinx::{self, Library};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub static LIBRARY: Library = Library {
    title: "Polars",
    package: "polars",
    alias: "pl",
    base: "https://docs.pola.rs/api/python/stable/",
    repository: "https://github.com/pola-rs/polars",
    source_preference: "documentationSource",
    anchors: true,
    variables: &[("LazyFrame", "lf"), ("LazyDataFrame", "lf"), ("DataFrame", "df"), ("Series", "s")],
};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    sphinx::handle(ctx, &LIBRARY, op, payload, state).await
}
