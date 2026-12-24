use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tokio::{sync::Mutex, task::JoinHandle};

#[derive(Default)]
pub struct Tray {
    context: OnceLock<ExtensionContext>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Tray {
    pub fn initialize(&self, context: &ExtensionContext) -> CoreResult {
        self.context
            .set(context.clone())
            .map_err(|_| "Tray initialized twice")?;
        Ok(json!({"ready":true}))
    }

    pub async fn start<F>(
        &self,
        key: &'static str,
        preferences: Value,
        interval: Duration,
        mut snapshot: F,
    ) -> Result<(), String>
    where
        F: FnMut(&ExtensionContext, &Value) -> Result<Value, String> + Send + 'static,
    {
        let context = self.context.get().ok_or("Tray is uninitialized")?.clone();
        let mut slot = self.task.lock().await;
        let first = snapshot(&context, &preferences)?;
        if let Some(task) = slot.take() {
            task.abort();
            let _ = task.await;
        }
        set(&context, key, &first).await?;
        if let Err(error) = context
            .host(
                "host.background.retain",
                json!({"key":key,"durable":true,"data":preferences}),
            )
            .await
        {
            let _ = set(&context, key, &Value::Null).await;
            return Err(error);
        }
        *slot = Some(tokio::spawn(async move {
            let mut previous = first;
            loop {
                tokio::time::sleep(interval).await;
                if let Ok(next) = snapshot(&context, &preferences) {
                    if next != previous && set(&context, key, &next).await.is_ok() {
                        previous = next;
                    }
                }
            }
        }));
        Ok(())
    }

    pub async fn remove(&self, key: &str) -> CoreResult {
        let context = self.context.get().ok_or("Tray is uninitialized")?;
        let mut slot = self.task.lock().await;
        context
            .host("host.background.release", json!({"key":key}))
            .await?;
        if let Some(task) = slot.take() {
            task.abort();
            let _ = task.await;
        }
        set(context, key, &Value::Null).await?;
        Ok(json!({"removed":true}))
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().take() {
            task.abort();
        }
    }
}

async fn set(context: &ExtensionContext, key: &str, snapshot: &Value) -> Result<(), String> {
    if snapshot.is_null() {
        context
            .host("host.tray.remove", json!({"resourceId":key}))
            .await?;
    } else {
        let mut payload = snapshot.clone();
        payload["resourceId"] = json!(key);
        context.host("host.tray.set", payload).await?;
    }
    Ok(())
}
