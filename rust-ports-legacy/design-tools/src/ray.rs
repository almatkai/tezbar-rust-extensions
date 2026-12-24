use crate::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use url::form_urlencoded;

pub async fn handle(call: Call<'_>) -> CoreResult {
    if call.command == "generate-image" && call.operation == RUN {
        let selection = call
            .ctx
            .host("host.selection.read", json!({"kind":"text"}))
            .await;
        let selection = selection.unwrap_or_default();
        let code = selection
            .as_str()
            .unwrap_or_else(|| text(&selection, "text"));
        if code.trim().is_empty() {
            return Ok(hud(
                sdk::no_view("Select the code to capture first"),
                "Select the code to capture first",
            ));
        }
        let url = editor_url(code, &call.state["prefs"], &Value::Null)?;
        effect(call.ctx, "open", &url).await?;
        return Ok(sdk::no_view("Opened ray.so"));
    }
    match call.op() {
        "submit" => {
            let values = call.values();
            let url = editor_url(text(values, "snippet"), &call.state["prefs"], values)?;
            effect(call.ctx, "open", &url).await?;
            check(
                call.ctx
                    .host("host.window.visibility", json!({"visible":false}))
                    .await?,
            )?;
            return Ok(sdk::unchanged());
        }
        "settings" => {
            check(
                call.ctx
                    .host(
                        "host.settings.open",
                        json!({"section":"settings-extensions"}),
                    )
                    .await?,
            )?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    if call.operation != RUN {
        return Ok(sdk::unchanged());
    }

    let config = web::json(web::endpoint("https://ray.so", "/api/config")?)
        .await
        .unwrap_or_default();
    let prefs = &call.state["prefs"];
    let fallback: Value =
        serde_json::from_str(include_str!("../data/ray-themes.json")).expect("bundled themes");
    let themes = config["themes"]
        .as_array()
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| fallback.as_array().expect("theme array"));
    let theme = pref(prefs, "theme", "candy");
    let mut theme_items = vec![];
    if !themes.iter().any(|item| text(item, "id") == theme) {
        theme_items.push(option("Form.Dropdown.Item", theme, "Default Theme"));
    }
    theme_items.extend(
        themes
            .iter()
            .take(200)
            .map(|item| option("Form.Dropdown.Item", text(item, "id"), text(item, "name"))),
    );
    let mut languages = vec![option("Form.Dropdown.Item", "auto", "Auto-Detect")];
    if let Some(items) = config["languages"].as_array() {
        languages.extend(
            items
                .iter()
                .take(400)
                .filter(|item| text(item, "id") != "auto")
                .map(|item| option("Form.Dropdown.Item", text(item, "id"), text(item, "name"))),
        );
    }
    let padding = config["padding"]
        .as_array()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(|| vec![json!(16), json!(32), json!(64), json!(128)]);
    let padding_items = padding
        .iter()
        .filter_map(Value::as_u64)
        .take(30)
        .map(|n| {
            let n = n.to_string();
            option("Form.Dropdown.Item", &n, &n)
        })
        .collect();
    let bool_options = || {
        vec![
            option("Form.Dropdown.Item", "true", "Yes"),
            option("Form.Dropdown.Item", "false", "No"),
        ]
    };
    let bool_default = |id: &str| {
        if prefs[id].as_bool().unwrap_or(true) {
            "true"
        } else {
            "false"
        }
    };
    let mut view = View::default();
    view.action_kind("Create Snippet", "submit", Value::Null, "submit-form");
    view.action("Configure Default Settings", "settings", Value::Null);
    let fields = vec![
        field("Form.TextField", "title", "Title", "Untitled 1", false),
        field(
            "Form.TextArea",
            "snippet",
            "Code",
            "Paste your code here",
            true,
        ),
        dropdown("color", "Theme", theme, theme_items),
        dropdown("language", "Language", "auto", languages),
        dropdown(
            "background",
            "Background",
            bool_default("background"),
            bool_options(),
        ),
        dropdown(
            "darkMode",
            "Dark Mode",
            bool_default("darkMode"),
            bool_options(),
        ),
        dropdown(
            "padding",
            "Padding",
            pref(prefs, "padding", "64"),
            padding_items,
        ),
    ];
    Ok(view.finish(
        call.state,
        "Create Image from Code",
        node("Form", json!({}), fields),
    ))
}

fn dropdown(id: &str, title: &str, selected: &str, items: Vec<Value>) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"defaultValue":selected}),
        items,
    )
}

fn editor_url(code: &str, prefs: &Value, values: &Value) -> Result<String, String> {
    if code.trim().is_empty() {
        return Err("Code cannot be empty".into());
    }
    if code.len() > 48 * 1024 {
        return Err("Code is too large for a ray.so editor link".into());
    }
    let boolean = |key: &str| match values[key].as_str() {
        Some("true") => true,
        Some("false") => false,
        _ => prefs[key].as_bool().unwrap_or(true),
    };
    let mut params = form_urlencoded::Serializer::new(String::new());
    params.append_pair(
        "theme",
        pref(values, "color", pref(prefs, "theme", "candy")),
    );
    params.append_pair("background", &boolean("background").to_string());
    params.append_pair("darkMode", &boolean("darkMode").to_string());
    params.append_pair(
        "padding",
        pref(values, "padding", pref(prefs, "padding", "64")),
    );
    params.append_pair("code", &URL_SAFE_NO_PAD.encode(code));
    if !values.is_null() {
        params.append_pair("title", pref(values, "title", "Untitled 1"));
        params.append_pair("language", pref(values, "language", "auto"));
    }
    Ok(format!("https://ray.so/#{}", params.finish()))
}
