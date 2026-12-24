use crate::{
    clipboard, confirm, host, http, open, rows, text,
    ui::{self, View},
    Port, RUN, SEARCH,
};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

const FILE: &str = "ollama-settings";
const DEFAULT: &str = "http://localhost:11434";
const MANIFEST: &str = include_str!("../raycast-ollama/extension.json");
const LONG_REQUEST: Option<Duration> = Some(Duration::from_secs(108));

struct Ollama<'a> {
    client: &'a Client,
    base: Url,
    token: &'a str,
}

impl<'a> Ollama<'a> {
    fn new(client: &'a Client, prefs: &'a Value, configured: &str) -> Result<Self, String> {
        let preference = http::base(nonempty(text(prefs, "ollamaEndpoint"), DEFAULT))?;
        let base = if configured.is_empty() {
            preference.clone()
        } else {
            http::base(configured)?
        };
        let token = if base == preference {
            text(prefs, "ollamaApiKey").trim()
        } else {
            ""
        };
        if !token.is_empty()
            && base.scheme() != "https"
            && !matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        {
            return Err(
                "An HTTPS connection is required when using an Ollama API key remotely.".into(),
            );
        }
        Ok(Self {
            client,
            base,
            token,
        })
    }

    async fn get(&self, name: &str) -> CoreResult {
        http::request(
            self.client,
            Method::GET,
            http::endpoint(&self.base, &["api", name]),
            self.token,
            None,
            None,
        )
        .await
    }

    async fn write(
        &self,
        method: Method,
        name: &str,
        body: Value,
        timeout: Option<Duration>,
    ) -> CoreResult {
        http::request(
            self.client,
            method,
            http::endpoint(&self.base, &["api", name]),
            self.token,
            Some(&body),
            timeout,
        )
        .await
    }

    async fn list(&self, running: bool) -> Result<Vec<Value>, String> {
        let result = self.get(if running { "ps" } else { "tags" }).await?;
        Ok(rows(&result["models"])?.to_owned())
    }
}

fn nonempty<'a>(input: &'a str, fallback: &'a str) -> &'a str {
    let input = input.trim();
    if input.is_empty() {
        fallback
    } else {
        input
    }
}

fn model_name(model: &Value) -> &str {
    nonempty(text(model, "name"), text(model, "model"))
}

fn title(command: &str) -> &'static str {
    static MANIFEST_OBJECT: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let manifest = MANIFEST_OBJECT
        .get_or_init(|| serde_json::from_str(MANIFEST).expect("bundled Ollama manifest"));
    manifest["commands"]
        .as_array()
        .and_then(|commands| commands.iter().find(|c| c["name"] == command))
        .map(|c| text(c, "title"))
        .unwrap_or("Ollama AI")
}

fn instruction(command: &str) -> Option<&'static str> {
    Some(match command {
        "ollama-browser-summarize" => {
            "Summarize the supplied web page text. Capture the main points concisely."
        }
        "ollama-casual" => "Rewrite the text in a casual tone.",
        "ollama-code-explain" => "Explain what this code does step by step.",
        "ollama-confident" => "Rewrite the text in a confident tone.",
        "ollama-explain" => "Explain the supplied text in simple terms.",
        "ollama-fix-spelling-grammar" => {
            "Correct spelling and grammar while preserving the meaning."
        }
        "ollama-friendly" => "Rewrite the text in a friendly tone.",
        "ollama-image-describe" => "Describe the contents of this image.",
        "ollama-image-to-text" => {
            "Transcribe the visible text in the image. Preserve reading order."
        }
        "ollama-improve-writing" => "Improve clarity and readability while preserving the meaning.",
        "ollama-longer" => "Expand the supplied text without inventing facts.",
        "ollama-professional" => "Rewrite the text in a professional tone.",
        "ollama-shorter" => "Shorten the supplied text while preserving the main points.",
        "ollama-translate" => "Translate the supplied text as requested.",
        "ollama-tweet" => "Rewrite the text as a concise post of at most 280 characters.",
        _ => return None,
    })
}

