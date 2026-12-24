use crate::crypto::new_id;
use crate::http;
use crate::languages;
use crate::providers::{self, AI_PRESETS};
use crate::secret_store;
use crate::storage::{self, pref_bool, pref_str, SecretUpdate, BUILTIN_CATALOG};
use crate::ui::{controlled_field, description, form_dropdown, node, password_field, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

enum KeySource {
    Submitted,
    Stored,
    LegacyPref,
    None,
}

fn new_openai_draft() -> Value {
    let preset = &AI_PRESETS[0];
    json!({
        "id": new_id("ai"),
        "adapter": "openai-compatible",
        "preset": preset.id,
        "name": preset.name,
        "endpoint": preset.endpoint,
        "website": preset.website,
        "model": preset.model,
        "tokenLimitMode": preset.token_limit_mode,
        "jsonOutputMode": preset.json_output_mode,
        "wordResultMode": "translation",
        "enabled": true,
    })
}

fn new_tezbar_ai_draft() -> Value {
    json!({
        "id": new_id("ai"),
        "adapter": "tezbar-ai",
        "preset": "tezbar-ai",
        "name": "Tezbar AI",
        "endpoint": "",
        "website": "",
        "model": "host-action",
        "tokenLimitMode": "max-tokens",
        "jsonOutputMode": "prompt",
        "wordResultMode": "translation",
        "enabled": true,
    })
}

fn clear_form_state(state: &mut Value) {
    state["draft"] = Value::Null;
    state["persistedDraft"] = Value::Null;
    state["formStatus"] = Value::Null;
    state["originalOrigin"] = Value::Null;
    state["boundOrigin"] = Value::Null;
    state["secretFieldId"] = Value::Null;
    state["legacySource"] = Value::Null;
    state["hasStoredKey"] = json!(false);
    state["isNew"] = json!(false);
}

fn discard_secret_binding(state: &mut Value) {
    state["boundOrigin"] = Value::Null;
    state["secretFieldId"] = Value::Null;
    state["hasStoredKey"] = json!(false);
}

fn apply_step2_values(draft: &mut Value, values: &Value) {
    for key in ["model", "tokenLimitMode", "jsonOutputMode", "wordResultMode"] {
        if let Some(s) = values[key].as_str() {
            draft[key] = json!(s.trim());
        }
    }
    if let Some(obj) = draft.as_object_mut() {
        obj.remove("apiKey");
    }
}

fn apply_tezbar_values(draft: &mut Value, values: &Value) {
    for key in ["name", "wordResultMode"] {
        if let Some(s) = values[key].as_str() {
            draft[key] = json!(s.trim());
        }
    }
    if let Some(obj) = draft.as_object_mut() {
        obj.remove("apiKey");
    }
}

fn collect_manage_secrets(
    ctx: &ExtensionContext,
    prefs: &Value,
    draft: &Value,
    submitted_key: &str,
) -> Vec<String> {
    let mut raw: Vec<String> = providers::collect_preference_secrets(prefs);
    if !submitted_key.trim().is_empty() {
        raw.push(submitted_key.trim().to_string());
    }
    let id = draft["id"].as_str().unwrap_or("");
    if !id.is_empty() {
        let _guard = secret_store::lock();
        if let Ok(secrets) = secret_store::load_map(&ctx.paths.data_dir) {
            if let Some(entry) = secrets.providers.get(id) {
                if !entry.api_key.trim().is_empty() {
                    raw.push(entry.api_key.clone());
                }
            }
        }
    }
    http::collect_nonempty_secrets(raw.iter().map(String::as_str))
}

fn verify_bound_origin(state: &Value, values: &Value, draft: &Value) -> Result<(String, String), String> {
    let bound_origin = state["boundOrigin"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let secret_field_id = state["secretFieldId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if bound_origin.is_empty() || secret_field_id.is_empty() {
        return Err("Finalize the provider endpoint before testing, discovering, or saving".into());
    }
    if let Some(submitted_ep) = values.get("endpoint").and_then(Value::as_str) {
        let ep_origin = http::endpoint_origin(submitted_ep)
            .map_err(|_| "Endpoint origin changed or invalid; finalize endpoint first".to_string())?;
        if ep_origin != bound_origin {
            return Err("Endpoint origin changed; finalize the new endpoint before testing, discovering, or saving".into());
        }
    }
    if let Some(submitted_preset) = values.get("preset").and_then(Value::as_str) {
        if Some(submitted_preset) != draft["preset"].as_str() {
            return Err("Provider preset changed; finalize the endpoint before testing, discovering, or saving".into());
        }
    }
    let draft_ep = draft["endpoint"].as_str().unwrap_or("").trim();
    let draft_origin = http::endpoint_origin(draft_ep)?;
    if draft_origin != bound_origin {
        return Err("Endpoint origin changed; finalize the new endpoint before testing, discovering, or saving".into());
    }
    Ok((bound_origin, secret_field_id))
}

fn resolve_openai_credentials(
    ctx: &ExtensionContext,
    state: &Value,
    prefs: &Value,
    values: &Value,
    draft: &Value,
    require_model: bool,
) -> Result<(String, String, KeySource, Vec<String>), String> {
    let (bound_origin, secret_field_id) = verify_bound_origin(state, values, draft)?;

    let endpoint = draft["endpoint"].as_str().unwrap_or("").trim();
    if endpoint.is_empty() {
        return Err("API Base URL is required".into());
    }
    let parsed_ep = http::validate_endpoint_url(endpoint)?;
    let website = draft["website"].as_str().unwrap_or("");
    http::validate_optional_website_url(website)?;
    if require_model && draft["model"].as_str().unwrap_or("").trim().is_empty() {
        return Err("Model is required".into());
    }

    let is_loopback = http::is_loopback(&parsed_ep);
    // Read ONLY from the current origin-bound secret field ID.
    let submitted = values
        .get(&secret_field_id)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let redact_list = collect_manage_secrets(ctx, prefs, draft, submitted);

    let (api_key, source) = if !submitted.is_empty() {
        (submitted.to_string(), KeySource::Submitted)
    } else {
        let is_new = state["isNew"] == true;
        let orig_origin = state["originalOrigin"].as_str().unwrap_or("");
        let id = draft["id"].as_str().unwrap_or("");
        if !is_new && !orig_origin.is_empty() && orig_origin == bound_origin {
            let stored = {
                let _guard = secret_store::lock();
                let secrets = secret_store::load_map(&ctx.paths.data_dir)?;
                secrets.get_for_origin(id, &bound_origin).map(str::to_string)
            };
            match stored {
                Some(k) => (k, KeySource::Stored),
                None => (String::new(), KeySource::None),
            }
        } else if is_new && !orig_origin.is_empty() && orig_origin == bound_origin {
            match state["legacySource"].as_str() {
                Some("openai") => {
                    let k = pref_str(prefs, "openAIAPIKey");
                    if !k.is_empty() {
                        (k.to_string(), KeySource::LegacyPref)
                    } else {
                        (String::new(), KeySource::None)
                    }
                }
                Some("gemini") => {
                    let k = pref_str(prefs, "geminiAPIKey");
                    if !k.is_empty() {
                        (k.to_string(), KeySource::LegacyPref)
                    } else {
                        (String::new(), KeySource::None)
                    }
                }
                _ => (String::new(), KeySource::None),
            }
        } else {
            (String::new(), KeySource::None)
        }
    };

    if api_key.is_empty() && !is_loopback {
        let orig_origin = state["originalOrigin"].as_str().unwrap_or("");
        if !orig_origin.is_empty() && orig_origin != bound_origin {
            return Err("Endpoint origin changed; enter an API key for the new endpoint".into());
        }
        return Err("API key is required for non-loopback AI endpoints".into());
    }

    Ok((bound_origin, api_key, source, redact_list))
}

async fn test_draft(
    ctx: &ExtensionContext,
    draft: &Value,
    api_key: &str,
    redact_list: &[String],
) -> Result<String, String> {
    let from = languages::get_info("en");
    let to = languages::get_info("zh-CHS");
    let res = providers::query_ai_profile(ctx, draft, api_key, "Hello", from, to).await;
    if let Some(err) = res.error {
        return Err(http::redact_secrets(&err, redact_list));
    }
    if res.translation.trim().is_empty() {
        return Err("Provider returned an empty translation".into());
    }
    Ok(http::redact_secrets(
        &format!("Test succeeded: Hello -> {}", res.translation),
        redact_list,
    ))
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    match operation {
        "extension:run-command" => {
            state["screen"] = json!("list");
            state["query"] = json!("");
            state["notice"] = Value::Null;
            clear_form_state(state);
        }
        "extension:search-text-changed" => {
            state["query"] = json!(payload["searchText"].as_str().unwrap_or("").trim());
        }
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().unwrap_or("");
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            let verb = route["verb"].as_str().unwrap_or("");
            let data = &route["data"];
            let values = &payload["formValues"];

            match verb {
                "back" => {
                    state["screen"] = json!("list");
                    clear_form_state(state);
                }
                "add-openai" => {
                    let draft = new_openai_draft();
                    clear_form_state(state);
                    state["screen"] = json!("form-endpoint");
                    state["isNew"] = json!(true);
                    state["draft"] = draft.clone();
                    state["persistedDraft"] = draft;
                    state["originalOrigin"] = json!("");
                }
                "add-tezbar-ai" => {
                    let draft = new_tezbar_ai_draft();
                    clear_form_state(state);
                    state["screen"] = json!("form-tezbar");
                    state["isNew"] = json!(true);
                    state["draft"] = draft.clone();
                    state["persistedDraft"] = draft;
                    state["originalOrigin"] = json!("");
                }
                "import-legacy-openai" => {
                    let mut draft = new_openai_draft();
                    let ep = match pref_str(prefs, "openAIAPIURL") {
                        "" => "https://api.openai.com/v1",
                        u => u,
                    };
                    draft["name"] = json!("Legacy OpenAI");
                    draft["endpoint"] = json!(ep);
                    draft["model"] = json!(match pref_str(prefs, "openAIModel") {
                        "" => "gpt-5.4-mini",
                        m => m,
                    });
                    draft["tokenLimitMode"] = json!(if pref_bool(prefs, "forceMaxCompletionTokens", false) {
                        "max-completion-tokens"
                    } else {
                        "max-tokens"
                    });
                    draft["enabled"] = json!(false);
                    let origin = http::endpoint_origin(ep).unwrap_or_default();
                    let has_legacy = !origin.is_empty() && !pref_str(prefs, "openAIAPIKey").is_empty();
                    clear_form_state(state);
                    state["screen"] = json!("form-endpoint");
                    state["isNew"] = json!(true);
                    state["draft"] = draft.clone();
                    state["persistedDraft"] = draft;
                    state["originalOrigin"] = json!(origin);
                    state["legacySource"] = if has_legacy { json!("openai") } else { Value::Null };
                    state["formStatus"] = json!("Step 1: Confirm endpoint & origin before entering credentials.");
                }
                "import-legacy-gemini" => {
                    let mut draft = new_openai_draft();
                    let ep = "https://generativelanguage.googleapis.com/v1beta/openai";
                    draft["name"] = json!("Legacy Gemini");
                    draft["preset"] = json!("gemini");
                    draft["endpoint"] = json!(ep);
                    draft["model"] = json!(match pref_str(prefs, "geminiModel") {
                        "" => "gemini-2.5-flash",
                        m => m,
                    });
                    draft["enabled"] = json!(false);
                    let origin = http::endpoint_origin(ep).unwrap_or_default();
                    let has_legacy = !origin.is_empty() && !pref_str(prefs, "geminiAPIKey").is_empty();
                    clear_form_state(state);
                    state["screen"] = json!("form-endpoint");
                    state["isNew"] = json!(true);
                    state["draft"] = draft.clone();
                    state["persistedDraft"] = draft;
                    state["originalOrigin"] = json!(origin);
                    state["legacySource"] = if has_legacy { json!("gemini") } else { Value::Null };
                    state["formStatus"] = json!("Step 1: Confirm endpoint & origin before entering credentials.");
                }
                "edit" => {
                    let id = data.as_str().unwrap_or("");
                    let store = storage::read_migrated(ctx).await?;
                    let profile = store["providers"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|p| p["id"].as_str() == Some(id)))
                        .cloned()
                        .ok_or("AI provider not found")?;
                    let profile = storage::sanitize_ai_profile(profile);
                    clear_form_state(state);
                    state["isNew"] = json!(false);
                    state["draft"] = profile.clone();
                    state["persistedDraft"] = profile.clone();
                    if profile["adapter"] == "tezbar-ai" {
                        state["screen"] = json!("form-tezbar");
                        state["originalOrigin"] = json!("");
                    } else {
                        let orig_origin = http::endpoint_origin(profile["endpoint"].as_str().unwrap_or(""))
                            .unwrap_or_default();
                        state["screen"] = json!("form-endpoint");
                        state["originalOrigin"] = json!(orig_origin);
                    }
                }
                "preset" => {
                    if state["screen"] != "form-endpoint" {
                        return Err("Preset can only be changed during endpoint setup".into());
                    }
                    let preset_id = values["value"]
                        .as_str()
                        .or_else(|| values["preset"].as_str())
                        .unwrap_or("custom");
                    if let Some(p) = AI_PRESETS.iter().find(|p| p.id == preset_id) {
                        let mut draft = state["draft"].clone();
                        draft["preset"] = json!(p.id);
                        draft["name"] = json!(p.name);
                        draft["endpoint"] = json!(p.endpoint);
                        draft["website"] = json!(p.website);
                        draft["model"] = json!(p.model);
                        draft["tokenLimitMode"] = json!(p.token_limit_mode);
                        draft["jsonOutputMode"] = json!(p.json_output_mode);
                        if let Some(obj) = draft.as_object_mut() {
                            obj.remove("apiKey");
                        }
                        state["draft"] = draft;
                        discard_secret_binding(state);
                        state["legacySource"] = Value::Null;
                        state["formStatus"] = json!(format!(
                            "Loaded preset: {}. Finalize endpoint to enter an API key.",
                            p.name
                        ));
                    }
                }
                "reset-form" => {
                    if state["screen"] != "form-endpoint" {
                        return Err("Form reset is only available during endpoint setup".into());
                    }
                    let base = if state["isNew"] == true {
                        new_openai_draft()
                    } else {
                        storage::sanitize_ai_profile(state["persistedDraft"].clone())
                    };
                    state["draft"] = base;
                    discard_secret_binding(state);
                    state["legacySource"] = Value::Null;
                    state["formStatus"] = json!("Discarded unsaved endpoint edits.");
                }
                "finalize-endpoint" => {
                    if state["screen"] != "form-endpoint" {
                        return Err("Endpoint step is not active".into());
                    }
                    let mut draft = storage::sanitize_ai_profile(state["draft"].clone());
                    let name = values
                        .get("name")
                        .and_then(Value::as_str)
                        .or_else(|| draft["name"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if name.is_empty() {
                        return Err("Provider name is required".into());
                    }
                    let endpoint = values
                        .get("endpoint")
                        .and_then(Value::as_str)
                        .or_else(|| draft["endpoint"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if endpoint.is_empty() {
                        return Err("API Base URL is required".into());
                    }
                    let parsed_ep = http::validate_endpoint_url(&endpoint)?;
                    let website = values
                        .get("website")
                        .and_then(Value::as_str)
                        .or_else(|| draft["website"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    http::validate_optional_website_url(&website)?;

                    let finalized_origin = parsed_ep.origin().ascii_serialization();
                    draft["name"] = json!(name);
                    draft["endpoint"] = json!(endpoint.trim_end_matches('/'));
                    draft["website"] = json!(website);
                    if let Some(obj) = draft.as_object_mut() {
                        obj.remove("apiKey");
                    }

                    let orig_origin = state["originalOrigin"].as_str().unwrap_or("");
                    let same_origin = !orig_origin.is_empty() && orig_origin == finalized_origin;
                    let is_new = state["isNew"] == true;
                    let has_stored = if !is_new && same_origin {
                        let id = draft["id"].as_str().unwrap_or("");
                        let _guard = secret_store::lock();
                        secret_store::load_map(&ctx.paths.data_dir)?
                            .has_for_origin(id, &finalized_origin)
                    } else {
                        false
                    };
                    if !same_origin {
                        state["legacySource"] = Value::Null;
                    }

                    state["draft"] = draft;
                    state["boundOrigin"] = json!(finalized_origin);
                    state["secretFieldId"] = json!(new_id("apiKey"));
                    state["hasStoredKey"] = json!(has_stored);
                    state["screen"] = json!("form-credentials");
                    state["formStatus"] = if is_new && same_origin && state["legacySource"].is_string() {
                        json!("Endpoint confirmed for legacy import. Review model and save.")
                    } else {
                        Value::Null
                    };
                }
                "edit-endpoint" => {
                    if state["screen"] != "form-credentials" {
                        return Err("Credential step is not active".into());
                    }
                    discard_secret_binding(state);
                    // Discard any unsaved Step 2 credential/model edits when returning to endpoint setup.
                    if state["persistedDraft"].is_object() {
                        let mut restored = storage::sanitize_ai_profile(state["persistedDraft"].clone());
                        for key in ["name", "endpoint", "website", "preset"] {
                            if let Some(v) = state["draft"].get(key) {
                                restored[key] = v.clone();
                            }
                        }
                        state["draft"] = restored;
                    }
                    state["screen"] = json!("form-endpoint");
                    state["formStatus"] = json!("Edit endpoint and finalize before entering an API key.");
                }
                "reset-credentials" => {
                    if state["screen"] != "form-credentials" {
                        return Err("Credential step is not active".into());
                    }
                    let mut draft = storage::sanitize_ai_profile(state["draft"].clone());
                    let persisted = &state["persistedDraft"];
                    for key in ["model", "tokenLimitMode", "jsonOutputMode", "wordResultMode"] {
                        if let Some(v) = persisted.get(key) {
                            draft[key] = v.clone();
                        }
                    }
                    state["draft"] = draft;
                    state["secretFieldId"] = json!(new_id("apiKey"));
                    state["formStatus"] = json!("Cleared credential draft and rotated secret field.");
                }
                "test-provider" => {
                    if state["screen"] == "form-tezbar" {
                        let mut draft = state["draft"].clone();
                        apply_tezbar_values(&mut draft, values);
                        state["draft"] = draft.clone();
                        match test_draft(ctx, &draft, "", &[]).await {
                            Ok(msg) => state["formStatus"] = json!(msg),
                            Err(err) => state["formStatus"] = json!(format!("Test failed: {err}")),
                        }
                    } else if state["screen"] == "form-credentials" {
                        let mut draft = state["draft"].clone();
                        verify_bound_origin(state, values, &draft)?;
                        apply_step2_values(&mut draft, values);
                        let outcome = match resolve_openai_credentials(ctx, state, prefs, values, &draft, true) {
                            Ok((_, api_key, _, redact_list)) => {
                                state["draft"] = draft.clone();
                                test_draft(ctx, &draft, &api_key, &redact_list)
                                    .await
                                    .map_err(|e| http::redact_secrets(&e, &redact_list))
                            }
                            Err(err) => {
                                let secrets = collect_manage_secrets(ctx, prefs, &draft, "");
                                Err(http::redact_secrets(&err, &secrets))
                            }
                        };
                        match outcome {
                            Ok(msg) => state["formStatus"] = json!(msg),
                            Err(err) => state["formStatus"] = json!(format!("Test failed: {err}")),
                        }
                    } else {
                        return Err("Finalize the endpoint before testing the provider".into());
                    }
                }
                "discover-models" => {
                    if state["screen"] != "form-credentials" {
                        return Err("Finalize the endpoint before discovering models".into());
                    }
                    let mut draft = state["draft"].clone();
                    verify_bound_origin(state, values, &draft)?;
                    apply_step2_values(&mut draft, values);
                    let (outcome, redact_list) =
                        match resolve_openai_credentials(ctx, state, prefs, values, &draft, false) {
                            Ok((_, api_key, _, redact_list)) => {
                                state["draft"] = draft.clone();
                                let ep = draft["endpoint"].as_str().unwrap_or("");
                                (
                                    providers::fetch_openai_models(ep, &api_key, &redact_list).await,
                                    redact_list,
                                )
                            }
                            Err(err) => {
                                let secrets = collect_manage_secrets(ctx, prefs, &draft, "");
                                (Err(http::redact_secrets(&err, &secrets)), secrets)
                            }
                        };
                    match outcome {
                        Ok(models) => {
                            let preview = if models.is_empty() {
                                "No models returned".to_string()
                            } else {
                                models.into_iter().take(8).collect::<Vec<_>>().join(", ")
                            };
                            state["formStatus"] = json!(http::redact_secrets(
                                &format!("Discovered models: {preview}"),
                                &redact_list,
                            ));
                        }
                        Err(err) => {
                            let safe = http::redact_secrets(&err, &redact_list);
                            state["formStatus"] = json!(format!("Model discovery failed: {safe}"));
                        }
                    }
                }
                "save-test" | "save-only" => {
                    let expected_revision = (state["isNew"] != true)
                        .then(|| storage::profile_revision(&state["persistedDraft"]));
                    if state["screen"] == "form-tezbar" {
                        let mut draft = state["draft"].clone();
                        apply_tezbar_values(&mut draft, values);
                        if draft["name"].as_str().unwrap_or("").is_empty() {
                            return Err("Provider name is required".into());
                        }
                        if verb == "save-test" {
                            test_draft(ctx, &draft, "", &[]).await?;
                        }
                        storage::save_ai_profile(ctx, draft, expected_revision, SecretUpdate::Clear).await?;
                        state["screen"] = json!("list");
                        clear_form_state(state);
                        state["notice"] = json!("Saved AI provider");
                    } else if state["screen"] == "form-credentials" {
                        let mut draft = state["draft"].clone();
                        verify_bound_origin(state, values, &draft)?;
                        apply_step2_values(&mut draft, values);
                        let (origin, api_key, source, redact_list) =
                            resolve_openai_credentials(ctx, state, prefs, values, &draft, true)?;
                        if draft["name"].as_str().unwrap_or("").is_empty() {
                            return Err("Provider name is required".into());
                        }
                        let secret_update = match source {
                            KeySource::Submitted | KeySource::LegacyPref => SecretUpdate::Replace {
                                origin,
                                api_key: api_key.clone(),
                            },
                            KeySource::Stored => SecretUpdate::KeepIfOriginMatches {
                                expected_origin: origin,
                            },
                            KeySource::None => SecretUpdate::Clear,
                        };
                        if verb == "save-test" {
                            test_draft(ctx, &draft, &api_key, &redact_list)
                                .await
                                .map_err(|e| http::redact_secrets(&e, &redact_list))?;
                        }
                        storage::save_ai_profile(ctx, draft, expected_revision, secret_update).await?;
                        state["screen"] = json!("list");
                        clear_form_state(state);
                        state["notice"] = json!("Saved AI provider");
                    } else {
                        return Err("Finalize the endpoint before saving the provider".into());
                    }
                }
                "toggle" => {
                    storage::toggle_ai_profile(ctx, data.as_str().unwrap_or("")).await?;
                }
                "duplicate" => {
                    let source_id = data.as_str().unwrap_or("");
                    storage::duplicate_ai_profile(ctx, source_id, &new_id("ai")).await?;
                    state["notice"] = json!("Duplicated AI provider (disabled)");
                }
                "delete" => {
                    let id = data["id"].as_str().unwrap_or("");
                    let name = data["name"].as_str().unwrap_or("provider");
                    let expected_revision = data["revision"].as_u64().ok_or("Missing provider revision")?;
                    if storage::saved_profile_revision(ctx, id).await? != expected_revision {
                        return Err("AI provider changed. Reopen the provider to continue.".into());
                    }
                    if super::confirm_removal(
                        ctx,
                        &format!("Delete {name}?"),
                        "This removes the saved provider and its API key.",
                        "Delete",
                    )
                    .await?
                    {
                        storage::delete_ai_profile(ctx, id, expected_revision).await?;
                        state["notice"] = json!(format!("Deleted {name}"));
                    }
                }
                "move-up" => {
                    storage::move_provider(ctx, prefs, data.as_str().unwrap_or(""), -1).await?;
                }
                "move-down" => {
                    storage::move_provider(ctx, prefs, data.as_str().unwrap_or(""), 1).await?;
                }
                _ => return Err("Unknown Manage Providers action".into()),
            }
        }
        "extension:refresh-session" | "extension:dispose-session" => return Ok(sdk::unchanged()),
        _ => return Err("Unsupported operation".into()),
    }

    render(ctx, prefs, state).await
}

async fn render(ctx: &ExtensionContext, prefs: &Value, state: &mut Value) -> CoreResult {
    match state["screen"].as_str().unwrap_or("list") {
        "form-endpoint" => return Ok(render_endpoint_form(state)),
        "form-credentials" => return Ok(render_credentials_form(state)),
        "form-tezbar" => return Ok(render_tezbar_form(state)),
        _ => {}
    }

    let raw_store = storage::read(ctx).await?;
    let stripped_legacy = storage::store_has_legacy_api_keys(&raw_store);
    let store = storage::strip_legacy_plaintext_keys(ctx, raw_store).await?;
    if stripped_legacy && state["notice"].is_null() {
        state["notice"] = json!("Removed legacy plaintext API keys; re-enter keys in Edit Provider");
    }

    let secrets = storage::load_secrets_for_profiles(&ctx.paths.data_dir, &store, false)?;
    let order = storage::reconcile_provider_order(&store, prefs);
    let profiles = store["providers"].as_array().cloned().unwrap_or_default();
    let query = state["query"].as_str().unwrap_or("").to_lowercase();

    let mut view = View::default();
    let add_openai = view.action("Add OpenAI-Compatible Provider", "add-openai", Value::Null);
    let add_tezbar = view.action("Add Tezbar Host AI Provider", "add-tezbar-ai", Value::Null);

    let mut add_actions = vec![add_openai.clone(), add_tezbar.clone()];
    if !pref_str(prefs, "openAIAPIKey").is_empty() {
        add_actions.push(view.action(
            "Import Legacy OpenAI Settings",
            "import-legacy-openai",
            Value::Null,
        ));
    }
    if !pref_str(prefs, "geminiAPIKey").is_empty() {
        add_actions.push(view.action(
            "Import Legacy Gemini Settings",
            "import-legacy-gemini",
            Value::Null,
        ));
    }

    let mut rows = Vec::new();
    let total = order.len();
    for (idx, key) in order.iter().enumerate() {
        if let Some(def) = BUILTIN_CATALOG.iter().find(|d| d.key == key) {
            if !query.is_empty() && !def.label.to_lowercase().contains(&query) {
                continue;
            }
            let (explicit, implicit) = storage::builtin_enabled_status(def, prefs);
            let status_tag = if explicit {
                "Enabled".to_string()
            } else if let Some(via) = implicit {
                format!("Enabled via {via}")
            } else {
                "Disabled".to_string()
            };
            let mut actions = Vec::new();
            if idx > 0 {
                actions.push(view.action("Move Up", "move-up", json!(key)));
            }
            if idx + 1 < total {
                actions.push(view.action("Move Down", "move-down", json!(key)));
            }
            actions.extend(add_actions.iter().cloned());

            rows.push(node(
                "List.Item",
                json!({
                    "id": key,
                    "title": def.label,
                    "subtitle": if def.category == "dictionary" { "Dictionary" } else { "Translation" },
                    "accessories": [{"tag": "Built-in"}, {"tag": status_tag}],
                    "actionIds": actions,
                }),
                vec![],
            ));
        } else if let Some(id) = key.strip_prefix("ai:") {
            if let Some(profile) = profiles.iter().find(|p| p["id"].as_str() == Some(id)) {
                let name = profile["name"].as_str().unwrap_or("AI Provider");
                let model = profile["model"].as_str().unwrap_or("");
                let adapter = profile["adapter"].as_str().unwrap_or("openai-compatible");
                if !query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !model.to_lowercase().contains(&query)
                {
                    continue;
                }
                let enabled = profile["enabled"] == true;
                let mut actions = vec![
                    view.action("Edit Provider", "edit", json!(id)),
                    view.action(
                        if enabled { "Disable Provider" } else { "Enable Provider" },
                        "toggle",
                        json!(id),
                    ),
                    view.action("Duplicate Provider", "duplicate", json!(id)),
                ];
                if idx > 0 {
                    actions.push(view.action("Move Up", "move-up", json!(key)));
                }
                if idx + 1 < total {
                    actions.push(view.action("Move Down", "move-down", json!(key)));
                }
                actions.push(view.destructive_action(
                    "Delete Provider",
                    "delete",
                    json!({"id": id, "name": name, "revision": storage::profile_revision(profile)}),
                ));
                actions.extend(add_actions.iter().cloned());

                let mut accessories = vec![
                    json!({"tag": "AI Provider"}),
                    json!({"tag": if enabled { "Enabled" } else { "Disabled" }}),
                ];
                if adapter != "tezbar-ai" {
                    let ep = profile["endpoint"].as_str().unwrap_or("");
                    if let Ok(parsed) = http::validate_endpoint_url(ep) {
                        let origin = parsed.origin().ascii_serialization();
                        if !http::is_loopback(&parsed) && !secrets.has_for_origin(id, &origin) {
                            accessories.push(json!({"tag": "API Key Required"}));
                        }
                    }
                }

                rows.push(node(
                    "List.Item",
                    json!({
                        "id": key,
                        "title": name,
                        "subtitle": format!(
                            "{} · {}",
                            if adapter == "tezbar-ai" { "Tezbar AI" } else { "OpenAI-Compatible" },
                            model
                        ),
                        "accessories": accessories,
                        "actionIds": actions,
                    }),
                    vec![],
                ));
            }
        }
    }

    let placeholder = match state["notice"].as_str() {
        Some(n) if !n.is_empty() => format!("Search providers · {n}"),
        _ => "Search providers...".to_string(),
    };

    let children = if rows.is_empty() {
        vec![node(
            "List.EmptyView",
            json!({"title": "No Matching Providers", "description": "Add an AI provider or clear the filter."}),
            vec![],
        )]
    } else {
        vec![node("List.Section", json!({"title": "Providers"}), rows)]
    };

    Ok(view.finish(
        state,
        "Manage Providers",
        node(
            "List",
            json!({
                "searchText": state["query"].as_str().unwrap_or(""),
                "searchBarPlaceholder": placeholder,
                "__hasServerSearch": true,
                "filtering": false,
                "actionIds": add_actions,
            }),
            children,
        ),
    ))
}

fn render_endpoint_form(state: &mut Value) -> Value {
    let draft = state["draft"].clone();
    let form_status = state["formStatus"].as_str().map(str::to_string);
    let is_new = state["isNew"] == true;
    let mut view = View::default();

    let mut fields = Vec::new();
    if let Some(status) = form_status.as_deref().filter(|s| !s.is_empty()) {
        fields.push(description("Status", status));
    }
    fields.push(description(
        "Step 1 of 2",
        "Validate and bind the endpoint origin before entering an API key.",
    ));

    let preset_opts: Vec<(&str, &str)> = AI_PRESETS.iter().map(|p| (p.id, p.name)).collect();
    let preset_cb = view.route("preset", Value::Null);
    fields.push(form_dropdown(
        "preset",
        "Preset",
        draft["preset"].as_str().unwrap_or("custom"),
        &preset_opts,
        Some(&preset_cb),
    ));
    fields.push(controlled_field(
        "Form.TextField",
        "name",
        "Name",
        draft["name"].as_str().unwrap_or(""),
        true,
    ));
    fields.push(controlled_field(
        "Form.TextField",
        "endpoint",
        "API Base URL",
        draft["endpoint"].as_str().unwrap_or(""),
        true,
    ));
    fields.push(controlled_field(
        "Form.TextField",
        "website",
        "Website (Optional)",
        draft["website"].as_str().unwrap_or(""),
        false,
    ));

    let extra = vec![
        view.action("Reset Draft", "reset-form", Value::Null),
        view.action("Back to Providers", "back", Value::Null),
    ];

    let title = if is_new {
        "Add AI Provider — Endpoint"
    } else {
        "Edit AI Provider — Endpoint"
    };
    view.form(
        state,
        title,
        fields,
        ("Continue to Credentials & Model", "finalize-endpoint"),
        extra,
    )
}

fn render_credentials_form(state: &mut Value) -> Value {
    let has_saved_key = state["hasStoredKey"] == true || state["legacySource"].is_string();
    let draft = state["draft"].clone();
    let bound_origin = state["boundOrigin"].as_str().unwrap_or("");
    let secret_field_id = state["secretFieldId"].as_str().unwrap_or("apiKey-missing");
    let form_status = state["formStatus"].as_str().map(str::to_string);
    let is_new = state["isNew"] == true;
    let mut view = View::default();

    let mut fields = Vec::new();
    if let Some(status) = form_status.as_deref().filter(|s| !s.is_empty()) {
        fields.push(description("Status", status));
    }
    fields.push(description(
        "Bound Endpoint (Step 2 of 2)",
        &format!(
            "{} · Origin: {}",
            draft["endpoint"].as_str().unwrap_or(""),
            bound_origin
        ),
    ));

    let key_title = if has_saved_key {
        format!("API Key (Saved for {bound_origin} — leave blank to keep)")
    } else {
        format!("API Key (Bound to {bound_origin})")
    };
    fields.push(password_field(secret_field_id, &key_title, false, true));

    fields.push(controlled_field(
        "Form.TextField",
        "model",
        "Model",
        draft["model"].as_str().unwrap_or(""),
        true,
    ));
    fields.push(form_dropdown(
        "tokenLimitMode",
        "Token Parameter",
        draft["tokenLimitMode"].as_str().unwrap_or("max-tokens"),
        &[
            ("max-tokens", "max_tokens"),
            ("max-completion-tokens", "max_completion_tokens"),
        ],
        None,
    ));
    fields.push(form_dropdown(
        "wordResultMode",
        "Word & Term Results",
        draft["wordResultMode"].as_str().unwrap_or("translation"),
        &[
            ("translation", "Plain Translation"),
            ("dictionary", "AI-Generated Dictionary Entry"),
        ],
        None,
    ));
    fields.push(form_dropdown(
        "jsonOutputMode",
        "JSON Output",
        draft["jsonOutputMode"].as_str().unwrap_or("prompt"),
        &[
            ("prompt", "Prompt-Based JSON (Compatible)"),
            ("json-object", "Native JSON Object (If Supported)"),
        ],
        None,
    ));

    let extra = vec![
        view.action("Save Without Testing", "save-only", Value::Null),
        view.action("Test Provider", "test-provider", Value::Null),
        view.action("Discover Models", "discover-models", Value::Null),
        view.action("Change Endpoint", "edit-endpoint", Value::Null),
        view.action("Reset Credentials", "reset-credentials", Value::Null),
        view.action("Back to Providers", "back", Value::Null),
    ];

    let title = if is_new {
        "Add AI Provider — Credentials"
    } else {
        "Edit AI Provider — Credentials"
    };
    view.form(
        state,
        title,
        fields,
        ("Test & Save Provider", "save-test"),
        extra,
    )
}

fn render_tezbar_form(state: &mut Value) -> Value {
    let draft = state["draft"].clone();
    let form_status = state["formStatus"].as_str().map(str::to_string);
    let is_new = state["isNew"] == true;
    let mut view = View::default();

    let mut fields = Vec::new();
    if let Some(status) = form_status.as_deref().filter(|s| !s.is_empty()) {
        fields.push(description("Status", status));
    }
    fields.push(controlled_field(
        "Form.TextField",
        "name",
        "Name",
        draft["name"].as_str().unwrap_or(""),
        true,
    ));
    fields.push(form_dropdown(
        "wordResultMode",
        "Word & Term Results",
        draft["wordResultMode"].as_str().unwrap_or("translation"),
        &[
            ("translation", "Plain Translation"),
            ("dictionary", "AI-Generated Dictionary Entry"),
        ],
        None,
    ));

    let extra = vec![
        view.action("Save Without Testing", "save-only", Value::Null),
        view.action("Test Provider", "test-provider", Value::Null),
        view.action("Back to Providers", "back", Value::Null),
    ];
    let title = if is_new {
        "Add AI Provider"
    } else {
        "Edit AI Provider"
    };
    view.form(
        state,
        title,
        fields,
        ("Test & Save Provider", "save-test"),
        extra,
    )
}
