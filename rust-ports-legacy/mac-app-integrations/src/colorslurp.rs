use crate::*;

pub const COMMANDS: &[&str] = &[
    "show-magnifier",
    "recent-colors",
    "convert-color",
    "edit-color",
    "show-palettes",
    "check-contrast",
    "show-settings",
];
const BUNDLE: &str = "com.IdeaPunch.ColorSlurp";
const BASE: &str = "colorslurp://x-callback-url";

const SCRIPT: &str = r#"
function run(argv) {
    const app = Application("ColorSlurp");
    if (argv[0] === "recent-colors") {
        const pro = app.ispro();
        const colors = [];
        if (pro) {
            const count = app.recentcolors().length;
            for (let i = 0; i < count; i++) {
                const color = app.recentcolors[i];
                colors.push({name: color.name(), hex: color.hex()});
            }
        }
        return JSON.stringify({pro, colors});
    }
    const color = argv[1];
    const formats = [];
    const count = app.colorformats().length;
    for (let i = 0; i < count; i++) {
        const format = app.colorformats[i];
        try {
            const formattedColor = format.format({color});
            if (typeof formattedColor === "string" && formattedColor.trim())
                formats.push({id: String(format.id()), name: format.name(), formattedColor});
        } catch (error) {
            if (formats.length === 0 && i === count - 1) throw error;
        }
    }
    return JSON.stringify({formats});
}
"#;

#[cfg(feature = "fixture")]
const FIXTURE_APP: &str = r#"
function fixtureApplication(argv) {
    const fixture = JSON.parse(argv[2]);
    const elements = (items) => Object.assign(() => items, items);
    return {
        ispro: () => fixture.pro,
        recentcolors: elements(fixture.colors.map((row) => ({
            name: () => row.name,
            hex: () => row.hex
        }))),
        colorformats: elements(fixture.formats.map((row) => ({
            id: () => row.id,
            name: () => row.name,
            format: ({color}) => {
                if (color !== fixture.input) throw Error("Fixture color did not round-trip");
                return row.formattedColor;
            }
        })))
    };
}
"#;

async fn load(command: &str, color: &str) -> CoreResult {
    #[cfg(feature = "fixture")]
    if let Some(path) = std::env::var_os("TEZBAR_COLORSLURP_FIXTURE") {
        let data = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let script = format!(
            "{FIXTURE_APP}{}",
            SCRIPT.replace("Application(\"ColorSlurp\")", "fixtureApplication(argv)",)
        );
        return automation(&script, &[command, color, &data]).await;
    }
    automation(SCRIPT, &[command, color]).await
}

async fn automation(script: &str, values: &[&str]) -> CoreResult {
    let mut arguments = vec!["-l", "JavaScript", "-e", script];
    arguments.extend_from_slice(values);
    let response = run_process(std::path::Path::new("/usr/bin/osascript"), &arguments).await?;
    serde_json::from_str(&response)
        .map_err(|_| "ColorSlurp returned invalid automation data".into())
}

fn target(command: &str, state: &Value) -> Result<String, String> {
    let arguments = &state["arguments"];
    let base = |path| format!("{BASE}/{path}");
    match command {
        "show-magnifier" | "show-palettes" | "show-settings" => Ok(base(command)),
        "edit-color" => {
            let color = input(text(arguments, "color").trim())?;
            if color.is_empty() {
                return Err("Enter a color".into());
            }
            Ok(url_with_query(&base("show-picker"), &[("color", color)]))
        }
        "check-contrast" => {
            let mut params = vec![];
            for name in ["foreground", "background"] {
                let color = input(text(arguments, name).trim())?;
                if !color.is_empty() {
                    params.push((name, color));
                }
            }
            Ok(url_with_query(&base("show-contrast"), &params))
        }
        _ => Err("Unknown ColorSlurp command".into()),
    }
}