fn edit_key(arg: &str) -> Option<&'static str> {
    let key = match arg {
        "codeexplain" => "code-explain",
        "fix" => "fix-spelling-grammar",
        "improve" => "improve-writing",
        "imagedescribe" => "image-describe",
        "imagetotext" => "image-to-text",
        "browsersummarize" => "browser-summarize",
        value => value,
    };
    include!("ollama_commands.rs")
        .iter()
        .copied()
        .find(|command| {
            command.strip_prefix("ollama-") == Some(key) && instruction(command).is_some()
        })
}

pub async fn handle(
    port: &Port,
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if operation == SEARCH {
        return Ok(sdk::unchanged());
    }
    if operation == RUN {
        state["prefs"] = json!({});
        for key in [
            "ollamaEndpoint",
            "ollamaApiKey",
            "ollamaResultViewInput",
            "ollamaResultViewInputFallback",
            "ollamaChatHistoryMessagesNumber",
        ] {
            state["prefs"][key] = payload["preferences"][key].clone();
        }
        state["args"] = payload["argumentValues"].clone();
    }
    let prefs = state["prefs"].clone();
    let args = state["args"].clone();
    let verb = text(route, "verb");
    let data = &route["data"];
    let values = &payload["formValues"];
    match verb {
        "copy" | "paste" => {
            return clipboard(ctx, data.as_str().unwrap_or_default(), verb == "paste").await
        }
        "docs" => {
            return open(
                ctx,
                &http::link(crate::registry::DOCS).expect("fixed MCP documentation URL"),
            )
            .await
        }
        _ => {}
    }
    if command == "ollama-mcp-server" {
        let mut view = View::default();
        view.global("Open MCP Registry Documentation", "docs", Value::Null);
        return Ok(view.detail(state,title(command),
            "Browse public server listings with Model Context Protocol Registry. Connecting tools or launching MCP servers from Ollama requires a separate MCP client."));
    }
    let mut settings = sdk::read_store(ctx, FILE).await?;
    let edit = edit_key(text(&args, "command"));
    let endpoint = text(&settings, "endpoint");
    if command == "ollama-configure" {
        if verb == "save-endpoint" {
            let proposed = http::base(text(values, "endpoint"))?;
            let response = Ollama::new(&port.client, &prefs, proposed.as_str())?
                .get("version")
                .await?;
            let version = text(&response, "version");
            if version.is_empty() {
                return Err("The server did not return an Ollama version.".into());
            }
            update(ctx, "endpoint", json!(proposed.as_str())).await?;
            let mut view = View::default();
            view.global("Edit Server URL", "back", Value::Null);
            return Ok(view.detail(
                state,
                title(command),
                &format!("Connected to Ollama {version}."),
            ));
        }
        let endpoint = nonempty(endpoint, nonempty(text(&prefs, "ollamaEndpoint"), DEFAULT));
        return Ok(View::default().form(
            state,
            title(command),
            vec![ui::input("endpoint", "Server URL", endpoint, true)],
            "Verify and Save",
            "save-endpoint",
        ));
    }
    let api = Ollama::new(&port.client, &prefs, endpoint)?;
    if command == "ollama-global-settings" || command == "ollama-edit-command" {
        if command == "ollama-edit-command" && edit.is_none() {
            return Ok(View::default().detail(
                state,
                title(command),
                "Choose a supported command in the launcher arguments.",
            ));
        }
        let key = edit.unwrap_or("global");
        if verb == "save-defaults" || verb == "reset-defaults" {
            let model = text(values, "model").trim();
            let keep_alive = text(values, "keepAlive").trim();
            let think = text(values, "think").trim();
            if model.len() > 240
                || keep_alive.len() > 32
                || !matches!(think, "" | "none" | "low" | "medium" | "high" | "true")
            {
                return Err("Enter valid model settings.".into());
            }
            let entry = if verb == "reset-defaults" {
                Value::Null
            } else {
                json!({"model":model,"keepAlive":keep_alive,"think":think})
            };
            settings = update(ctx, key, entry).await?;
        }
        let installed = api.list(false).await?;
        return Ok(settings_view(state, command, &settings[key], &installed));
    }
    if command == "ollama-models" || command == "ollama-ps" {
        return models(&api, ctx, command, verb, data, values, state).await;
    }
    if command == "ollama-custom-create" {
        if verb == "save-custom" {
            let name = text(values, "name").trim();
            let prompt = text(values, "prompt").trim();
            let model = text(values, "model").trim();
            if name.is_empty()
                || name.len() > 80
                || prompt.is_empty()
                || prompt.len() > 12_000
                || model.len() > 240
            {
                return Err(
                    "Enter a template name, a prompt within 12 KB and an optional model name."
                        .into(),
                );
            }
            update_template(ctx, name, json!({"prompt":prompt,"model":model})).await?;
            return Ok(View::default().detail(
                state,
                title(command),
                &format!("Saved template '{name}'. Choose it in Run Custom Command."),
            ));
        }
        return Ok(View::default().form(
            state,
            title(command),
            vec![
                ui::input("name", "Template Name", "", true),
                ui::area(
                    "prompt",
                    "Prompt Template ({selection} for input)",
                    "",
                    true,
                ),
                ui::input("model", "Model", "", false),
            ],
            "Save Template",
            "save-custom",
        ));
    }
    if command == "ollama-custom-command" && verb == "template" {
        state["template"] = data.clone();
    }
    let template_name = text(state, "template");
    let template = &settings["templates"][template_name];
    let preferred = nonempty(
        text(template, "model"),
        nonempty(
            text(&args, "model"),
            nonempty(
                text(&settings[command], "model"),
                text(&settings["global"], "model"),
            ),
        ),
    );
    let picture = matches!(command, "ollama-image-to-text" | "ollama-image-describe");
    if verb == "send" {
        let input = text(values, "prompt").trim();
        let model = resolve_model(&api, nonempty(text(values, "model"), preferred)).await?;
        let template = nonempty(text(template, "prompt"), text(&args, "prompt"));
        let mut instructions = instruction(command).unwrap_or("").to_owned();
        if command == "ollama-translate" {
            let from = nonempty(text(values, "source"), "auto-detect");
            let to = text(values, "target").trim();
            if to.is_empty() || to.len() > 128 || from.len() > 128 {
                return Err("Enter a target language.".into());
            }
            instructions = format!("Translate from {from} into {to}. Return only the translation.");
        }
        let prompt = if command == "ollama-custom-command" && !template.is_empty() {
            if template.contains("{browser-tab") || template.contains("{image}") {
                return Err(
                    "Use supplied text for web pages and the image commands for clipboard images."
                        .into(),
                );
            }
            if template.contains("{selection}") {
                template.replace("{selection}", input)
            } else {
                format!("{template}\n\n{input}")
            }
        } else {
            input.to_owned()
        };
        if (prompt.trim().is_empty() && !picture) || prompt.len() > 24_000 {
            return Err("Enter text within 24 KB.".into());
        }
        let mut user = json!({"role":"user","content":prompt});
        if picture {
            let image = host(ctx, "host.clipboard.read", json!({"format":"image"})).await?;
            let encoded = text(&image, "data");
            if !matches!(text(&image, "mimeType"), "image/png" | "image/jpeg")
                || encoded.is_empty()
                || encoded.len() > 4_000_000
                || !encoded
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
            {
                return Err("Copy a PNG or JPEG image up to 3 MB to the clipboard.".into());
            }
            user["images"] = json!([encoded]);
        }
        let mut messages = if command == "ollama-chat" && state["chatModel"] == model.as_str() {
            state["history"].as_array().cloned().unwrap_or_default()
        } else {
            vec![]
        };
        let limit = text(&prefs, "ollamaChatHistoryMessagesNumber")
            .parse::<usize>()
            .unwrap_or(20)
            .clamp(0, 32);
        let limit = limit - limit % 2;
        messages.drain(..messages.len().saturating_sub(limit));
        messages.push(user);
        let mut request_messages = messages.clone();
        if !instructions.is_empty() {
            request_messages.insert(0, json!({"role":"system","content":instructions}));
        }
        let mut body = json!({"model":model,"messages":request_messages,"stream":false});
        let keep_alive = nonempty(
            text(&settings[command], "keepAlive"),
            text(&settings["global"], "keepAlive"),
        );
        if !keep_alive.is_empty() {
            body["keep_alive"] = json!(keep_alive);
        }
        match nonempty(
            text(&settings[command], "think"),
            text(&settings["global"], "think"),
        ) {
            "low" | "medium" | "high" => {
                body["think"] = json!(nonempty(
                    text(&settings[command], "think"),
                    text(&settings["global"], "think")
                ))
            }
            "true" => body["think"] = json!(true),
            "none" => body["think"] = json!(false),
            _ => {}
        }
        if command == "ollama-custom-command" {
            custom_options(text(&args, "parameters"), &mut body)?;
        }
        let response = api.write(Method::POST, "chat", body, LONG_REQUEST).await?;
        let answer: String = response["message"]["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Ollama returned no response text.")?
            .chars()
            .take(32_000)
            .collect();
        state["activeModel"] = json!(model);
        if command == "ollama-chat" {
            messages.push(json!({"role":"assistant","content":answer}));
            state["chatModel"] = json!(model);
            state["history"] = json!(messages);
        }
        let mut view = View::default();
        view.global("Copy Response", "copy", json!(answer));
        view.global("Paste Response in Active App", "paste", json!(answer));
        view.global(
            if command == "ollama-chat" {
                "Continue Chat"
            } else {
                "Back"
            },
            "back",
            Value::Null,
        );
        return Ok(view.detail(state, title(command), &answer));
    }
    if verb == "clear" {
        state["history"] = Value::Null;
    }
    let input = if verb == "source" {
        read_text(
            ctx,
            data.as_str().unwrap_or("selection"),
            prefs["ollamaResultViewInputFallback"] == true,
        )
        .await?
    } else {
        String::new()
    };
    Ok(prompt_view(
        state, command, &args, &settings, &prefs, preferred, &input,
    ))
}

