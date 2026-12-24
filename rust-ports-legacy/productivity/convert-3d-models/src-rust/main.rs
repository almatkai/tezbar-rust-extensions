mod convert;

use convert::{destination, selected_models, FreeCad};
use serde_json::{json, Value};
use tezbar_extension_sdk::{
    unchanged, view, BoxFuture, CommandConcurrency, CoreResult, Extension, ExtensionContext,
};

const TITLE: &str = "Convert 3D Model Files";
const DOWNLOAD_URL: &str = "https://www.freecad.org/downloads.php";
const COMMANDS: &[&str] = &[
    "convert",
    "quickConvertSTL",
    "quickConvertOBJ",
    "quickConvertSTP",
];

struct Format {
    label: &'static str,
    suffix: &'static str,
    default: bool,
}

impl Format {
    fn enabled(&self, preferences: &Value) -> bool {
        preferences[format!("show{}", self.label)]
            .as_bool()
            .unwrap_or(self.default)
    }
}

const FORMATS: &[Format] = &[
    Format {
        label: "3MF",
        suffix: "3mf",
        default: false,
    },
    Format {
        label: "AMF",
        suffix: "amf",
        default: true,
    },
    Format {
        label: "BRP",
        suffix: "brp",
        default: true,
    },
    Format {
        label: "DAE",
        suffix: "dae",
        default: true,
    },
    Format {
        label: "IGS",
        suffix: "igs",
        default: true,
    },
    Format {
        label: "IV",
        suffix: "iv",
        default: true,
    },
    Format {
        label: "OBJ",
        suffix: "obj",
        default: true,
    },
    Format {
        label: "OFF",
        suffix: "off",
        default: true,
    },
    Format {
        label: "PLY",
        suffix: "ply",
        default: false,
    },
    Format {
        label: "SMF",
        suffix: "smf",
        default: true,
    },
    Format {
        label: "STL",
        suffix: "stl",
        default: true,
    },
    Format {
        label: "STEP",
        suffix: "step",
        default: true,
    },
    Format {
        label: "X3D",
        suffix: "x3d",
        default: false,
    },
    Format {
        label: "X3DZ",
        suffix: "x3dz",
        default: false,
    },
];

const QUICK_STP: Format = Format {
    label: "STP",
    suffix: "stp",
    default: true,
};

fn format(label: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|format| format.label == label)
}

#[derive(Debug)]
struct Notice {
    title: String,
    detail: Option<String>,
    failed: bool,
}

impl Notice {
    fn failure(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: Some(detail.into()),
            failed: true,
        }
    }

    fn apply(self, mut response: Value) -> Value {
        let style = if self.failed { "failure" } else { "success" };
        let mut effect = json!({"kind":"toast","style":style,"title":self.title});
        if let Some(detail) = self.detail {
            effect["message"] = json!(detail);
        }
        response["effects"] = json!([effect]);
        response
    }
}

