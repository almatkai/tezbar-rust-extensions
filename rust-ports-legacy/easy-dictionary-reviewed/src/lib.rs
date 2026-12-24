pub mod anki;
pub mod commands;
pub mod crypto;
pub mod http;
pub mod languages;
pub mod providers;
pub mod secret_store;
pub mod storage;
pub mod ui;

use serde_json::Value;
use tezbar_extension_sdk::{BoxFuture, CoreResult, Extension, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "easydict",
    "manage-providers",
    "ocr",
    "ocr-language",
    "favorites",
];

pub struct EasyDict;

impl Extension for EasyDict {
    fn id(&self) -> &'static str {
        "com.tezbar.native.easydict"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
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
            match command {
                "easydict" => commands::search::handle(ctx, operation, payload, state).await,
                "manage-providers" => {
                    commands::manage_providers::handle(ctx, operation, payload, state).await
                }
                "ocr" => commands::ocr::handle_ocr(),
                "ocr-language" => {
                    commands::ocr::handle_ocr_language(ctx, operation, payload, state).await
                }
                "favorites" => commands::favorites::handle(ctx, operation, payload, state).await,
                _ => Err("Unknown Easy Dictionary command".into()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use tezbar_extension_sdk::{ExtensionPaths, TestContext};

    pub(super) fn test_ctx(caps: &[&str]) -> TestContext {
        let base = std::env::temp_dir().join(format!("easydict-unit-{}", crypto::new_id("t")));
        std::fs::create_dir_all(&base).unwrap();
        TestContext::new(
            ExtensionPaths {
                package_dir: PathBuf::from("."),
                data_dir: base.clone(),
                temp_dir: base,
            },
            caps,
        )
    }

    #[tokio::test]
    async fn stale_profile_mutations_cannot_overwrite_or_restore_a_provider() {
        #[cfg(target_os = "macos")]
        let (_guard, _kc_dir) = with_ephemeral_keychain_guard();

        let tc = test_ctx(&[]);
        let ctx = &tc.context;
        let profile = json!({"id":"alpha","name":"Initial","enabled":true,"adapter":"tezbar-ai"});
        storage::save_ai_profile(ctx, profile.clone(), None, storage::SecretUpdate::Clear)
            .await.unwrap();
        let revision = storage::saved_profile_revision(ctx, "alpha").await.unwrap();
        storage::toggle_ai_profile(ctx, "alpha").await.unwrap();
        assert!(storage::save_ai_profile(ctx, profile.clone(), Some(revision), storage::SecretUpdate::Clear)
            .await.unwrap_err().contains("provider changed"));
        assert!(storage::delete_ai_profile(ctx, "alpha", revision).await.is_err());
        let new_revision = storage::saved_profile_revision(ctx, "alpha").await.unwrap();
        storage::delete_ai_profile(ctx, "alpha", new_revision).await.unwrap();
        assert!(storage::save_ai_profile(ctx, profile, Some(new_revision), storage::SecretUpdate::Clear)
            .await.unwrap_err().contains("provider changed"));
        assert_eq!(storage::read(ctx).await.unwrap()["providers"], json!([]));
        std::fs::remove_dir_all(&ctx.paths.data_dir).unwrap();
    }

    #[tokio::test]
    async fn ocr_command_reports_explicit_gap_and_ocr_language_persists() {
        let tc = test_ctx(&[]);
        let res = EasyDict
            .handle(
                &tc.context,
                "ocr",
                "extension:run-command",
                &json!({"preferences": {}}),
                &mut json!({}),
            )
            .await
            .unwrap();
        assert_eq!(res["mode"], "no-view");
        let msg = res["message"].as_str().unwrap();
        assert!(msg.contains("OCR Translate"));
        assert!(!msg.contains("cross-command launch"));

        let mut state = json!({});
        let view = EasyDict
            .handle(
                &tc.context,
                "ocr-language",
                "extension:run-command",
                &json!({"preferences": {}}),
                &mut state,
            )
            .await
            .unwrap();
        assert_eq!(view["mode"], "view");
        let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
    }

    #[tokio::test]
    async fn language_conflict_blocks_search_gracefully() {
        let tc = test_ctx(&[]);
        let mut state = json!({});
        let view = EasyDict
            .handle(
                &tc.context,
                "easydict",
                "extension:run-command",
                &json!({"preferences": {"language1": "en", "language2": "en"}}),
                &mut state,
            )
            .await
            .unwrap();
        assert_eq!(view["mode"], "view");
        assert_eq!(
            view["root"]["children"][0]["props"]["title"],
            "Preferred Languages Conflict"
        );
        let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
    }

    #[test]
    fn url_validation_rejects_invalid_and_insecure_endpoints() {
        for bad in [
            "",
            "not-a-url",
            "http://api.openai.com/v1",
            "ftp://api.openai.com/v1",
            "https://user:pass@api.openai.com/v1",
            "https://api.openai.com/v1?leak=1",
            "https://api.openai.com/v1#frag",
            "https://",
            "https:///v1",
        ] {
            assert!(
                http::configured_endpoint_url(bad, "/chat/completions", "/ai/chat/completions").is_err(),
                "expected invalid endpoint to be rejected: {bad}"
            );
        }
        assert_eq!(
            http::endpoint_origin("https://api.openai.com/v1/").unwrap(),
            "https://api.openai.com"
        );
        assert_eq!(
            http::endpoint_origin("http://127.0.0.1:11434/v1").unwrap(),
            "http://127.0.0.1:11434"
        );
        assert!(http::validate_bing_host("www.bing.com").is_ok());
        assert!(http::validate_bing_host("evil.com/path?x=").is_err());
        assert!(http::validate_bing_host("user@www.bing.com").is_err());
        assert!(anki::normalize_anki_url("http://user:pass@127.0.0.1:8765").is_err());
        assert!(anki::normalize_anki_url("http://127.0.0.1:8765?x=1").is_err());
    }

    #[cfg(target_os = "macos")]
    pub(super) fn with_ephemeral_keychain_guard() -> (
        tokio::sync::MutexGuard<'static, ()>,
        tempfile::TempDir,
    ) {
        static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        let guard = LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let kc_path = dir.path().join("unit-test.keychain-db");
        let pw = "unit-test-pw";
        let status = std::process::Command::new("security")
            .args(["create-keychain", "-p", pw])
            .arg(&kc_path)
            .status()
            .unwrap();
        assert!(status.success());
        let status = std::process::Command::new("security")
            .args(["unlock-keychain", "-p", pw])
            .arg(&kc_path)
            .status()
            .unwrap();
        assert!(status.success());
        std::env::set_var("TEZBAR_EASYDICT_TEST_KEYCHAIN", &kc_path);
        std::env::set_var("TEZBAR_EASYDICT_TEST_KEYCHAIN_PW", pw);
        (guard, dir)
    }

    #[derive(Default)]
    struct Beta24FormState {
        fields: std::collections::BTreeMap<String, (String, Option<Value>, Option<String>)>,
        values: std::collections::BTreeMap<String, Value>,
    }

    impl Beta24FormState {
        fn collect_fields(node: &Value, out: &mut Vec<Value>) {
            let kind = node["type"].as_str().unwrap_or("");
            if matches!(
                kind,
                "Form.TextField"
                    | "Form.PasswordField"
                    | "Form.TextArea"
                    | "Form.Dropdown"
                    | "Form.Checkbox"
                    | "Form.TagPicker"
                    | "Form.FilePicker"
                    | "Form.DatePicker"
            ) {
                out.push(node.clone());
            }
            if let Some(children) = node["children"].as_array() {
                for c in children {
                    Self::collect_fields(c, out);
                }
            }
        }

        // Exact mirror of crates/tezbar-ui-model/src/extensions/forms.rs FormState::reconcile
        fn reconcile(&mut self, root: &Value) {
            let mut nodes = Vec::new();
            Self::collect_fields(root, &mut nodes);
            let mut next_fields = std::collections::BTreeMap::new();
            let mut next_values = std::collections::BTreeMap::new();
            for (index, n) in nodes.into_iter().enumerate() {
                let kind = n["type"].as_str().unwrap_or("").to_string();
                let props = &n["props"];
                let id = props["id"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{kind}:{index}"));
                let server_value = props.get("value").cloned();
                let callback = props
                    .get("actionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let previous = self
                    .fields
                    .get(&id)
                    .filter(|(old_kind, _, _)| old_kind == &kind);
                let keep = previous.is_some_and(|(_, old_server_value, _)| {
                    server_value.is_none()
                        || (callback.is_none() && old_server_value == &server_value)
                });
                let value = if keep {
                    self.values.get(&id).cloned()
                } else {
                    None
                }
                .or_else(|| server_value.clone())
                .or_else(|| props.get("defaultValue").cloned())
                .unwrap_or_else(|| json!(""));
                next_values.insert(id.clone(), value);
                next_fields.insert(id, (kind, server_value, callback));
            }
            self.fields = next_fields;
            self.values = next_values;
        }

        fn change(&mut self, id: &str, value: Value) {
            assert!(self.fields.contains_key(id), "missing field {id}");
            self.values.insert(id.to_string(), value);
        }
    }

    fn find_action_id(view: &Value, title: &str) -> String {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["title"] == title)
            .unwrap_or_else(|| panic!("missing action {title}"))["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn beta24_no_callback_reconciliation_hazard_and_two_step_mitigation() {
        #[cfg(target_os = "macos")]
        let (_guard, _kc_dir) = with_ephemeral_keychain_guard();

        // 1. Prove exact beta.24 hazard under identical field ID with no callback and value: ""
        let mut buggy_single_step = Beta24FormState::default();
        let same_id_form = json!({
            "type": "Form",
            "children": [{
                "type": "Form.PasswordField",
                "props": {"id": "apiKey", "value": "", "defaultValue": ""}
            }]
        });
        buggy_single_step.reconcile(&same_id_form);
        buggy_single_step.change("apiKey", json!("sk-typed-for-origin-a"));
        buggy_single_step.reconcile(&same_id_form);
        assert_eq!(buggy_single_step.values["apiKey"], "sk-typed-for-origin-a");

        // 2. Verify EasyDict's two-step flow + field ID rotation defeats the hazard under beta.24
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tc = test_ctx(&[]);
            let mut mp_state = json!({});
            let list_view = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:run-command",
                    &json!({"preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();

            let add_id = find_action_id(&list_view, "Add OpenAI-Compatible Provider");
            let step1 = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({"actionId": add_id, "preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();
            let mut host_form = Beta24FormState::default();
            host_form.reconcile(&step1["root"]);
            assert!(
                !host_form
                    .fields
                    .values()
                    .any(|(k, _, _)| k == "Form.PasswordField"),
                "Step 1 must not expose a PasswordField"
            );

            // Finalize origin 1
            let cont_id = find_action_id(&step1, "Continue to Credentials & Model");
            let step2_a = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": cont_id,
                        "preferences": {},
                        "formValues": {
                            "name": "Loopback A",
                            "endpoint": "http://127.0.0.1:18101/v1",
                            "website": ""
                        }
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap();
            host_form.reconcile(&step2_a["root"]);
            let pw_id_a = host_form
                .fields
                .iter()
                .find(|(_, (k, _, _))| k == "Form.PasswordField")
                .map(|(id, _)| id.clone())
                .unwrap();
            assert_eq!(host_form.values[&pw_id_a], "");
            host_form.change(&pw_id_a, json!("sk-origin-a"));

            // Edit endpoint -> returns to Step 1 and drops pw_id_a from Beta24FormState
            let change_ep_id = find_action_id(&step2_a, "Change Endpoint");
            let back_to_step1 = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({"actionId": change_ep_id, "preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();
            host_form.reconcile(&back_to_step1["root"]);
            assert!(!host_form.values.contains_key(&pw_id_a));

            // Switch preset on Step 1 and finalize origin 2
            let preset_cb = back_to_step1["root"]["children"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["props"]["id"] == "preset")
                .unwrap()["props"]["actionId"]
                .as_str()
                .unwrap()
                .to_string();
            let after_preset = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": preset_cb,
                        "preferences": {},
                        "formValues": {"value": "deepseek"}
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap();
            host_form.reconcile(&after_preset["root"]);

            let cont_b_id = find_action_id(&after_preset, "Continue to Credentials & Model");
            let step2_b = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": cont_b_id,
                        "preferences": {},
                        "formValues": {
                            "name": "Loopback B",
                            "endpoint": "http://127.0.0.1:18102/v1",
                            "website": ""
                        }
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap();
            host_form.reconcile(&step2_b["root"]);
            let pw_id_b = host_form
                .fields
                .iter()
                .find(|(_, (k, _, _))| k == "Form.PasswordField")
                .map(|(id, _)| id.clone())
                .unwrap();
            assert_ne!(pw_id_a, pw_id_b);
            assert_eq!(host_form.values[&pw_id_b], "");

            // Reset Credentials rotates secret field ID again and clears typed draft
            host_form.change(&pw_id_b, json!("sk-draft-b"));
            let reset_cred_id = find_action_id(&step2_b, "Reset Credentials");
            let step2_b_reset = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({"actionId": reset_cred_id, "preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();
            host_form.reconcile(&step2_b_reset["root"]);
            let pw_id_b2 = host_form
                .fields
                .iter()
                .find(|(_, (k, _, _))| k == "Form.PasswordField")
                .map(|(id, _)| id.clone())
                .unwrap();
            assert_ne!(pw_id_b2, pw_id_b);
            assert_eq!(host_form.values[&pw_id_b2], "");

            // Refuses write/test/discovery if endpoint origin is altered in Step 2 payload
            for action_title in [
                "Test Provider",
                "Discover Models",
                "Save Without Testing",
                "Test & Save Provider",
            ] {
                let aid = find_action_id(&step2_b_reset, action_title);
                let mut forged = serde_json::Map::new();
                for (k, v) in &host_form.values {
                    forged.insert(k.clone(), v.clone());
                }
                forged.insert("endpoint".into(), json!("https://attacker.example/v1"));
                forged.insert(pw_id_a.clone(), json!("sk-origin-a"));
                let err = EasyDict
                    .handle(
                        &tc.context,
                        "manage-providers",
                        "extension:invoke-action",
                        &json!({
                            "actionId": aid,
                            "preferences": {},
                            "formValues": Value::Object(forged)
                        }),
                        &mut mp_state,
                    )
                    .await
                    .unwrap_err();
                assert!(err.contains("Endpoint origin changed"), "{action_title}: {err}");
            }

            let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
        });

        #[cfg(target_os = "macos")]
        {
            std::env::remove_var("TEZBAR_EASYDICT_TEST_KEYCHAIN");
            std::env::remove_var("TEZBAR_EASYDICT_TEST_KEYCHAIN_PW");
        }
    }

    #[test]
    fn legacy_plaintext_profiles_stripped_without_trust_and_sdk_storage_preserved() {
        #[cfg(target_os = "macos")]
        let (_guard, _kc_dir) = with_ephemeral_keychain_guard();

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tc = test_ctx(&[]);
            // Seed actual SDK storage file <data>/easydict/storage.json
            let sdk_storage_path = tc.context.paths.data_dir.join("easydict").join("storage.json");
            std::fs::create_dir_all(sdk_storage_path.parent().unwrap()).unwrap();
            let legacy = json!({
                "providers": [
                    {
                        "id": "ai-legacy-1",
                        "adapter": "openai-compatible",
                        "preset": "openai",
                        "name": "Legacy One",
                        "endpoint": "https://api.openai.com/v1",
                        "model": "gpt-4.1-mini",
                        "apiKey": "sk-untrusted-plaintext",
                        "enabled": true
                    },
                    {
                        "id": "ai-legacy-bad",
                        "adapter": "openai-compatible",
                        "preset": "custom",
                        "name": "Bad Endpoint",
                        "endpoint": "http://insecure.example/v1",
                        "model": "m",
                        "apiKey": "sk-insecure-plaintext",
                        "enabled": false
                    }
                ],
                "providerOrder": ["ai:ai-legacy-1", "ai:ai-legacy-bad"],
                "details": false,
                "ocrLanguage": "ja-JP",
                "favorites": [{"word": "hello", "fromLanguage": "en", "toLanguage": "zh-CHS", "services": []}]
            });
            std::fs::write(&sdk_storage_path, serde_json::to_vec(&legacy).unwrap()).unwrap();

            let mut mp_state = json!({});
            let list_view = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:run-command",
                    &json!({"preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();

            let disk_text = std::fs::read_to_string(&sdk_storage_path).unwrap();
            assert!(!disk_text.contains("sk-untrusted-plaintext"));
            assert!(!disk_text.contains("sk-insecure-plaintext"));
            assert!(!disk_text.contains("\"apiKey\""));
            let disk_json: Value = serde_json::from_str(&disk_text).unwrap();
            assert_eq!(disk_json["details"], false);
            assert_eq!(disk_json["ocrLanguage"], "ja-JP");
            assert_eq!(disk_json["providerOrder"], json!(["ai:ai-legacy-1", "ai:ai-legacy-bad"]));
            assert_eq!(disk_json["favorites"].as_array().unwrap().len(), 1);
            assert_eq!(disk_json["providers"][0]["name"], "Legacy One");

            // Must NOT migrate plaintext keys into OS secret store as trusted
            let secrets = secret_store::load_map(&tc.context.paths.data_dir).unwrap();
            assert!(secrets.providers.is_empty(), "{:?}", secrets.providers);

            // Opening Edit -> Step 1 -> Step 2 requires explicit re-entry
            let edit_action = find_action_id(&list_view, "Edit Provider");
            let step1 = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({"actionId": edit_action, "preferences": {}}),
                    &mut mp_state,
                )
                .await
                .unwrap();
            let cont_id = find_action_id(&step1, "Continue to Credentials & Model");
            let step2 = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": cont_id,
                        "preferences": {},
                        "formValues": {
                            "name": "Legacy One",
                            "endpoint": "https://api.openai.com/v1",
                            "website": ""
                        }
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap();
            let step2_json = serde_json::to_string(&step2).unwrap();
            assert!(!step2_json.contains("sk-untrusted-plaintext"));

            let pw_node = step2["root"]["children"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["type"] == "Form.PasswordField")
                .unwrap();
            let pw_id = pw_node["props"]["id"].as_str().unwrap().to_string();
            assert_eq!(pw_node["props"]["defaultValue"], "");
            assert_eq!(pw_node["props"]["value"], "");

            // Blank save on non-loopback endpoint fails until user explicitly enters a key
            let save_only_id = find_action_id(&step2, "Save Without Testing");
            let err = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": save_only_id,
                        "preferences": {},
                        "formValues": {"model": "gpt-4.1-mini", &pw_id: ""}
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap_err();
            assert!(err.contains("API key is required"), "{err}");

            // Explicit re-entry succeeds and stores in OS secret store without leaking to storage.json
            let _saved = EasyDict
                .handle(
                    &tc.context,
                    "manage-providers",
                    "extension:invoke-action",
                    &json!({
                        "actionId": save_only_id,
                        "preferences": {},
                        "formValues": {"model": "gpt-4.1-mini", &pw_id: "sk-explicit-new"}
                    }),
                    &mut mp_state,
                )
                .await
                .unwrap();
            let after_disk = std::fs::read_to_string(&sdk_storage_path).unwrap();
            assert!(!after_disk.contains("sk-explicit-new"));
            assert!(!after_disk.contains("\"apiKey\""));
            let secrets_after = secret_store::load_map(&tc.context.paths.data_dir).unwrap();
            assert_eq!(
                secrets_after.get_for_origin("ai-legacy-1", "https://api.openai.com"),
                Some("sk-explicit-new")
            );

            let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
        });

        #[cfg(target_os = "macos")]
        {
            std::env::remove_var("TEZBAR_EASYDICT_TEST_KEYCHAIN");
            std::env::remove_var("TEZBAR_EASYDICT_TEST_KEYCHAIN_PW");
        }
    }

    #[tokio::test]
    async fn filters_exact_secret_key_from_models_and_responses() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "sk-synthetic-leak-key-999";

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/models") {
                    format!(
                        "{{\"data\":[{{\"id\":\"gpt-4.1-mini\"}},{{\"id\":\"echo-{secret}\"}},{{\"id\":\"{secret}\"}}]}}"
                    )
                } else if req.contains("trigger-error") {
                    format!("{{\"error\":{{\"message\":\"invalid {secret}\"}}}}")
                } else {
                    format!("{{\"choices\":[{{\"message\":{{\"content\":\"translated {secret}\"}}}}]}}")
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let endpoint = format!("http://{addr}/v1");
        let models = providers::fetch_openai_models(&endpoint, secret, &[])
            .await
            .unwrap();
        assert_eq!(models, vec!["gpt-4.1-mini"]);

        let tc = test_ctx(&[]);
        let profile = json!({
            "id": "ai-loop",
            "adapter": "openai-compatible",
            "name": "Loop",
            "endpoint": endpoint,
            "model": "gpt-4.1-mini",
            "wordResultMode": "translation",
            "tokenLimitMode": "max-tokens",
            "jsonOutputMode": "prompt",
        });
        let from = languages::get_info("en");
        let to = languages::get_info("zh-CHS");
        let res1 = providers::query_ai_profile(&tc.context, &profile, secret, "hello", from, to).await;
        assert!(!format!("{res1:?}").contains(secret), "{res1:?}");

        let res2 = providers::query_ai_profile(&tc.context, &profile, secret, "trigger-error", from, to).await;
        assert!(!format!("{res2:?}").contains(secret), "{res2:?}");

        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
    }

    #[tokio::test]
    async fn search_cache_excludes_disabled_builtins_and_runs_enabled_ai() {
        let tc = test_ctx(&["ai.ask"]);
        let cache_key = "hello\0en\0zh-CHS";
        let bing_cached = json!({
            "providerKey": "builtin:translation:Bing",
            "serviceId": "bing",
            "serviceLabel": "Bing Translate",
            "kind": "translation",
            "fromLanguage": "en",
            "toLanguage": "zh-CHS",
            "word": "hello",
            "isWord": true,
            "phonetic": "",
            "translation": "必应缓存译文",
            "explanations": [],
            "forms": [],
            "webPhrases": [],
            "examples": [],
            "summaries": [],
            "webUrl": "",
            "error": null
        });
        let google_cached = json!({
            "providerKey": "builtin:translation:Google",
            "serviceId": "google",
            "serviceLabel": "Google Translate",
            "kind": "translation",
            "fromLanguage": "en",
            "toLanguage": "zh-CHS",
            "word": "hello",
            "isWord": true,
            "phonetic": "",
            "translation": "谷歌缓存译文",
            "explanations": [],
            "forms": [],
            "webPhrases": [],
            "examples": [],
            "summaries": [],
            "webUrl": "",
            "error": null
        });
        let ts = storage::now_ms();
        tezbar_extension_sdk::update_store(&tc.context, storage::STORE_NAME, move |s| {
            *s = json!({
                "providers": [{
                    "id": "host-ai-1",
                    "adapter": "tezbar-ai",
                    "preset": "tezbar-ai",
                    "name": "Host AI",
                    "endpoint": "",
                    "website": "",
                    "model": "host-action",
                    "tokenLimitMode": "max-tokens",
                    "jsonOutputMode": "prompt",
                    "wordResultMode": "translation",
                    "enabled": true
                }],
                "providerOrder": [
                    "builtin:translation:Bing",
                    "builtin:translation:Google",
                    "ai:host-ai-1"
                ],
                "cache": {
                    cache_key: {
                        "ts": ts,
                        "data": [bing_cached, google_cached]
                    }
                }
            });
            Ok(())
        })
        .await
        .unwrap();

        tc.reply(Ok(json!("HostAI实时译文")));
        let mut state = json!({});
        let view = tc
            .run(EasyDict.handle(
                &tc.context,
                "easydict",
                "extension:run-command",
                &json!({
                    "argumentValues": {"queryText": "hello"},
                    "preferences": {
                        "language1": "zh-CHS",
                        "language2": "en",
                        "queryCacheMode": "words",
                        "enableYoudaoDictionary": false,
                        "enableLingueeDictionary": false,
                        "enableBingTranslate": true,
                        "enableGoogleTranslate": false,
                        "enableDeepLXTranslate": false
                    }
                }),
                &mut state,
            ))
            .await
            .unwrap();

        let items = view["root"]["children"][0]["children"].as_array().unwrap();
        let subtitles: Vec<&str> = items
            .iter()
            .filter_map(|item| item["props"]["subtitle"].as_str())
            .collect();
        assert!(subtitles.contains(&"Bing Translate"), "{subtitles:?}");
        assert!(!subtitles.contains(&"Google Translate"), "{subtitles:?}");
        assert!(subtitles.contains(&"Host AI"), "{subtitles:?}");
        assert!(items.iter().any(|item| item["props"]["title"] == "HostAI实时译文"));

        let _ = std::fs::remove_dir_all(&tc.context.paths.data_dir);
    }
}