async fn resolve_model(api: &Ollama<'_>, model: &str) -> Result<String, String> {
    let model = if model.trim().is_empty() {
        api.list(false)
            .await?
            .iter()
            .map(model_name)
            .find(|name| !name.is_empty())
            .ok_or("Install a model on the Ollama server first.")?
            .to_owned()
    } else {
        model.trim().to_owned()
    };
    if model.len() > 240 || model.chars().any(char::is_control) {
        return Err("Enter a valid Ollama model name.".into());
    }
    Ok(model)
}

async fn read_text(ctx: &ExtensionContext, source: &str, fallback: bool) -> Result<String, String> {
    let selection = source != "clipboard";
    let read = |selection| async move {
        let result = if selection {
            host(ctx, "host.selection.read", json!({"kind":"text"})).await
        } else {
            host(ctx, "host.clipboard.read", json!({"format":"text"})).await
        };
        result.map(|value| {
            value
                .as_str()
                .unwrap_or_else(|| text(&value, "text"))
                .trim()
                .chars()
                .take(6000)
                .collect::<String>()
        })
    };
    let first = read(selection).await;
    if first.as_ref().is_ok_and(|text| !text.is_empty()) {
        return first;
    }
    if fallback {
        let second = read(!selection).await?;
        if !second.is_empty() {
            return Ok(second);
        }
    }
    Err("No text was available from the selected input source.".into())
}

