use crate::sphinx::{self, Library};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub static LIBRARY: Library = Library {
    title: "NumPy",
    package: "numpy",
    alias: "np",
    base: "https://numpy.org/doc/stable/",
    repository: "https://github.com/numpy/doc",
    source_preference: "documentationSourceMode",
    anchors: false,
    variables: &[],
};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    sphinx::handle(ctx, &LIBRARY, op, payload, state).await
}