async fn run_conversion(ctx: &ExtensionContext, preferences: &Value, output: &Format) -> Notice {
    let files = match ctx
        .host("host.selection.read", json!({"kind":"files"}))
        .await
    {
        Ok(value) => selected_models(value),
        Err(error) => Err(error),
    };
    let files = match files {
        Ok(files) if !files.is_empty() => files,
        Ok(_) => {
            return Notice::failure(
                "No models selected",
                "Select a supported model file in Finder or File Explorer.",
            )
        }
        Err(error) => return Notice::failure("Could not read selected models", error),
    };

    let freecad = match FreeCad::from_preferences(preferences) {
        Ok(freecad) => freecad,
        Err(error) => return Notice::failure("FreeCAD setup required", error),
    };
    let helper = ctx.paths.package_dir.join("resources/freecad_model.py");
    if !helper.is_file() {
        return Notice::failure(
            "Conversion failed",
            "The FreeCAD helper is missing from the package.",
        );
    }

    for (index, source) in files.iter().enumerate() {
        let result = match destination(source, &preferences["modelResultHandling"]) {
            Ok(folder) => {
                freecad
                    .convert(&helper, source, &folder, output.suffix)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let name = source
                .file_name()
                .unwrap_or(source.as_os_str())
                .to_string_lossy();
            return Notice::failure(
                format!(
                    "Converted {index} of {} models to {}",
                    files.len(),
                    output.label
                ),
                format!("{name}: {error}"),
            );
        }
    }

    let noun = if files.len() == 1 { "model" } else { "models" };
    Notice {
        title: format!("Converted {} {noun} to {}", files.len(), output.label),
        detail: None,
        failed: false,
    }
}

fn action(id: &str, title: &str) -> Value {
    json!({"id": id, "title": title, "kind": "custom"})
}

fn row(id: &str, title: &str, subtitle: Option<&str>, actions: &[&str]) -> Value {
    let mut props = json!({"id":id,"title":title,"actionIds":actions});
    if let Some(subtitle) = subtitle {
        props["subtitle"] = json!(subtitle);
    }
    json!({"type":"List.Item","props":props})
}

fn formats(preferences: &Value, error: Option<&str>) -> Value {
    let mut actions = Vec::new();
    let mut rows = Vec::new();
    if let Some(error) = error {
        actions.push(action("copy-error", "Copy Error"));
        rows.push(row(
            "conversion-error",
            "Conversion details",
            Some(error),
            &["copy-error"],
        ));
    }
    match FreeCad::from_preferences(preferences) {
        Ok(_) => {
            for format in FORMATS.iter().filter(|format| format.enabled(preferences)) {
                actions.push(action(
                    format.label,
                    &format!("Convert to {}", format.label),
                ));
                rows.push(row(format.label, format.label, None, &[format.label]));
            }
            if actions.iter().all(|action| action["id"] == "copy-error") {
                actions.push(action("settings", "Open Command Preferences"));
                rows.push(row(
                    "no-formats",
                    "No Formats Enabled",
                    Some("Enable formats in the command preferences."),
                    &["settings"],
                ));
            }
        }
        Err(error) => {
            actions.push(action("settings", "Open Extension Preferences"));
            actions.push(action("download", "Download FreeCAD"));
            rows.push(row(
                "configure",
                "Configure FreeCAD",
                Some(&error),
                &["settings", "download"],
            ));
        }
    }
    view(
        TITLE,
        json!({
            "type":"List",
            "props":{"navigationTitle":TITLE,"searchBarPlaceholder":"Search model formats...","filtering":true},
            "children":rows
        }),
        actions,
    )
}

struct Port;

impl Extension for Port {
    fn id(&self) -> &'static str {
        "com.tezbar.native.convert-3d-models"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn concurrency(&self, _: &str) -> CommandConcurrency {
        CommandConcurrency::Serialize
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let preferences = &payload["preferences"];
            if operation == "extension:run-command" {
                if command == "convert" {
                    return Ok(formats(preferences, None));
                }
                let output = match command {
                    "quickConvertSTL" => format("STL"),
                    "quickConvertOBJ" => format("OBJ"),
                    "quickConvertSTP" => Some(&QUICK_STP),
                    _ => None,
                }
                .ok_or("Unknown model conversion command")?;
                let notice = run_conversion(ctx, preferences, output).await;
                return Ok(notice.apply(json!({"ok":true,"mode":"no-view"})));
            }
            if command != "convert" {
                return Ok(unchanged());
            }
            if operation == "extension:refresh-session" {
                return Ok(formats(preferences, state["error"].as_str()));
            }
            if operation != "extension:invoke-action" {
                return Ok(unchanged());
            }
            let action = payload["actionId"].as_str().unwrap_or_default();
            if let Some(output) = format(action).filter(|output| output.enabled(preferences)) {
                let notice = run_conversion(ctx, preferences, output).await;
                *state = json!({"error":notice.detail});
                return Ok(notice.apply(formats(preferences, state["error"].as_str())));
            }
            let host_action = match action {
                "settings" => (
                    "host.settings.open",
                    json!({"surface":"settings-extensions"}),
                ),
                "download" => ("host.shell.open", json!({"target":DOWNLOAD_URL})),
                "copy-error" => match state["error"].as_str() {
                    Some(error) => ("host.clipboard.write", json!({"text":error})),
                    None => return Ok(unchanged()),
                },
                _ => return Ok(unchanged()),
            };
            let result = ctx.host(host_action.0, host_action.1).await;
            let mut response = formats(preferences, state["error"].as_str());
            match result {
                Ok(value) if value["ok"] == true && action == "copy-error" => {
                    response = Notice {
                        title: "Copied error to clipboard".into(),
                        detail: None,
                        failed: false,
                    }
                    .apply(response);
                }
                Ok(value) if value["ok"] == true => {}
                _ => {
                    response =
                        Notice::failure("Action failed", "Tezbar did not confirm the action.")
                            .apply(response);
                }
            }
            Ok(response)
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    if let Err(error) = tezbar_extension_sdk::serve(Port).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