fn prompt_view(
    state: &mut Value,
    command: &str,
    args: &Value,
    settings: &Value,
    prefs: &Value,
    preferred: &str,
    input: &str,
) -> Value {
    let mut view = View::default();
    let picture = matches!(command, "ollama-image-to-text" | "ollama-image-describe");
    let prompt_label = match command {
        "ollama-browser-summarize" => "Web Page Text",
        "ollama-chat" => "Message",
        "ollama-image-to-text" | "ollama-image-describe" => "Image Instructions (optional)",
        _ => "Text",
    };
    let model = nonempty(text(state, "activeModel"), preferred);
    let mut fields = vec![
        ui::input(
            "model",
            "Model (blank uses the first installed model)",
            model,
            false,
        ),
        ui::area(
            "prompt",
            prompt_label,
            input,
            !picture && command != "ollama-custom-command",
        ),
    ];
    if command == "ollama-translate" {
        fields.push(ui::input(
            "source",
            "Source Language",
            text(args, "source"),
            false,
        ));
        fields.push(ui::input(
            "target",
            "Target Language",
            text(args, "target"),
            true,
        ));
    }
    if !picture {
        let sources = if prefs["ollamaResultViewInput"] == "Clipboard" {
            [
                ("Use Clipboard Text", "clipboard"),
                ("Use Selected Text", "selection"),
            ]
        } else {
            [
                ("Use Selected Text", "selection"),
                ("Use Clipboard Text", "clipboard"),
            ]
        };
        for (label, source) in sources {
            view.global(label, "source", json!(source));
        }
    }
    if command == "ollama-chat" && state["history"].is_array() {
        view.global("Clear Chat History", "clear", Value::Null);
    }
    if command == "ollama-custom-command" {
        if let Some(templates) = settings["templates"].as_object() {
            for name in templates.keys().take(20) {
                view.global(&format!("Use Template: {name}"), "template", json!(name));
            }
        }
    }
    view.form(
        state,
        title(command),
        fields,
        if picture {
            "Analyze Clipboard Image"
        } else {
            "Send to Ollama"
        },
        "send",
    )
}

