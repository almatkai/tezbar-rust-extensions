use crate::{field, hide_window, opt_text, pop_to_root, text, View, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Mutex;

pub const COMMANDS: &[&str] = &["show-one-thing", "set-one-thing", "remove-one-thing"];
const STORE_NAME: &str = "one-thing";
const RESOURCE_ID: &str = "one-thing";
const MAX_ONE_THING_BYTES: usize = 4096;

#[derive(Default)]
pub struct OneThing {
    tray_update: Mutex<()>,
}

impl OneThing {
    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        route: &Value,
    ) -> CoreResult {
        if !cfg!(target_os = "macos") {
            return Err("One Thing requires macOS (Windows does not display tray titles)".into());
        }
        let _update = self.tray_update.lock().await;
        match command {
            "show-one-thing" => handle_show(ctx, operation).await,
            "set-one-thing" => handle_set(ctx, operation, payload, state, route).await,
            "remove-one-thing" => handle_remove(ctx, operation).await,
            _ => Err("Unknown One Thing command".into()),
        }
    }

    pub async fn background_activate(&self, ctx: &ExtensionContext, params: &Value) -> CoreResult {
        if !cfg!(target_os = "macos") {
            return Err("One Thing requires macOS (Windows does not display tray titles)".into());
        }
        if params.get("key").and_then(Value::as_str) != Some(RESOURCE_ID) {
            return Err("Unknown One Thing background key".into());
        }
        let _update = self.tray_update.lock().await;
        let current = read_thing(ctx).await?;
        sync_tray(ctx, current.as_deref()).await?;
        Ok(json!(true))
    }

    pub async fn background_event(&self, ctx: &ExtensionContext, params: &Value) -> CoreResult {
        if !cfg!(target_os = "macos") {
            return Err("One Thing requires macOS (Windows does not display tray titles)".into());
        }
        if params["resourceId"] != RESOURCE_ID {
            return Err("Unknown One Thing tray resource".into());
        }
        match params["actionId"].as_str() {
            Some("remove") => {
                let _update = self.tray_update.lock().await;
                clear_thing(ctx).await?;
                remove_tray_and_release(ctx).await?;
                Ok(sdk::no_view("Removed One Thing"))
            }
            _ => Err("Unknown One Thing tray action".into()),
        }
    }
}

async fn read_thing(ctx: &ExtensionContext) -> Result<Option<String>, String> {
    let store = sdk::read_store(ctx, STORE_NAME).await?;
    Ok(store["oneThing"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned))
}

async fn write_thing(ctx: &ExtensionContext, value: &str) -> Result<String, String> {
    let normalized = value.replace(['\r', '\n'], " ");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err("Enter your One Thing".into());
    }
    if trimmed.len() > MAX_ONE_THING_BYTES {
        return Err("One Thing must be at most 4096 bytes".into());
    }
    let clean = trimmed.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let stored = clean.clone();
    sdk::update_store(ctx, STORE_NAME, move |data| {
        data["oneThing"] = json!(stored.clone());
        let _ = tx.send(stored);
        Ok(())
    })
    .await?;
    rx.recv()
        .map_err(|_| "One Thing store transaction failed".to_string())
}

async fn clear_thing(ctx: &ExtensionContext) -> Result<(), String> {
    sdk::update_store(ctx, STORE_NAME, |data| {
        if let Some(obj) = data.as_object_mut() {
            obj.remove("oneThing");
        }
        Ok(())
    })
    .await?;
    Ok(())
}

async fn sync_tray(ctx: &ExtensionContext, thing: Option<&str>) -> Result<(), String> {
    match thing {
        Some(text) if !text.is_empty() => {
            ctx.host(
                "host.tray.set",
                json!({
                    "resourceId": RESOURCE_ID,
                    "title": text,
                    "tooltip": text,
                    "icon": "resources/command-icon.png",
                    "items": [
                        {
                            "id": "set",
                            "title": "Set One Thing",
                            "commandName": "set-one-thing"
                        },
                        {
                            "id": "remove",
                            "title": "Remove One Thing"
                        }
                    ]
                }),
            )
            .await?;
            if let Err(err) = ctx
                .host(
                    "host.background.retain",
                    json!({
                        "key": RESOURCE_ID,
                        "durable": true,
                        "data": {}
                    }),
                )
                .await
            {
                let _ = ctx
                    .host("host.tray.remove", json!({"resourceId": RESOURCE_ID}))
                    .await;
                return Err(err);
            }
        }
        _ => remove_tray_and_release(ctx).await?,
    }
    Ok(())
}

async fn remove_tray_and_release(ctx: &ExtensionContext) -> Result<(), String> {
    let removed = ctx
        .host("host.tray.remove", json!({"resourceId": RESOURCE_ID}))
        .await;
    let released = ctx
        .host("host.background.release", json!({"key": RESOURCE_ID}))
        .await;
    removed?;
    released?;
    Ok(())
}

async fn handle_show(ctx: &ExtensionContext, operation: &str) -> CoreResult {
    if operation != RUN && operation != REFRESH {
        return Ok(sdk::unchanged());
    }
    let current = read_thing(ctx).await?;
    sync_tray(ctx, current.as_deref()).await?;
    Ok(sdk::unchanged())
}

