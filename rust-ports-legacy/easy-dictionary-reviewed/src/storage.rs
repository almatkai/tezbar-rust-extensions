use crate::http;
use crate::secret_store::{self, SecretMap};
use serde_json::{json, Value};
use std::{collections::HashSet, future::Future};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

pub const STORE_NAME: &str = "easydict";
const MAX_FAVORITES: usize = 500;
const MAX_CACHE_ENTRIES: usize = 100;
static PROVIDER_TRANSACTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn favorite_key(word: &str, from_lang: &str, to_lang: &str) -> String {
    format!("{word}\0{from_lang}\0{to_lang}")
}

#[derive(Clone, Copy, Debug)]
pub struct BuiltinDef {
    pub key: &'static str,
    pub id: &'static str,
    pub category: &'static str,
    pub label: &'static str,
    pub pref_key: &'static str,
    pub default_enabled: bool,
    pub default_order_idx: usize,
}

pub const BUILTIN_CATALOG: &[BuiltinDef] = &[
    BuiltinDef { key: "builtin:dictionary:Youdao", id: "youdao-dict", category: "dictionary", label: "Youdao Dictionary", pref_key: "enableYoudaoDictionary", default_enabled: true, default_order_idx: 0 },
    BuiltinDef { key: "builtin:dictionary:Linguee", id: "linguee-dict", category: "dictionary", label: "Linguee Dictionary", pref_key: "enableLingueeDictionary", default_enabled: true, default_order_idx: 1 },
    BuiltinDef { key: "builtin:translation:DeepL", id: "deepl", category: "translation", label: "DeepL Translate", pref_key: "enableDeepLTranslate", default_enabled: false, default_order_idx: 2 },
    BuiltinDef { key: "builtin:translation:DeepLX", id: "deeplx", category: "translation", label: "DeepLX Translate", pref_key: "enableDeepLXTranslate", default_enabled: true, default_order_idx: 3 },
    BuiltinDef { key: "builtin:translation:Google", id: "google", category: "translation", label: "Google Translate", pref_key: "enableGoogleTranslate", default_enabled: false, default_order_idx: 4 },
    BuiltinDef { key: "builtin:translation:Bing", id: "bing", category: "translation", label: "Bing Translate", pref_key: "enableBingTranslate", default_enabled: true, default_order_idx: 5 },
    BuiltinDef { key: "builtin:translation:Apple", id: "apple", category: "translation", label: "Apple Translate", pref_key: "enableAppleTranslate", default_enabled: false, default_order_idx: 6 },
    BuiltinDef { key: "builtin:translation:Baidu", id: "baidu", category: "translation", label: "Baidu Translate", pref_key: "enableBaiduTranslate", default_enabled: false, default_order_idx: 7 },
    BuiltinDef { key: "builtin:translation:Tencent", id: "tencent", category: "translation", label: "Tencent Translate", pref_key: "enableTencentTranslate", default_enabled: false, default_order_idx: 8 },
    BuiltinDef { key: "builtin:translation:Volcano", id: "volcano", category: "translation", label: "Volcano Translate", pref_key: "enableVolcanoTranslate", default_enabled: false, default_order_idx: 9 },
    BuiltinDef { key: "builtin:translation:Youdao", id: "youdao-trans", category: "translation", label: "Youdao Translate", pref_key: "enableYoudaoTranslate", default_enabled: false, default_order_idx: 10 },
    BuiltinDef { key: "builtin:translation:Caiyun", id: "caiyun", category: "translation", label: "Caiyun Translate", pref_key: "enableCaiyunTranslate", default_enabled: false, default_order_idx: 11 },
];

pub fn pref_bool(prefs: &Value, key: &str, default: bool) -> bool {
    match prefs.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => default,
    }
}

pub fn pref_str<'a>(prefs: &'a Value, key: &str) -> &'a str {
    prefs.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

pub fn builtin_enabled_status(def: &BuiltinDef, prefs: &Value) -> (bool, Option<&'static str>) {
    let explicit = pref_bool(prefs, def.pref_key, def.default_enabled);
    if explicit {
        return (true, None);
    }
    if def.id == "youdao-trans" && pref_bool(prefs, "enableYoudaoDictionary", true) {
        return (false, Some("Youdao Dictionary"));
    }
    if def.id == "deepl"
        && pref_bool(prefs, "enableLingueeDictionary", true)
        && !pref_str(prefs, "deepLAuthKey").is_empty()
    {
        return (false, Some("Linguee"));
    }
    (false, None)
}