async fn update(ctx: &ExtensionContext, key: &str, value: Value) -> CoreResult {
    let key = key.to_owned();
    sdk::update_store(ctx, FILE, move |settings| {
        settings[key] = value;
        Ok(())
    })
    .await
}

async fn update_template(ctx: &ExtensionContext, name: &str, value: Value) -> Result<(), String> {
    let name = name.to_owned();
    sdk::update_store(ctx, FILE, move |settings| {
        if settings["templates"].is_null() {
            settings["templates"] = json!({});
        }
        let templates = settings["templates"]
            .as_object_mut()
            .ok_or("Invalid template settings.")?;
        if templates.len() >= 20 && !templates.contains_key(&name) {
            return Err("The template limit is 20.".into());
        }
        templates.insert(name, value);
        Ok(())
    })
    .await?;
    Ok(())
}

fn settings_view(state: &mut Value, command: &str, settings: &Value, installed: &[Value]) -> Value {
    let mut view = View::default();
    view.global("Reset Defaults", "reset-defaults", Value::Null);
    let mut fields = vec![
        ui::input("model", "Default Model", text(settings, "model"), false),
        ui::input(
            "keepAlive",
            "Keep Alive (for example, 5m)",
            text(settings, "keepAlive"),
            false,
        ),
        ui::input(
            "think",
            "Thinking (none, low, medium, high, true)",
            text(settings, "think"),
            false,
        ),
    ];
    let names = installed
        .iter()
        .map(model_name)
        .filter(|name| !name.is_empty())
        .take(16)
        .collect::<Vec<_>>()
        .join(", ");
    if !names.is_empty() {
        fields.push(ui::node(
            "Form.Description",
            json!({"title":"Installed Models","text":ui::clean(&names,450)}),
            vec![],
        ));
    }
    view.form(
        state,
        title(command),
        fields,
        "Save Settings",
        "save-defaults",
    )
}

