use crate::sphinx::{self, Library};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub static LIBRARY: Library = Library {
    title: "Pandas",
    package: "pandas",
    alias: "pd",
    base: "https://pandas.pydata.org/docs/",
    repository: "https://github.com/pandas-dev/pandas",
    source_preference: "documentationSourceMode",
    anchors: true,
    variables: &[("DataFrame", "df"), ("Series", "s"), ("array", "arr")],
};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    sphinx::handle(ctx, &LIBRARY, op, payload, state).await
}