pub fn ai_provider_key(profile: &Value) -> String {
    format!("ai:{}", profile["id"].as_str().unwrap_or(""))
}

pub fn reconcile_provider_order(store: &Value, prefs: &Value) -> Vec<String> {
    let mut available: Vec<String> = BUILTIN_CATALOG.iter().map(|b| b.key.to_string()).collect();
    if let Some(profiles) = store["providers"].as_array() {
        for p in profiles {
            if let Some(id) = p["id"].as_str().filter(|s| !s.is_empty()) {
                available.push(format!("ai:{id}"));
            }
        }
    }
    let available_set: HashSet<String> = available.iter().cloned().collect();

    let mut ordered = Vec::new();
    let mut seen = HashSet::new();

    if let Some(saved) = store["providerOrder"].as_array() {
        for item in saved {
            if let Some(key) = item.as_str() {
                if available_set.contains(key) && seen.insert(key.to_string()) {
                    ordered.push(key.to_string());
                }
            }
        }
    } else {
        // Initialize from servicesOrder preference if present
        let raw_order = pref_str(prefs, "servicesOrder");
        if !raw_order.is_empty() {
            for token in raw_order.split(',') {
                let norm = token.trim().to_ascii_lowercase();
                if let Some(def) = BUILTIN_CATALOG.iter().find(|b| {
                    b.label.to_ascii_lowercase() == norm
                        || b.id == norm
                        || (norm == "youdao" && b.id == "youdao-trans")
                        || (norm == "linguee" && b.id == "linguee-dict")
                        || (norm == "deepl" && b.id == "deepl")
                        || (norm == "deeplx" && b.id == "deeplx")
                }) {
                    if seen.insert(def.key.to_string()) {
                        ordered.push(def.key.to_string());
                    }
                }
            }
        }
    }

    for key in available {
        if seen.insert(key.clone()) {
            ordered.push(key);
        }
    }
    ordered
}

#[derive(Clone, Debug)]
pub enum SecretUpdate {
    KeepIfOriginMatches { expected_origin: String },
    Replace { origin: String, api_key: String },
    Clear,
}

pub fn sanitize_ai_profile(mut profile: Value) -> Value {
    if let Some(obj) = profile.as_object_mut() {
        obj.remove("apiKey");
    }
    profile
}

fn strip_api_keys_in_store(store: &mut Value) {
    if let Some(profiles) = store["providers"].as_array_mut() {
        for p in profiles {
            if let Some(obj) = p.as_object_mut() {
                obj.remove("apiKey");
            }
        }
    }
}

pub fn store_has_legacy_api_keys(store: &Value) -> bool {
    store["providers"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|p| p.as_object().is_some_and(|o| o.contains_key("apiKey"))))
}

pub async fn read(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE_NAME).await
}

pub async fn read_migrated(ctx: &ExtensionContext) -> Result<Value, String> {
    let store = read(ctx).await?;
    strip_legacy_plaintext_keys(ctx, store).await
}

/// Old persisted plaintext profiles have unknown origin provenance; strip `apiKey`
/// safely without migrating into OS secret storage, requiring explicit re-entry.
pub async fn strip_legacy_plaintext_keys(
    ctx: &ExtensionContext,
    store: Value,
) -> Result<Value, String> {
    if !store_has_legacy_api_keys(&store) {
        return Ok(store);
    }

    sdk::update_store(ctx, STORE_NAME, |s| {
        strip_api_keys_in_store(s);
        Ok(())
    })
    .await
}

pub fn load_secrets_for_profiles(dir: &Path, store: &Value, only_enabled: bool) -> Result<SecretMap, String> {
    let needs_secrets = store["providers"].as_array().is_some_and(|arr| {
        arr.iter().any(|p| {
            p["adapter"].as_str().unwrap_or("openai-compatible") != "tezbar-ai"
                && (!only_enabled || p["enabled"] == true)
        })
    });
    if !needs_secrets {
        return Ok(SecretMap::default());
    }
    let _guard = secret_store::lock();
    secret_store::load_map(dir)
}

