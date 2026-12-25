//! An SVG picture as a Base64 data address, for places that take no SVG code.
use crate::kit::{self, Panel};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{io::Read, path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TEXT: &str = "encode-svg-from-text";
const STORE: &str = "options";
const FORMAT: &str = "svg64format";
/// The result has to fit in one view and in one message to the app.
const LIMIT: u64 = 1024 * 1024;
const FORMATS: [(&str, &str); 3] = [("raw", "Raw"), ("css", "CSS URL"), ("markdown", "Markdown")];

fn is_svg(text: &str) -> bool {
    text.to_ascii_lowercase().contains("<svg")
}

fn encode(svg: &str, format: &str) -> Result<String, String> {
    let svg = svg.trim_start_matches('\u{feff}').trim();
    if svg.is_empty() {
        return Err("Enter the code of an SVG picture first".into());
    }
    if !is_svg(svg) {
        return Err("This is not an SVG picture: there is no <svg> tag in it".into());
    }
    if svg.len() as u64 > LIMIT {
        return Err("The picture is larger than 1 MB".into());
    }
    let address = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
    Ok(match format {
        "css" => format!("url({address})"),
        "markdown" => format!("![]({address})"),
        _ => address,
    })
}

fn read(path: &str) -> Result<String, String> {
    let file = std::fs::File::open(Path::new(path)).map_err(|_| "This file cannot be opened")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Choose a file, not a folder".into());
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|_| "This file cannot be read")?;
    if bytes.len() as u64 > LIMIT {
        return Err("The picture is larger than 1 MB".into());
    }
    String::from_utf8(bytes).map_err(|_| "This file is not an SVG picture".into())
}

/// The selection of the app behind Tezbar, as the start value of the form. Having none is normal.
async fn selected(ctx: &ExtensionContext, command: &str) -> String {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_err() {
        return String::new();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let kind = if command == TEXT { "text" } else { "files" };
    let reply = ctx.host("host.selection.read", json!({"kind": kind})).await.unwrap_or_default();
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
    if command == TEXT {
        let text = reply.as_str().unwrap_or_else(|| ui::text(&reply, "text"));
        return if text.len() as u64 <= LIMIT && is_svg(text) { text.to_owned() } else { String::new() };
    }
    let files = reply.as_array().or_else(|| reply["files"].as_array()).or_else(|| reply["paths"].as_array());
    let path = |file: &Value| file.as_str().or_else(|| file["path"].as_str()).map(str::to_owned);
    files.into_iter().flatten().filter_map(path).find(|p| p.to_ascii_lowercase().ends_with(".svg")).unwrap_or_default()
}

async fn form(ctx: &ExtensionContext, state: &mut Value, command: &str, start: &str) -> Value {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let chosen = FORMATS.iter().find(|(id, _)| *id == ui::text(&store, FORMAT)).map_or("raw", |(id, _)| id);
    let mut view = View::default();
    let encode = view.send("Encode and Copy", "encode", Value::Null);
    let input = if command == TEXT {
        ui::node("Form.TextArea", json!({"id": "svgText", "title": "SVG Code", "defaultValue": start, "placeholder": "<svg …>…</svg>"}), vec![])
    } else {
        let given: Vec<&str> = [start].into_iter().filter(|p| !p.is_empty()).collect();
        ui::node(
            "Form.FilePicker",
            json!({"id": "svgFile", "title": "SVG File", "allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true, "defaultValue": given}),
            vec![],
        )
    };
    let root = ui::node("Form", json!({"actionIds": [encode]}), vec![input, kit::choice("format", "Copy As", chosen, &kit::pairs(&FORMATS))]);
    view.finish(state, "Encode SVG", root)
}

async fn encoded(ctx: &ExtensionContext, state: &mut Value, command: &str, payload: &Value) -> CoreResult {
    let format = kit::field(payload, "format").to_owned();
    let svg = if command == TEXT {
        kit::field(payload, "svgText").to_owned()
    } else {
        let chosen = &payload["formValues"]["svgFile"];
        let path = chosen.as_str().or_else(|| chosen[0].as_str()).unwrap_or_default().to_owned();
        if path.is_empty() {
            return Err("Choose an SVG file first".into());
        }
        tokio::task::spawn_blocking(move || read(&path)).await.map_err(|_| "This file cannot be read")??
    };
    let result = encode(&svg, &format)?;
    ui::checked(sdk::copy(ctx, &result).await?, "Tezbar could not write to the clipboard")?;
    let kept = format.clone();
    // Only the preselected format of the next time depends on this.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store[FORMAT] = json!(kept);
        Ok(())
    })
    .await;
    let mut view = View::default();
    let actions = vec![view.act("Copy Again", "copy", result.clone()), view.act("Encode Another Picture", "again", Value::Null)];
    let back = view.hook("again", Value::Null);
    let title = FORMATS.iter().find(|(id, _)| *id == format).map_or("Raw", |(_, title)| title);
    let markdown = format!("# Copied\n\n{title}, {} characters\n\n{}", kit::grouped(result.len() as f64), kit::fenced(&kit::clip(&result, 4000)));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    Ok(kit::with_notice(view.finish(state, "Encode SVG", root), "Copied to the clipboard", true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let start = selected(ctx, command).await;
            Ok(form(ctx, state, command, &start).await)
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, _)) if verb == "encode" => encoded(ctx, state, command, payload).await,
            Some((verb, data)) => match kit::common(ctx, &verb, &data).await {
                Some(result) => result,
                None => Ok(form(ctx, state, command, "").await),
            },
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_wraps_the_same_address() {
        let raw = encode("\u{feff} <svg/> ", "raw").unwrap();
        assert_eq!(raw, "data:image/svg+xml;base64,PHN2Zy8+");
        assert_eq!(encode("<svg/>", "css").unwrap(), format!("url({raw})"));
        assert_eq!(encode("<svg/>", "markdown").unwrap(), format!("![]({raw})"));
        let cyrillic = encode("<svg><text>Привет 👋</text></svg>", "").unwrap();
        let bytes = STANDARD.decode(cyrillic.split(',').nth(1).unwrap()).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "<svg><text>Привет 👋</text></svg>");
    }

    #[test]
    fn other_input_is_refused() {
        for bad in ["", "  ", "Привет", "<html></html>"] {
            assert!(encode(bad, "raw").is_err(), "{bad}");
        }
        assert!(encode(&format!("<svg>{}</svg>", "x".repeat(1024 * 1024)), "raw").is_err());
        let folder = tempfile::tempdir().unwrap();
        assert!(read(&folder.path().to_string_lossy()).is_err());
        let file = folder.path().join("a.svg");
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert!(read(&file.to_string_lossy()).unwrap_err().contains("not an SVG"));
    }
}