fn custom_options(raw: &str, body: &mut Value) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Ok(());
    }
    if raw.len() > 2000 {
        return Err("Custom parameters exceed 2 KB.".into());
    }
    let parameters: Value =
        serde_json::from_str(raw).map_err(|_| "Custom parameters must be JSON.")?;
    if !parameters.is_object() {
        return Err("Custom parameters must be a JSON object.".into());
    }
    let temperature = parameters["creativity"]
        .as_f64()
        .or_else(|| text(&parameters, "creativity").parse::<f64>().ok());
    if let Some(value) = temperature.filter(|value| (0.0..=2.0).contains(value)) {
        body["options"] = json!({"temperature":value});
    }
    if let Some(value) = parameters["keep_alive"]
        .as_str()
        .filter(|value| value.len() <= 32)
    {
        body["keep_alive"] = json!(value);
    }
    match text(&parameters, "thinking") {
        "low" | "medium" | "high" => body["think"] = parameters["thinking"].clone(),
        "none" => body["think"] = json!(false),
        _ => {}
    }
    Ok(())
}

async fn models(
    api: &Ollama<'_>,
    ctx: &ExtensionContext,
    command: &str,
    verb: &str,
    data: &Value,
    values: &Value,
    state: &mut Value,
) -> CoreResult {
    let model = data.as_str().unwrap_or_default();
    let running = command == "ollama-ps";
    match verb {
        "show-model" => {
            let info = api
                .write(Method::POST, "show", json!({"model":model}), None)
                .await?;
            let mut view = View::default();
            view.global("Back", "back", Value::Null);
            let details = serde_json::to_string_pretty(&info["details"]).unwrap_or_default();
            let capabilities = info["capabilities"].to_string();
            return Ok(view.detail(
                state,
                model,
                &format!("Capabilities: {capabilities}\n\n{details}"),
            ));
        }
        "pull-form" => {
            let mut view = View::default();
            view.global("Back", "back", Value::Null);
            return Ok(view.form(
                state,
                title(command),
                vec![ui::input("model", "Model to Download", "", true)],
                "Download Model",
                "pull",
            ));
        }
        "pull" => {
            let model = text(values, "model").trim();
            if model.is_empty() || model.len() > 240 || model.chars().any(char::is_control) {
                return Err("Enter a model name.".into());
            }
            if !confirm(
                ctx,
                "Download Ollama Model",
                &format!("Download {model} to the configured Ollama server?"),
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            api.write(
                Method::POST,
                "pull",
                json!({"model":model,"stream":false}),
                LONG_REQUEST,
            )
            .await?;
        }
        "delete" | "unload" => {
            let question = if verb == "delete" {
                format!("Delete {model} from the configured Ollama server?")
            } else {
                format!("Unload {model} from memory on the configured Ollama server?")
            };
            if !confirm(ctx, "Change Ollama Model", &question).await? {
                return Ok(sdk::unchanged());
            }
            if verb == "delete" {
                api.write(Method::DELETE, "delete", json!({"model":model}), None)
                    .await?;
            } else {
                api.write(
                    Method::POST,
                    "generate",
                    json!({"model":model,"keep_alive":0,"stream":false}),
                    None,
                )
                .await?;
            }
        }
        _ => {}
    }
    let mut view = View::default();
    let mut items = Vec::new();
    for model in api.list(running).await?.iter().take(200) {
        let name = model_name(model);
        if name.is_empty() || name.len() > 240 {
            continue;
        }
        let size = model["size"]
            .as_u64()
            .map(|bytes| format!("{:.2} GB", bytes as f64 / 1_000_000_000.0))
            .unwrap_or_default();
        let mut actions = vec![
            view.action("Show Model Details", "show-model", json!(name)),
            view.action("Copy Model Name", "copy", json!(name)),
        ];
        actions.push(if running {
            view.action("Unload Model", "unload", json!(name))
        } else {
            view.action("Delete Model", "delete", json!(name))
        });
        items.push(view.row(name, &size, actions));
    }
    if !running {
        view.global("Download Model", "pull-form", Value::Null);
    }
    view.global("Refresh", "back", Value::Null);
    Ok(view.list(
        state,
        title(command),
        None,
        items,
        if running {
            "No running models"
        } else {
            "No installed models"
        },
    ))
}