pub async fn save_ai_profile(
    ctx: &ExtensionContext,
    profile: Value,
    expected_revision: Option<u64>,
    secret_update: SecretUpdate,
) -> Result<Value, String> {
    let ctx = ctx.clone();
    provider_transaction(async move {
        save_profile(&ctx, profile, expected_revision, secret_update).await
    })
    .await
}

async fn provider_transaction(
    run: impl Future<Output = Result<Value, String>> + Send + 'static,
) -> Result<Value, String> {
    // A closed form must not interrupt a credential change or its rollback.
    tokio::spawn(async move {
        let _guard = PROVIDER_TRANSACTION.lock().await;
        run.await
    })
    .await
    .map_err(|_| "Provider update was interrupted".to_string())?
}

pub fn profile_revision(profile: &Value) -> u64 {
    profile["revision"].as_u64().unwrap_or(0)
}

fn find_profile<'a>(store: &'a Value, id: &str) -> Option<&'a Value> {
    store["providers"]
        .as_array()?
        .iter()
        .find(|p| p["id"].as_str() == Some(id))
}

pub async fn saved_profile_revision(ctx: &ExtensionContext, id: &str) -> Result<u64, String> {
    find_profile(&read(ctx).await?, id)
        .map(profile_revision)
        .ok_or_else(|| "AI provider not found".into())
}

fn check_profile_revision(store: &Value, id: &str, expected: Option<u64>) -> Result<(), String> {
    if find_profile(store, id).map(profile_revision) == expected {
        Ok(())
    } else {
        Err("AI provider changed. Reopen the provider to continue.".into())
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancelled_form_rolls_back_failed_metadata_before_next_save() {
        #[cfg(target_os = "macos")]
        let (_guard, _kc_dir) = crate::tests::with_ephemeral_keychain_guard();

        const ORIGIN: &str = "https://example.invalid";
        let tc = crate::tests::test_ctx(&[]);
        let ctx = tc.context.clone();
        let alpha = json!({"id":"alpha","endpoint":ORIGIN,"enabled":true});
        save_ai_profile(&ctx, alpha, None, SecretUpdate::Replace {
            origin: ORIGIN.into(), api_key: "old-fixture-key".into(),
        }).await.unwrap();

        let (clear_started, started) = oneshot::channel();
        let (proceed, fail_metadata) = oneshot::channel();
        let failed_ctx = ctx.clone();
        let caller = tokio::spawn(provider_transaction(async move {
            apply_secret_update(&failed_ctx, "alpha", SecretUpdate::Clear, None, async move {
                clear_started.send(()).unwrap();
                fail_metadata.await.unwrap();
                Err("fixture metadata write failed".into())
            }).await
        }));
        started.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());

        let beta = json!({"id":"beta","endpoint":ORIGIN,"enabled":true});
        let next_ctx = ctx.clone();
        let next_save = tokio::spawn(async move {
            save_ai_profile(&next_ctx, beta, None, SecretUpdate::Replace {
                origin: ORIGIN.into(), api_key: "another-fixture-key".into(),
            }).await
        });
        proceed.send(()).unwrap();
        next_save.await.unwrap().unwrap();

        let secrets = secret_store::load_map(&ctx.paths.data_dir).unwrap();
        assert_eq!(secrets.get_for_origin("alpha", ORIGIN), Some("old-fixture-key"));
        assert_eq!(secrets.get_for_origin("beta", ORIGIN), Some("another-fixture-key"));
        std::fs::remove_dir_all(&ctx.paths.data_dir).unwrap();
    }

    #[tokio::test]
    async fn keeps_the_new_key_when_metadata_was_published_before_flush_failed() {
        #[cfg(target_os = "macos")]
        let (_guard, _kc_dir) = crate::tests::with_ephemeral_keychain_guard();

        const ORIGIN: &str = "https://example.invalid";
        let tc = crate::tests::test_ctx(&[]);
        let ctx = &tc.context;
        let result = apply_secret_update(ctx, "alpha", SecretUpdate::Replace {
            origin: ORIGIN.into(), api_key: "committed-fixture-key".into(),
        }, Some(1), async {
            sdk::update_store(ctx, STORE_NAME, |store| {
                store["providers"] = json!([{"id":"alpha","revision":1}]);
                Ok(())
            }).await?;
            Err("fixture directory sync failed after rename".into())
        }).await;
        assert!(result.is_err());
        let secrets = secret_store::load_map(&ctx.paths.data_dir).unwrap();
        assert_eq!(secrets.get_for_origin("alpha", ORIGIN), Some("committed-fixture-key"));
        std::fs::remove_dir_all(&ctx.paths.data_dir).unwrap();
    }
}