fn render(state: &mut Value, command: &str) -> Value {
    let recent = command == "recent-colors";
    let title = if recent {
        "Recent Colors"
    } else {
        "Convert Color"
    };
    let mut view = View::default();
    let mut rows = vec![];
    let data = &state["colors"];
    let paste_first = pref(state, "primaryAction") == "paste";
    let query = text(state, "query");
    let mut seen = std::collections::BTreeSet::new();
    let sample = data["formats"]
        .as_array()
        .and_then(|formats| formats.iter().find(|format| text(format, "id") == "2"))
        .map(|format| text(format, "formattedColor"));
    let entries = if recent && data["pro"] != true {
        None
    } else {
        data[if recent { "colors" } else { "formats" }].as_array()
    };
    if let Some(entries) = entries {
        for entry in entries {
            let name = text(entry, "name");
            let value = text(entry, if recent { "hex" } else { "formattedColor" });
            if value.is_empty() || name.is_empty() || !matches_query(query, &[name, value]) {
                continue;
            }
            let id = if recent {
                stable_id((name, value))
            } else {
                stable_id(text(entry, "id"))
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let routes = view.copy_and_paste(&id, value, paste_first);
            let mut row = item(&id, name, value, routes);
            let tint = if recent { Some(value) } else { sample };
            if let Some(color) = tint.filter(|color| {
                color.starts_with('#')
                    && matches!(color.len(), 4 | 5 | 7 | 9)
                    && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            }) {
                row["props"]["icon"] = json!({"source":"CircleFilled","tintColor":color});
            }
            rows.push(row);
        }
    }
    if rows.is_empty() {
        let empty_state = if let Some(message) = state["error"].as_str() {
            let mut row = empty("ColorSlurp is unavailable", message);
            if state["missing"] == true {
                let action = view.action(
                    "install",
                    "Open ColorSlurp Website",
                    "install",
                    "https://colorslurp.com",
                );
                row["props"]["actionIds"] = json!([action]);
            }
            row
        } else if recent && data["pro"] == false {
            empty(
                "Recent colors requires ColorSlurp PRO",
                "Enable PRO in ColorSlurp to access its recent colors.",
            )
        } else if !query.trim().is_empty() {
            empty("No matching colors", "Try a format name or a color value.")
        } else if recent {
            empty("No recent colors", "Pick a color in ColorSlurp first.")
        } else {
            empty(
                "No conversions available",
                "Enter a color supported by ColorSlurp.",
            )
        };
        rows.push(empty_state);
    }
    let root = list("Search colors…", state, rows);
    view.finish(title, root, state)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let is_view = matches!(command, "recent-colors" | "convert-color");
    if !is_view {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let target = target(command, state)?;
        if !installed(ctx, &[BUNDLE]).await? {
            return Err("ColorSlurp is not installed. Download it from colorslurp.com.".into());
        }
        visibility(ctx, false).await?;
        if let Err(error) = open(ctx, &target).await {
            let _ = visibility(ctx, true).await;
            return Err(error);
        }
        return Ok(sdk::no_view("Opened ColorSlurp"));
    }
    match text(route, "verb") {
        "copy" => {
            copy(ctx, text(route, "value")).await?;
            return Ok(sdk::no_view("Copied color"));
        }
        "paste" => {
            paste(ctx, text(route, "value")).await?;
            return Ok(sdk::no_view("Pasted color"));
        }
        "install" => {
            open(ctx, text(route, "value")).await?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    if operation == MORE {
        return Ok(sdk::unchanged());
    }
    if matches!(operation, RUN | REFRESH) {
        state["colors"] = Value::Null;
        state["error"] = Value::Null;
        let available = installed(ctx, &[BUNDLE]).await?;
        state["missing"] = json!(!available);
        if available {
            let color = input(text(&state["arguments"], "color").trim())?;
            let result = if command == "convert-color" && color.is_empty() {
                Err("Enter a color to convert".into())
            } else {
                load(command, color).await
            };
            match result {
                Ok(data) => state["colors"] = data,
                Err(error) => state["error"] = json!(error),
            }
        } else {
            state["error"] =
                json!("Install ColorSlurp to use its color library and conversion formats.");
        }
    }
    Ok(render(state, command))
}
