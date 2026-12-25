//! SVGR: SVG code as a React component. The reader, the optimiser and the writer are our own.
mod component;
mod tree;

use crate::shared::{self, ACTION, REFRESH, RUN};
use component::Options;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tree::Optimiser;

const STORE: &str = "svgr";
const TITLE: &str = "SVGR";
const NAME: &str = "SVGComponent";
const LIMIT: usize = 1024 * 1024;

const SWITCHES: &[(&str, bool, &str)] = &[
    ("dimensions", true, "Keep the width and height of the SVG"),
    ("memo", false, "Wrap the component in memo"),
    ("native", false, "Make a React Native component"),
    ("ref", false, "Pass a ref on to the SVG"),
    ("svgo", true, "Tidy the SVG up first"),
    ("titleProp", false, "Add a title property"),
    ("typescript", false, "Add TypeScript types"),
    ("icon", false, "Set the width and height to 1em"),
];
/// Name, explanation and values; the first value is the default.
const CHOICES: &[(&str, &str, &[&str])] = &[
    ("expandProps", "Where the properties of the component go among the attributes of the SVG", &["end", "start", "none"]),
    ("exportType", "How the component is exported", &["default", "named"]),
    ("jsxRuntime", "What turns JSX into code", &["classic", "classic-preact", "automatic"]),
];

fn defaults() -> Value {
    let mut all = json!({});
    for (name, on, _) in SWITCHES {
        all[*name] = json!(on);
    }
    for (name, _, values) in CHOICES {
        all[*name] = json!(values.first());
    }
    all
}

/// Settings from outside with everything unknown replaced by the default.
fn settled(values: &Value) -> Value {
    let mut all = defaults();
    for (name, ..) in SWITCHES {
        if values[*name].is_boolean() {
            all[*name] = values[*name].clone();
        }
    }
    for (name, _, known) in CHOICES {
        if values[*name].as_str().is_some_and(|value| known.contains(&value)) {
            all[*name] = values[*name].clone();
        }
    }
    all
}

async fn save(ctx: &ExtensionContext, settings: Value) -> Result<(), String> {
    let write = move |store: &mut Value| {
        *store = settings;
        Ok(())
    };
    sdk::update_store(ctx, STORE, write).await.map(|_| ())
}

/// The file of optimiser settings, in the format of SVGO.
fn config_path(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(".svgorc.json")
}

async fn write_config(ctx: &ExtensionContext) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&json!({
        "plugins": [{"name": "preset-default", "params": {"overrides": {"removeTitle": false}}}]
    }));
    let failed = |_| "The SVGO settings could not be written".to_owned();
    tokio::fs::create_dir_all(&ctx.paths.data_dir).await.map_err(failed)?;
    tokio::fs::write(config_path(ctx), text.unwrap_or_default()).await.map_err(failed)
}

async fn optimiser(ctx: &ExtensionContext) -> Result<Optimiser, String> {
    let broken = "The SVGO settings are not valid JSON. Open them to repair them, or restore the defaults.";
    match tokio::fs::read(config_path(ctx)).await {
        Ok(text) => Optimiser::read(&serde_json::from_slice(&text).map_err(|_| broken)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Optimiser::default()),
        Err(_) => Err("The SVGO settings could not be read".into()),
    }
}

/// A name that JSX takes for a component: `my icon` becomes `MyIcon`.
fn component_name(typed: &str) -> Result<String, String> {
    if typed.trim().is_empty() {
        return Ok(NAME.into());
    }
    let mut out = String::new();
    for word in typed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')).filter(|word| !word.is_empty()) {
        let (first, rest) = word.split_at(1);
        out.push_str(&first.to_ascii_uppercase());
        out.push_str(rest);
    }
    if out.len() > 100 || !out.starts_with(|c: char| c.is_ascii_uppercase()) {
        return Err("The component name must begin with a letter from A to Z".into());
    }
    Ok(out)
}