async fn apply_secret_update(
    ctx: &ExtensionContext,
    id: &str,
    secret_update: SecretUpdate,
    committed_revision: Option<u64>,
    write_metadata: impl Future<Output = Result<Value, String>>,
) -> Result<Value, String> {
    let (previous, changed) = {
        let _guard = secret_store::lock();
        let mut secrets = secret_store::load_map(&ctx.paths.data_dir)?;
        let previous = secrets.providers.get(id).cloned();
        match secret_update {
            SecretUpdate::KeepIfOriginMatches { expected_origin } => {
                if !secrets.has_for_origin(id, &expected_origin) {
                    return Err("The saved API key changed. Reopen the provider to continue.".into());
                }
            }
            SecretUpdate::Replace { origin, api_key } => secrets.set(id, origin, api_key),
            SecretUpdate::Clear => {
                secrets.remove(id);
            }
        }
        let changed = secrets.providers.get(id) != previous.as_ref();
        if changed {
            secret_store::save_map(&ctx.paths.data_dir, &secrets)?;
        }
        (previous, changed)
    };
    let result = write_metadata.await;
    if result.is_err() && changed {
        // The SDK can report a directory-sync failure after publishing new metadata.
        if let Ok(store) = read(ctx).await {
            if check_profile_revision(&store, id, committed_revision).is_ok() {
                return result;
            }
        }
        let _guard = secret_store::lock();
        let mut secrets = secret_store::load_map(&ctx.paths.data_dir)
            .map_err(|_| "Provider update failed and its API key could not be restored.")?;
        if let Some(entry) = previous {
            secrets.providers.insert(id.to_string(), entry);
        } else {
            secrets.remove(id);
        }
        secret_store::save_map(&ctx.paths.data_dir, &secrets)
            .map_err(|_| "Provider update failed and its API key could not be restored.")?;
    }
    result
}

async fn save_profile(
    ctx: &ExtensionContext,
    profile: Value,
    expected_revision: Option<u64>,
    secret_update: SecretUpdate,
) -> Result<Value, String> {
    let mut profile = sanitize_ai_profile(profile);
    let id = profile["id"].as_str().unwrap_or("").to_string();
    if id.is_empty() {
        return Err("Missing AI provider profile ID".into());
    }

    check_profile_revision(&read(ctx).await?, &id, expected_revision)?;
    let next_revision = expected_revision.unwrap_or(0).checked_add(1)
        .ok_or("AI provider revision exhausted")?;
    profile["revision"] = json!(next_revision);

    let id_for_store = id.clone();
    let write_metadata = sdk::update_store(ctx, STORE_NAME, move |store| {
        check_profile_revision(store, &id_for_store, expected_revision)?;
        let mut profiles = store["providers"].as_array().cloned().unwrap_or_default();
        if let Some(existing) = profiles.iter_mut().find(|p| p["id"].as_str() == Some(&id_for_store)) {
            *existing = profile;
        } else {
            profiles.push(profile);
        }
        store["providers"] = Value::Array(profiles);
        strip_api_keys_in_store(store);
        let mut order = store["providerOrder"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>())
            .unwrap_or_else(|| BUILTIN_CATALOG.iter().map(|b| b.key.to_string()).collect());
        let key = format!("ai:{id_for_store}");
        if !order.iter().any(|k| k == &key) {
            order.push(key);
        }
        store["providerOrder"] = json!(order);
        Ok(())
    });
    apply_secret_update(ctx, &id, secret_update, Some(next_revision), write_metadata).await
}

