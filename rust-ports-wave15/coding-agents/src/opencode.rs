//! OpenCode: reads which models an OpenCode Console workspace offers.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const CONFIG: &str = "https://opencode.ai/console/api/config";
const ZEN: &str = "https://opencode.ai/inference/openai/v1";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let key = kit::preference(payload, "apiKey");
    if key.is_empty() {
        return Err("Add an OpenCode Console API key in the extension settings first".into());
    }
    let reply = web::Request::get(CONFIG).bearer(&key).timeout(10).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("OpenCode rejected the API key. Check it in the extension settings.".into());
    }
    let config = reply.success()?.json()?;
    if !config["config"]["provider"].is_object() {
        return Err("OpenCode sent a workspace configuration Tezbar could not read".into());
    }
    let models = models(&config);
    if models.is_empty() {
        return Err("This OpenCode workspace has no paid models enabled. Your saved list was kept.".into());
    }
    let text = summary(&models);
    sdk::update_store(ctx, "models", move |store| {
        *store = json!({"at": kit::now_ms(), "models": models});
        Ok(())
    })
    .await
    .map_err(|_| "The model list could not be saved")?;
    Ok(sdk::no_view(&text))
}

/// The enabled paid models of the two OpenCode services in a workspace.
fn models(config: &Value) -> Vec<Value> {
    let mut found = vec![];
    for (name, provider) in config["config"]["provider"].as_object().into_iter().flatten() {
        let source = match name.as_str() {
            "opencode-go" => "Go",
            _ if ui::text(provider, "api").trim_end_matches('/') == ZEN => "Zen",
            _ => continue,
        };
        for (id, model) in provider["models"].as_object().into_iter().flatten() {
            let price = |side: &str| model["cost"][side].as_f64().unwrap_or(0.0);
            if model["disabled"] == true || price("input") + price("output") <= 0.0 {
                continue;
            }
            let id = model["id"].as_str().unwrap_or(id);
            let title = ui::clean_line(ui::text(model, "name"), 120);
            found.push(json!({
                "id": id, "source": source,
                "name": if title.is_empty() { id } else { &title },
                "context": model["limit"]["context"],
                "images": kit::list(&model["modalities"]["input"]).iter().any(|kind| kind == "image"),
                "tools": model["tool_call"] == true,
            }));
        }
    }
    found.sort_by_key(|m| (m["source"] != "Zen", ui::text(m, "name").to_lowercase()));
    found.truncate(1000);
    found
}

fn summary(models: &[Value]) -> String {
    let zen = models.iter().filter(|m| m["source"] == "Zen").count();
    let parts: Vec<String> = [(zen, "Zen"), (models.len() - zen, "Go")]
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, name)| format!("{count} {name}"))
        .collect();
    format!("Your workspace offers {} model{}", parts.join(" and "), if models.len() == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_enabled_paid_opencode_models_count() {
        let paid = json!({"input": 1, "output": 2});
        let config = json!({"config": {"provider": {
            "zen-of-any-name": {"api": format!("{ZEN}/"), "models": {
                "b": {"name": "Beta", "cost": paid, "modalities": {"input": ["text", "image"]}, "tool_call": true},
                "a": {"id": "real-a", "cost": paid},
                "free": {"cost": {"input": 0, "output": 0}},
                "off": {"cost": paid, "disabled": true},
            }},
            "opencode-go": {"models": {"g": {"name": "Го 👋", "cost": paid}}},
            "openai": {"api": "https://api.openai.com/v1", "models": {"x": {"cost": paid}}},
        }}});
        let found = models(&config);
        let names: Vec<&str> = found.iter().map(|m| ui::text(m, "name")).collect();
        assert_eq!(names, ["Beta", "real-a", "Го 👋"]);
        assert_eq!((&found[0]["images"], &found[1]["images"]), (&json!(true), &json!(false)));
        assert_eq!(summary(&found), "Your workspace offers 2 Zen and 1 Go models");
        assert_eq!(summary(&found[..1]), "Your workspace offers 1 Zen model");
        assert!(models(&json!([])).is_empty());
    }
}
