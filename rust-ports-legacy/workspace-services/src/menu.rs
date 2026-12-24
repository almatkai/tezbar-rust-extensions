use crate::{array, host, open, text, toggl, ui, zoom, Port, Provider};
use reqwest::Client;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Mutex;
use url::Url;

#[derive(Default)]
pub struct Tray {
    root: OnceLock<ExtensionContext>,
    active: Mutex<Option<Active>>,
}

struct Active {
    key: &'static str,
    icon: &'static str,
    provider: Provider,
    client: Client,
    tokens: zoom::Tokens,
    preferences: Value,
    links: HashMap<String, Url>,
    revision: u64,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Tray {
    pub fn initialize(&self, ctx: &ExtensionContext) {
        let _ = self.root.set(ctx.clone());
    }

    pub async fn activate(
        self: &Arc<Self>,
        port: &Port,
        ctx: &ExtensionContext,
        command: &str,
        preferences: &Value,
    ) -> Result<(), String> {
        let (key, icon, seconds) = match command {
            "menuBar" => ("menuBar", "resources/command-icon.png", 30),
            "this-week-meetings" => ("this-week-meetings", "resources/zoom.png", 900),
            _ => return Err("Unknown menu command.".into()),
        };
        let root = self
            .root
            .get()
            .ok_or("Tezbar did not initialize tray support.")?
            .clone();
        let mut active = self.active.lock().await;
        if let Some(menu) = active.as_mut() {
            if preferences.is_object() {
                menu.preferences = preferences.clone();
            }
            return menu.refresh(ctx).await;
        }
        let mut menu = Active {
            key,
            icon,
            provider: port.provider,
            client: port.client.clone(),
            tokens: port.zoom_tokens.clone(),
            preferences: preferences.clone(),
            links: HashMap::new(),
            revision: 0,
            cancel: None,
        };
        menu.refresh(ctx).await?;
        if let Err(error) = host(
            ctx,
            "host.background.retain",
            json!({"key":key,"durable":false}),
        )
        .await
        {
            let _ = host(ctx, "host.tray.remove", json!({"resourceId":key})).await;
            return Err(error);
        }
        let weak = Arc::downgrade(self);
        let background = root.clone();
        let (cancel, mut cancelled) = tokio::sync::oneshot::channel();
        if let Err(error) = root.spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut cancelled => break,
                    _ = tokio::time::sleep(Duration::from_secs(seconds)) => {},
                }
                let Some(tray) = weak.upgrade() else { break };
                let mut active = tray.active.lock().await;
                let Some(menu) = active.as_mut() else { break };
                let _ = menu.refresh(&background).await;
            }
        }) {
            let _ = host(ctx, "host.tray.remove", json!({"resourceId":key})).await;
            let _ = host(ctx, "host.background.release", json!({"key":key})).await;
            return Err(error);
        }
        menu.cancel = Some(cancel);
        *active = Some(menu);
        Ok(())
    }

    pub async fn event(&self, ctx: &ExtensionContext, params: &Value) -> Result<(), String> {
        let mut active = self.active.lock().await;
        let Some(menu) = active
            .as_mut()
            .filter(|menu| menu.key == text(params, "resourceId"))
        else {
            return Ok(());
        };
        match text(params, "actionId") {
            "refresh" => menu.refresh(ctx).await?,
            "stop" if matches!(menu.provider, Provider::Toggl) => {
                toggl::Toggl::new(&menu.client, &menu.preferences)?
                    .stop()
                    .await?;
                menu.refresh(ctx).await?;
            }
            "hide" => {
                host(ctx, "host.tray.remove", json!({"resourceId":menu.key})).await?;
                let key = menu.key;
                if let Some(cancel) = menu.cancel.take() {
                    let _ = cancel.send(());
                }
                *active = None;
                host(ctx, "host.background.release", json!({"key":key})).await?;
            }
            id => {
                if let Some(link) = menu.links.get(id) {
                    open(ctx, link).await?;
                }
            }
        }
        Ok(())
    }
}

impl Active {
    async fn refresh(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let mut items = Vec::new();
        let mut links = HashMap::new();
        let mut title = if matches!(self.provider, Provider::Toggl) {
            "Toggl Track".to_owned()
        } else {
            "Zoom This Week".to_owned()
        };
        let revision = self.revision.wrapping_add(1);
        match self.provider {
            Provider::Toggl => {
                let result = match toggl::Toggl::new(&self.client, &self.preferences) {
                    Ok(api) => api.current().await,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(entry) if entry.is_object() => {
                        title = format!(
                            "{} · {}",
                            ui::clean(toggl::entry_title(&entry), 54),
                            toggl::elapsed(&entry)
                        );
                        items.push(json!({"id":"stop","title":"Stop Timer"}));
                    }
                    Ok(_) => {
                        items.push(json!({"id":"empty","title":"No Running Timer","enabled":false}))
                    }
                    Err(error) => items.push(json!({"id":"error","title":error,"enabled":false})),
                }
            }
            Provider::Zoom => {
                let result = match zoom::Zoom::new(&self.client, &self.tokens, &self.preferences) {
                    Ok(api) => api.meetings("").await,
                    Err(error) => Err(error),
                };
                let result = result
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|response| array(&response["meetings"]));
                match result {
                    Ok(meetings) => {
                        for (index, meeting) in meetings
                            .iter()
                            .filter(|meeting| zoom::this_week(meeting))
                            .take(25)
                            .enumerate()
                        {
                            if let Some(url) = zoom::join_link(meeting) {
                                let id = format!("meeting-{revision}-{index}");
                                items.push(
                                    json!({"id":id,"title":ui::clean(zoom::label(meeting),90)}),
                                );
                                links.insert(id, url);
                            }
                        }
                        if items.is_empty() {
                            items.push(json!({"id":"empty","title":"No Meetings This Week","enabled":false}));
                        }
                    }
                    Err(error) => items.push(json!({"id":"error","title":error,"enabled":false})),
                }
            }
            _ => return Err("This extension has no tray command.".into()),
        }
        items.extend([
            json!({"id":"refresh","title":"Refresh"}),
            json!({"id":"hide","title":"Hide Menu"}),
        ]);
        host(
            ctx,
            "host.tray.set",
            json!({
                "resourceId":self.key,"title":title,"tooltip":title,"icon":self.icon,"items":items
            }),
        )
        .await?;
        self.revision = revision;
        self.links = links;
        Ok(())
    }
}