async fn convert(ctx: &ExtensionContext, sent: &Value) -> Result<String, String> {
    let (name, svg) = (component_name(ui::text(sent, "componentName"))?, ui::text(sent, "svg").to_owned());
    if svg.trim().is_empty() {
        return Err("Paste the code of an SVG first".into());
    }
    if svg.len() > LIMIT {
        return Err("This SVG is larger than 1 MB".into());
    }
    let settings = settled(&sdk::read_store(ctx, STORE).await?);
    let optimiser = if settings["svgo"] == true { Some(optimiser(ctx).await?) } else { None };
    shared::compute(move || {
        let mut root = tree::parse(&svg)?;
        if let Some(optimiser) = optimiser {
            optimiser.run(&mut root);
        }
        Ok(component::write(root, &name, &Options::read(&settings)))
    })
    .await?
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [
        view.submit("Copy to Clipboard", "copy", Value::Null),
        view.submit("Paste in Active App", "paste", Value::Null),
        view.submit("Customize SVGR Settings", "customize", Value::Null),
        view.submit("Open SVGO Settings", "open", Value::Null),
        view.submit("Restore Default SVGR Settings", "restore-svgr", Value::Null),
        view.submit("Restore Default SVGO Settings", "restore-svgo", Value::Null),
    ];
    let fields = vec![
        shared::field("Form.TextField", "componentName", "Component Name", ui::text(state, "componentName"), NAME),
        shared::field("Form.TextArea", "svg", "SVG Code", ui::text(state, "svg"), "Paste SVG Text"),
    ];
    let root = ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": actions}), fields);
    shared::finish(view, state, TITLE, root)
}

fn settings_form(state: &mut Value, settings: &Value) -> Value {
    let mut view = View::default();
    let back = view.callback("back", Value::Null);
    let actions = [view.submit("Save SVGR Settings", "save", Value::Null)];
    let mut fields: Vec<Value> =
        SWITCHES.iter().map(|(name, _, about)| shared::checkbox(&format!("set-{name}"), name, about, settings[*name] == true)).collect();
    for (name, about, values) in CHOICES {
        let chosen = ui::text(settings, name);
        let mut field = shared::choices(&format!("set-{name}"), name, chosen, values.iter().map(|value| (*value, *value)));
        field["props"]["info"] = json!(about);
        fields.push(field);
    }
    let root = ui::node("Form", json!({"navigationTitle": "SVGR Settings", "backActionId": back, "actionIds": actions}), fields);
    shared::finish(view, state, "SVGR Settings", root)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, _) = ui::route(state, payload).unwrap_or_default();
    let sent = &payload["formValues"];
    for id in ["componentName", "svg"] {
        if let Some(text) = sent[id].as_str() {
            state[id] = json!(text);
        }
    }
    match verb.as_str() {
        "copy" => {
            let code = convert(ctx, state).await?;
            ui::copy_text(ctx, &code, "Copied to Clipboard").await
        }
        "paste" => {
            let code = convert(ctx, state).await?;
            shared::paste(ctx, &code).await?;
            Ok(sdk::unchanged())
        }
        "customize" => {
            let settings = settled(&sdk::read_store(ctx, STORE).await?);
            Ok(settings_form(state, &settings))
        }
        "save" => {
            let mut values = json!({});
            for name in SWITCHES.iter().map(|row| row.0).chain(CHOICES.iter().map(|row| row.0)) {
                values[name] = sent[format!("set-{name}")].clone();
            }
            save(ctx, settled(&values)).await?;
            Ok(shared::with_notice(form(state), "SVGR settings saved", true))
        }
        "open" => {
            if !config_path(ctx).is_file() {
                write_config(ctx).await?;
            }
            ctx.host("host.shell.open", json!({"target": config_path(ctx)})).await?;
            Ok(sdk::unchanged())
        }
        "restore-svgr" | "restore-svgo" => {
            let which = if verb == "restore-svgr" { "SVGR" } else { "SVGO" };
            let question = format!("Restore Default {which} Settings?");
            if !shared::confirm(ctx, &question, "Your own settings are lost.", "Restore").await? {
                return Ok(sdk::unchanged());
            }
            if which == "SVGR" {
                save(ctx, defaults()).await?;
            } else {
                write_config(ctx).await?;
            }
            Ok(shared::with_notice(form(state), &format!("Default {which} settings restored"), true))
        }
        _ => Ok(form(state)),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"componentName": NAME, "svg": ""});
            Ok(form(state))
        }
        REFRESH => Ok(form(state)),
        ACTION => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_a_component() {
        for (typed, wanted) in [("", "SVGComponent"), ("icon", "Icon"), ("my-nice icon2", "MyNiceIcon2"), ("Ж x", "X")] {
            assert_eq!(component_name(typed).as_deref(), Ok(wanted));
        }
        assert!(component_name("2x").is_err() && component_name("Ж").is_err());
    }

    #[test]
    fn unknown_settings_become_defaults() {
        let settings = settled(&json!({"memo": true, "icon": "yes", "exportType": "named", "jsxRuntime": "x"}));
        assert_eq!(settings["memo"], true);
        assert_eq!((settings["icon"].clone(), settings["exportType"].clone(), settings["jsxRuntime"].clone()), (json!(false), json!("named"), json!("classic")));
        assert_eq!(settled(&Value::Null), defaults());
    }
}