async fn handle_set(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if operation == RUN {
        let initial = opt_text(&payload["argumentValues"], "oneThing")
            .or_else(|| opt_text(&payload["launchContext"], "oneThing"));
        if let Some(value) = initial {
            let saved = write_thing(ctx, value).await?;
            sync_tray(ctx, Some(&saved)).await?;
            pop_to_root(ctx).await;
            hide_window(ctx).await?;
            return Ok(sdk::no_view(&format!("Set One Thing: {saved}")));
        }
    }

    if operation == ACTION {
        match text(route, "verb") {
            "submit" => {
                let raw = payload["formValues"]["text"].as_str().unwrap_or_default();
                let saved = write_thing(ctx, raw).await?;
                sync_tray(ctx, Some(&saved)).await?;
                pop_to_root(ctx).await;
                hide_window(ctx).await?;
                return Ok(sdk::no_view(&format!("Set One Thing: {saved}")));
            }
            "remove" => {
                clear_thing(ctx).await?;
                remove_tray_and_release(ctx).await?;
                pop_to_root(ctx).await;
                hide_window(ctx).await?;
                return Ok(sdk::no_view("Removed One Thing"));
            }
            _ => return Err("Unsupported One Thing action".into()),
        }
    }

    let existing = read_thing(ctx).await?;
    let mut view = View::default();
    view.submit("Set the Thing", "submit", Value::Null);
    if existing.is_some() {
        view.destructive("Remove the Thing", "remove", Value::Null);
        view.shortcut("x", &["ctrl"]);
    }
    let mut text_field = field(
        "Form.TextField",
        "text",
        "One Thing",
        json!(existing.unwrap_or_default()),
        true,
    );
    text_field["props"]["placeholder"] = json!("Finish the project");
    Ok(view.form(state, "Set One Thing", vec![text_field]))
}

async fn handle_remove(ctx: &ExtensionContext, operation: &str) -> CoreResult {
    if operation != RUN {
        return Ok(sdk::unchanged());
    }
    clear_thing(ctx).await?;
    remove_tray_and_release(ctx).await?;
    pop_to_root(ctx).await;
    hide_window(ctx).await?;
    Ok(sdk::no_view("Removed One Thing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tezbar_extension_sdk::{Extension, ExtensionPaths, TestContext};

    fn test_ctx(dir: &std::path::Path) -> TestContext {
        TestContext::new(
            ExtensionPaths {
                package_dir: dir.to_path_buf(),
                data_dir: dir.to_path_buf(),
                temp_dir: dir.to_path_buf(),
            },
            &[
                "tray.set",
                "tray.remove",
                "background.retain",
                "background.release",
                "window.visibility",
                "host.navigation.popToRoot",
            ],
        )
    }

    #[tokio::test]
    async fn set_show_remove_and_rejects_empty() {
        let dir = tempdir().unwrap();
        let t = test_ctx(dir.path());
        t.reply(Ok(json!(true)));
        t.reply(Ok(json!({"retained": true, "key": "one-thing"})));
        t.reply(Ok(json!(true)));
        t.reply(Ok(json!({"retained": false, "key": "one-thing"})));

        let saved = t
            .run(write_thing(&t.context, "  Ship v1 \n"))
            .await
            .unwrap();
        assert_eq!(saved, "Ship v1");
        assert_eq!(
            t.run(read_thing(&t.context)).await.unwrap().as_deref(),
            Some("Ship v1")
        );
        assert!(t.run(write_thing(&t.context, "   ")).await.is_err());

        t.run(sync_tray(&t.context, Some("Ship v1"))).await.unwrap();
        let calls = t.calls();
        assert_eq!(calls[0]["method"], "host.tray.set");
        assert_eq!(calls[0]["params"]["title"], "Ship v1");
        assert_eq!(
            calls[0]["params"]["items"][0]["commandName"],
            "set-one-thing"
        );
        assert_eq!(calls[1]["method"], "host.background.retain");
        assert_eq!(calls[1]["params"]["key"], "one-thing");
        assert_eq!(calls[1]["params"]["durable"], true);

        t.run(clear_thing(&t.context)).await.unwrap();
        assert_eq!(t.run(read_thing(&t.context)).await.unwrap(), None);
        t.run(sync_tray(&t.context, None)).await.unwrap();
        let calls = t.calls();
        assert_eq!(calls[2]["method"], "host.tray.remove");
        assert_eq!(calls[3]["method"], "host.background.release");
        assert_eq!(calls[3]["params"]["key"], "one-thing");

        let _ = crate::Port::one_thing().id();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn durable_background_activate_restores_and_rolls_back_on_retain_failure() {
        let dir = tempdir().unwrap();
        let port = OneThing::default();

        let t = test_ctx(dir.path());
        t.reply(Ok(json!(true)));
        t.reply(Err("Too many background leases".into()));
        t.reply(Ok(json!(true)));
        t.run(write_thing(&t.context, "Focus")).await.unwrap();
        let err = t
            .run(sync_tray(&t.context, Some("Focus")))
            .await
            .unwrap_err();
        assert!(err.contains("Too many background leases"));
        let methods: Vec<_> = t
            .calls()
            .into_iter()
            .map(|c| c["method"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            methods,
            vec![
                "host.tray.set",
                "host.background.retain",
                "host.tray.remove"
            ]
        );

        let t2 = test_ctx(dir.path());
        t2.reply(Ok(json!(true)));
        t2.reply(Ok(json!({"retained": true, "key": "one-thing"})));
        t2.run(port.background_activate(&t2.context, &json!({"key": "one-thing", "data": {}})))
            .await
            .unwrap();
        let calls2 = t2.calls();
        assert_eq!(calls2[0]["method"], "host.tray.set");
        assert_eq!(calls2[0]["params"]["title"], "Focus");
        assert_eq!(calls2[1]["method"], "host.background.retain");

        assert!(t2
            .run(port.background_activate(&t2.context, &json!({"key": "wrong"})))
            .await
            .is_err());
    }
}