pub async fn toggle_ai_profile(ctx: &ExtensionContext, id: &str) -> Result<Value, String> {
    let ctx = ctx.clone();
    let id = id.to_string();
    provider_transaction(async move {
        sdk::update_store(&ctx, STORE_NAME, move |store| {
            let profile = store["providers"].as_array_mut()
                .and_then(|profiles| profiles.iter_mut().find(|p| p["id"].as_str() == Some(&id)))
                .ok_or("AI provider not found")?;
            let next_revision = profile_revision(profile).checked_add(1)
                .ok_or("AI provider revision exhausted")?;
            profile["enabled"] = json!(profile["enabled"] != true);
            profile["revision"] = json!(next_revision);
            strip_api_keys_in_store(store);
            Ok(())
        })
        .await
    })
    .await
}

pub async fn duplicate_ai_profile(
    ctx: &ExtensionContext,
    source_id: &str,
    new_id: &str,
) -> Result<Value, String> {
    let ctx = ctx.clone();
    let source_id = source_id.to_string();
    let new_id = new_id.to_string();
    provider_transaction(async move { duplicate_profile(&ctx, &source_id, &new_id).await }).await
}

async fn duplicate_profile(ctx: &ExtensionContext, source_id: &str, new_id: &str) -> Result<Value, String> {
    let source = find_profile(&read(ctx).await?, source_id)
        .cloned()
        .ok_or("AI provider not found")?;

    let mut copy = sanitize_ai_profile(source);
    copy["id"] = json!(new_id);
    copy["name"] = json!(format!("{} Copy", copy["name"].as_str().unwrap_or("AI")));
    copy["enabled"] = json!(false);

    let secret_update = if copy["adapter"] == "tezbar-ai" {
        SecretUpdate::Clear
    } else if let Ok(origin) = http::endpoint_origin(copy["endpoint"].as_str().unwrap_or("")) {
        let existing = {
            let _guard = secret_store::lock();
            let secrets = secret_store::load_map(&ctx.paths.data_dir)?;
            secrets.get_for_origin(source_id, &origin).map(str::to_string)
        };
        match existing {
            Some(api_key) => SecretUpdate::Replace { origin, api_key },
            None => SecretUpdate::Clear,
        }
    } else {
        SecretUpdate::Clear
    };

    save_profile(ctx, copy, None, secret_update).await
}

pub async fn delete_ai_profile(ctx: &ExtensionContext, id: &str, expected_revision: u64) -> Result<Value, String> {
    let ctx = ctx.clone();
    let id = id.to_string();
    provider_transaction(async move { delete_profile(&ctx, &id, expected_revision).await }).await
}

