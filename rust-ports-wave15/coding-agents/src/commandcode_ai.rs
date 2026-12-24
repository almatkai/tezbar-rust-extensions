//! Command Code AI: the model list and the questions of the Command Code provider service.
use crate::{
    chats::{self, Service},
    kit,
    stream::Ask,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const ROOT: &str = "https://api.commandcode.ai/provider/v1";
const DEFAULT: &str = "deepseek/deepseek-v4-flash";
const NAME: &str = "Command Code";
const HOUR_MS: i64 = 3_600_000;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "refresh-models" {
        return chats::handle(Service::CommandCode, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let models = fetch(ctx, payload).await?;
    let count = models.len();
    Ok(sdk::no_view(&format!("{count} Command Code model{} available", if count == 1 { "" } else { "s" })))
}

/// The key from the settings, or the one the Command Code program saved after signing in.
async fn key(payload: &Value) -> String {
    let own = kit::preference(payload, "COMMANDCODE_API_KEY");
    if !own.is_empty() {
        return own;
    }
    let read = || {
        let file = kit::home()?.join(".commandcode").join("auth.json");
        if std::fs::metadata(&file).ok()?.len() > 64 * 1024 {
            return None;
        }
        let saved: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        Some(ui::text(&saved, "apiKey").trim().to_owned())
    };
    tokio::task::spawn_blocking(read).await.ok().flatten().unwrap_or_default()
}

pub async fn missing(payload: &Value) -> Option<(&'static str, &'static str)> {
    key(payload).await.is_empty().then_some((
        "Add your Command Code key",
        "Open the settings and paste an API key from Command Code Studio, or sign in with the Command Code program (cmd login).",
    ))
}

pub fn default_model(payload: &Value) -> String {
    match kit::preference(payload, "COMMANDCODE_MODEL") {
        model if model.is_empty() || model.len() > 200 => DEFAULT.into(),
        model => model,
    }
}

fn read(list: &Value) -> Vec<Value> {
    let model = |m: &Value| {
        let id = ui::text(m, "id");
        let name = ui::clean_line(ui::text(m, "name"), 120);
        let claude = kit::list(&m["supported_endpoints"]).iter().any(|e| e.as_str().is_some_and(|e| e.ends_with("/messages")));
        (!id.is_empty() && id.len() <= 200).then(|| json!({"id": id, "name": if name.is_empty() { id } else { &name }, "claude": claude}))
    };
    kit::list(&list["data"]).iter().filter_map(model).take(1000).collect()
}

async fn fetch(ctx: &ExtensionContext, payload: &Value) -> Result<Vec<Value>, String> {
    let mut request = web::Request::get(format!("{ROOT}/models")).timeout(8);
    let key = key(payload).await;
    if !key.is_empty() {
        request = request.bearer(&key);
    }
    let models = read(&request.json().await?);
    if models.is_empty() {
        return Err("Command Code sent no models. Your saved list was kept.".into());
    }
    let saved = models.clone();
    sdk::update_store(ctx, "models", move |store| {
        *store = json!({"at": kit::now_ms(), "list": saved});
        Ok(())
    })
    .await
    .map_err(|_| "The model list could not be saved")?;
    Ok(models)
}

/// `(id, title)` of the models to choose from, with a reason when the list may be old.
pub async fn model_choices(ctx: &ExtensionContext, payload: &Value) -> (Vec<(String, String)>, Option<String>) {
    let saved = sdk::read_store(ctx, "models").await.unwrap_or_default();
    let recent = saved["at"].as_i64().is_some_and(|at| (0..HOUR_MS).contains(&(kit::now_ms() - at)));
    let old = kit::list(&saved["list"]).to_vec();
    let (models, problem) = match recent && !old.is_empty() {
        true => (old, None),
        false => match fetch(ctx, payload).await {
            Ok(models) => (models, None),
            Err(reason) if old.is_empty() => (old, Some(format!("The model list could not be loaded: {reason}"))),
            Err(reason) => (old, Some(format!("This model list may be out of date: {reason}"))),
        },
    };
    let mut choices: Vec<_> = models.iter().map(|m| (ui::text(m, "id").to_owned(), ui::text(m, "name").to_owned())).collect();
    let default = default_model(payload);
    if !choices.iter().any(|(id, _)| *id == default) {
        choices.insert(0, (default.clone(), default));
    }
    (choices, problem)
}

fn request(key: String, model: &str, messages: Vec<Value>, claude: bool) -> Ask {
    let mut body = json!({"model": model, "messages": messages, "stream": true});
    let (path, headers) = if claude {
        body["max_tokens"] = json!(32_000);
        ("messages", vec![("x-api-key", key.clone()), ("anthropic-version", "2023-06-01".to_owned())])
    } else {
        ("chat/completions", vec![("Authorization", format!("Bearer {key}"))])
    };
    Ask { service: NAME, url: format!("{ROOT}/{path}"), headers, body, claude, secret: key }
}

pub async fn ask(ctx: &ExtensionContext, payload: &Value, model: &str, messages: Vec<Value>) -> Result<Ask, String> {
    let saved = sdk::read_store(ctx, "models").await.unwrap_or_default();
    let known = kit::list(&saved["list"]).iter().find(|m| m["id"] == model).map(|m| m["claude"] == true);
    let claude = known.unwrap_or_else(|| model.starts_with("claude"));
    Ok(request(key(payload).await, model, messages, claude))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_know_their_format() {
        let list = json!({"data": [
            {"id": "claude-x", "name": "Claude X", "supported_endpoints": ["/messages"]},
            {"id": "deepseek/v4", "supported_endpoints": ["/chat/completions"]},
            {"name": "no id"}, 7,
        ]});
        let models = read(&list);
        assert_eq!(models.len(), 2);
        assert_eq!((&models[0]["claude"], &models[1]["claude"], &models[1]["name"]), (&json!(true), &json!(false), &json!("deepseek/v4")));
        assert!(read(&json!("x")).is_empty());
    }

    #[test]
    fn requests_follow_the_format() {
        let claude = request("k".into(), "claude-x", vec![], true);
        assert!(claude.url.ends_with("/messages") && claude.body["max_tokens"] == 32_000);
        assert!(claude.headers.contains(&("x-api-key", "k".into())));
        let open = request("k".into(), "m", vec![], false);
        assert!(open.url.ends_with("/chat/completions") && open.body.get("max_tokens").is_none());
        assert_eq!(open.headers, [("Authorization", "Bearer k".to_owned())]);
        assert!(!open.body.to_string().contains("Bearer"));
    }

    #[test]
    fn an_empty_model_setting_falls_back() {
        assert_eq!(default_model(&json!({"preferences": {"COMMANDCODE_MODEL": " "}})), DEFAULT);
        assert_eq!(default_model(&json!({"preferences": {"COMMANDCODE_MODEL": "a/b"}})), "a/b");
    }
}
