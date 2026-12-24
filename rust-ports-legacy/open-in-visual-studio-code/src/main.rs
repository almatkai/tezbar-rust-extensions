use serde_json::{json, Value};
use std::{collections::HashSet, path::Path};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

struct Editor {
    bundle: &'static str,
    name: &'static str,
    windows_names: &'static [&'static str],
}

const EDITORS: [Editor; 4] = [
    Editor {
        bundle: "com.microsoft.VSCode",
        name: "Visual Studio Code",
        windows_names: &["Visual Studio Code", "Visual Studio Code (User)", "VS Code"],
    },
    Editor {
        bundle: "com.microsoft.VSCodeInsiders",
        name: "Visual Studio Code - Insiders",
        windows_names: &[
            "Visual Studio Code - Insiders",
            "Visual Studio Code Insiders",
            "Visual Studio Code - Insiders (User)",
            "VS Code Insiders",
        ],
    },
    Editor {
        bundle: "com.vscodium",
        name: "VSCodium",
        windows_names: &["VSCodium", "VSCodium (User)"],
    },
    Editor {
        bundle: "com.todesktop.230313mzl4w4u92",
        name: "Cursor",
        windows_names: &["Cursor", "Cursor (User)"],
    },
];

fn application<'a>(catalog: &'a Value, editor: &Editor, mac: bool) -> Option<&'a str> {
    catalog.as_array()?.iter().find_map(|entry| {
        let matches = if mac {
            entry["bundleId"] == editor.bundle
        } else {
            let name = entry["name"].as_str().unwrap_or_default();
            editor
                .windows_names
                .iter()
                .any(|alias| name.eq_ignore_ascii_case(alias))
        };
        let path = entry["path"].as_str()?;
        (matches && !path.trim().is_empty() && !path.contains('\0')).then_some(path)
    })
}

fn selection(paths: &Value) -> Vec<&str> {
    let mut seen = HashSet::new();
    paths
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| Path::new(path).is_absolute() && !path.contains('\0') && seen.insert(*path))
        .take(128)
        .collect()
}

async fn open_selection(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let variant = payload["preferences"]["VSCodeVariant"]
        .as_str()
        .unwrap_or(EDITORS[0].bundle);
    let editor = EDITORS
        .iter()
        .find(|editor| editor.bundle == variant)
        .ok_or("Select a supported code editor in extension settings")?;
    let catalog = ctx.host("host.apps.list", json!({})).await?;
    let app_path = application(&catalog, editor, cfg!(target_os = "macos"))
        .ok_or_else(|| format!("{} is missing from Tezbar's application list", editor.name))?;
    let selected = ctx
        .host(
            "host.selection.read",
            json!({
                "kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":true
            }),
        )
        .await?;
    let paths = selection(&selected);
    if paths.is_empty() {
        return Err("Select a file or open a folder in Finder or File Explorer".into());
    }
    let mut opened = 0;
    let mut first_error = None;
    for path in &paths {
        let result = ctx
            .host(
                "host.shell.openWithApp",
                json!({"path":path,"appPath":app_path}),
            )
            .await;
        match result {
            Ok(reply) if reply != false && reply["ok"] != false && reply["success"] != false => {
                opened += 1
            }
            Ok(_) => {
                first_error.get_or_insert_with(|| "Tezbar rejected the open request".into());
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if opened == paths.len() {
        return Ok(sdk::no_view(&format!("Opened in {}", editor.name)));
    }
    let error = first_error.unwrap_or_default();
    if opened == 0 {
        return Err(format!(
            "Could not open the selection in {}. {error}",
            editor.name
        ));
    }
    Ok(sdk::no_view(&format!(
        "Opened {opened} of {} items in {}. {error}",
        paths.len(),
        editor.name
    )))
}

struct OpenInEditor;

impl Extension for OpenInEditor {
    fn id(&self) -> &'static str {
        "com.tezbar.native.open-in-visual-studio-code"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" => open_selection(ctx, payload).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported editor operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(OpenInEditor).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_windows_variant_skips_similar_shortcuts() {
        let catalog = json!([
            {"name":"Visual Studio Code - Insiders","path":"insiders"},
            {"name":"Uninstall Visual Studio Code","path":"uninstaller"},
            {"name":"Visual Studio Code (User)","path":"stable"}
        ]);
        assert_eq!(application(&catalog, &EDITORS[0], false), Some("stable"));
        assert_eq!(application(&catalog, &EDITORS[1], false), Some("insiders"));
        assert_eq!(application(&catalog, &EDITORS[2], false), None);
    }

    #[test]
    fn mac_chooses_bundle_identifier_even_if_renamed() {
        let catalog = json!([
            {"name":"Cursor","bundleId":"some.other.app","path":"/Applications/Other.app"},
            {"name":"My Cursor","bundleId":"com.todesktop.230313mzl4w4u92","path":"/Applications/My Cursor.app"}
        ]);
        assert_eq!(
            application(&catalog, &EDITORS[3], true),
            Some("/Applications/My Cursor.app")
        );
    }
}