async fn delete_profile(ctx: &ExtensionContext, id: &str, expected_revision: u64) -> Result<Value, String> {
    let expected = Some(expected_revision);
    check_profile_revision(&read(ctx).await?, id, expected)?;
    let id_for_store = id.to_string();
    let write_metadata = sdk::update_store(ctx, STORE_NAME, move |store| {
        check_profile_revision(store, &id_for_store, expected)?;
        let profiles: Vec<Value> = store["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["id"].as_str() != Some(&id_for_store))
            .cloned()
            .collect();
        store["providers"] = Value::Array(profiles);
        let key = format!("ai:{id_for_store}");
        if let Some(arr) = store["providerOrder"].as_array() {
            let filtered: Vec<Value> = arr.iter().filter(|v| v.as_str() != Some(&key)).cloned().collect();
            store["providerOrder"] = Value::Array(filtered);
        }
        strip_api_keys_in_store(store);
        Ok(())
    });
    apply_secret_update(ctx, id, SecretUpdate::Clear, None, write_metadata).await
}

pub async fn move_provider(ctx: &ExtensionContext, prefs: &Value, key: &str, offset: isize) -> Result<Value, String> {
    let key = key.to_string();
    let prefs = prefs.clone();
    sdk::update_store(ctx, STORE_NAME, move |store| {
        let mut order = reconcile_provider_order(store, &prefs);
        if let Some(pos) = order.iter().position(|k| k == &key) {
            let next = (pos as isize + offset).clamp(0, order.len().saturating_sub(1) as isize) as usize;
            if next != pos {
                order.swap(pos, next);
            }
        }
        store["providerOrder"] = json!(order);
        Ok(())
    })
    .await
}

pub fn is_favorite(store: &Value, word: &str, from: &str, to: &str) -> bool {
    let key = favorite_key(word, from, to);
    store["favorites"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| {
            favorite_key(
                f["word"].as_str().unwrap_or(""),
                f["fromLanguage"].as_str().unwrap_or(""),
                f["toLanguage"].as_str().unwrap_or(""),
            ) == key
        })
}

pub async fn toggle_favorite(ctx: &ExtensionContext, entry: Value) -> Result<bool, String> {
    let word = entry["word"].as_str().unwrap_or("").to_string();
    let from = entry["fromLanguage"].as_str().unwrap_or("").to_string();
    let to = entry["toLanguage"].as_str().unwrap_or("").to_string();
    let key = favorite_key(&word, &from, &to);
    let updated = sdk::update_store(ctx, STORE_NAME, move |store| {
        let existing = store["favorites"].as_array().cloned().unwrap_or_default();
        let found = existing.iter().any(|f| {
            favorite_key(
                f["word"].as_str().unwrap_or(""),
                f["fromLanguage"].as_str().unwrap_or(""),
                f["toLanguage"].as_str().unwrap_or(""),
            ) == key
        });
        let mut next: Vec<Value> = existing
            .into_iter()
            .filter(|f| {
                favorite_key(
                    f["word"].as_str().unwrap_or(""),
                    f["fromLanguage"].as_str().unwrap_or(""),
                    f["toLanguage"].as_str().unwrap_or(""),
                ) != key
            })
            .collect();
        if !found {
            next.insert(0, entry.clone());
            next.truncate(MAX_FAVORITES);
        }
        store["favorites"] = Value::Array(next);
        Ok(())
    })
    .await?;
    Ok(is_favorite(&updated, &word, &from, &to))
}

pub async fn remove_favorite(ctx: &ExtensionContext, word: &str, from: &str, to: &str) -> Result<(), String> {
    let key = favorite_key(word, from, to);
    sdk::update_store(ctx, STORE_NAME, move |store| {
        let next: Vec<Value> = store["favorites"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| {
                favorite_key(
                    f["word"].as_str().unwrap_or(""),
                    f["fromLanguage"].as_str().unwrap_or(""),
                    f["toLanguage"].as_str().unwrap_or(""),
                ) != key
            })
            .cloned()
            .collect();
        store["favorites"] = Value::Array(next);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn clear_favorites(ctx: &ExtensionContext) -> Result<(), String> {
    sdk::update_store(ctx, STORE_NAME, |store| {
        store["favorites"] = json!([]);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn set_details(ctx: &ExtensionContext, show: bool) -> Result<(), String> {
    sdk::update_store(ctx, STORE_NAME, move |store| {
        store["details"] = json!(show);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn set_ocr_language(ctx: &ExtensionContext, tag: &str) -> Result<(), String> {
    let tag = tag.to_string();
    sdk::update_store(ctx, STORE_NAME, move |store| {
        store["ocrLanguage"] = json!(tag);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub fn cache_lookup(store: &Value, cache_key: &str, is_word: bool) -> Option<Value> {
    let ttl_ms: u64 = if is_word {
        7 * 24 * 60 * 60 * 1000
    } else {
        24 * 60 * 60 * 1000
    };
    let entry = store["cache"].as_object()?.get(cache_key)?;
    let ts = entry["ts"].as_u64()?;
    if now_ms().saturating_sub(ts) > ttl_ms {
        return None;
    }
    Some(entry["data"].clone())
}

pub async fn cache_write(ctx: &ExtensionContext, cache_key: String, data: Value) -> Result<(), String> {
    let ts = now_ms();
    sdk::update_store(ctx, STORE_NAME, move |store| {
        let mut map = store["cache"].as_object().cloned().unwrap_or_default();
        map.insert(cache_key, json!({"ts": ts, "data": data}));
        if map.len() > MAX_CACHE_ENTRIES {
            // Evict oldest entry
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v["ts"].as_u64().unwrap_or(0))
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        store["cache"] = Value::Object(map);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn clear_cache(ctx: &ExtensionContext) -> Result<(), String> {
    sdk::update_store(ctx, STORE_NAME, |store| {
        store["cache"] = json!({});
        Ok(())
    })
    .await
    .map(|_| ())
}
