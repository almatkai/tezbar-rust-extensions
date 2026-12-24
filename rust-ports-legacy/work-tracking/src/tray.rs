use crate::{gitlab, host, open, storage, text, ui, Account, Adapter, Port};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::{
    sync::{Mutex, Notify},
    time::Instant,
};

#[derive(Default)]
pub struct Trays {
    pub root: OnceLock<ExtensionContext>,
    pub wake: Arc<Notify>,
    menus: Mutex<HashMap<String, Menu>>,
}

struct Menu {
    prefs: Value,
    targets: HashMap<String, String>,
    revision: u64,
    due: Instant,
    account_version: u64,
}

pub fn is_menu(command: &str) -> bool {
    matches!(command, "todomenubar" | "mrmenu" | "issuemenu")
}

fn interval(command: &str) -> Duration {
    Duration::from_secs(if command == "mrmenu" { 300 } else { 900 })
}

pub fn public_preferences(prefs: &Value) -> Value {
    let mut result = json!({});
    for name in [
        "copyURLtoClipboard",
        "showActiveSprintIssues",
        "showAllSprintsIssues",
        "showBacklogIssues",
        "sortByFavourite",
        "baseUrl",
        "branch_name",
        "showRepositoryGroupName",
        "excludeTodoAuthorUsernames",
        "active",
        "flatlist",
        "maxtodos",
        "maxitems",
        "alwaysshow",
        "showtext",
        "assignedLabels",
        "createdLabels",
        "reviewLabels",
        "includeLabels",
        "excludeLabels",
        "hideArchived",
    ] {
        let value = &prefs[name];
        if let Some(value) = value.as_bool() {
            result[name] = json!(value);
        } else if let Some(value) = value.as_str() {
            result[name] = json!(value.chars().take(1000).collect::<String>());
        }
    }
    result
}

fn related_view(command: &str) -> &'static str {
    match command {
        "todomenubar" => "todos",
        "mrmenu" => "mr_my",
        _ => "issue_my",
    }
}

impl Adapter {
    pub async fn activate_tray(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        prefs: &Value,
    ) -> Result<(), String> {
        let port = &self.0;
        let _account = port.account_lock.lock().await;
        let mut menus = port.trays.menus.lock().await;
        let first = !menus.contains_key(command);
        let prefs = public_preferences(prefs);
        let mut menu = Menu {
            prefs,
            targets: HashMap::new(),
            revision: menus.get(command).map_or(0, |m| m.revision),
            due: Instant::now(),
            account_version: 0,
        };
        port.update_menu(ctx, command, &mut menu).await?;
        if let Err(error) = host(
            ctx,
            "host.background.retain",
            json!({"key":command,"durable":true,"data":menu.prefs}),
        )
        .await
        {
            if first {
                let _ = host(ctx, "host.tray.remove", json!({"resourceId":command})).await;
            }
            return Err(error);
        }
        menus.insert(command.to_owned(), menu);
        if !first {
            return Ok(());
        }
        let weak = Arc::downgrade(port);
        let wake = port.trays.wake.clone();
        let key = command.to_owned();
        let root = port
            .trays
            .root
            .get()
            .ok_or("Tezbar did not initialize the tray context.")?
            .clone();
        if let Err(error) = root.clone().spawn(async move {
            loop {
                let period = interval(&key);
                tokio::select! { _ = tokio::time::sleep(period) => {}, _ = wake.notified() => {} }
                let Some(port) = weak.upgrade() else {
                    break;
                };
                let _account = port.account_lock.lock().await;
                let mut menus = port.trays.menus.lock().await;
                let Some(menu) = menus.get_mut(&key) else {
                    break;
                };
                let version = port
                    .account_version
                    .load(std::sync::atomic::Ordering::Relaxed);
                if Instant::now() >= menu.due || version != menu.account_version {
                    let _ = port.update_menu(&root, &key, menu).await;
                }
            }
        }) {
            menus.remove(command);
            let _ = host(ctx, "host.tray.remove", json!({"resourceId":command})).await;
            let _ = host(ctx, "host.background.release", json!({"key":command})).await;
            return Err(error);
        }
        Ok(())
    }
}

impl Port {
    async fn update_menu(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        menu: &mut Menu,
    ) -> Result<(), String> {
        let account: Result<Option<Account>, String> = storage::load(&ctx.paths.data_dir);
        let mut targets = HashMap::new();
        let mut items = vec![];
        menu.revision = menu.revision.wrapping_add(1);
        match account {
            Ok(Some(account)) => {
                let api = self.api(&account);
                match gitlab::menu_rows(&api,command,&menu.prefs).await {
                    Ok((rows,kind)) => {
                        if command == "todomenubar" && rows.is_empty() && menu.prefs["alwaysshow"] == false {
                            host(ctx,"host.tray.remove",json!({"resourceId":command})).await?;
                            menu.targets.clear();
                            menu.due = Instant::now()+interval(command);
                            menu.account_version = self.account_version.load(std::sync::atomic::Ordering::Relaxed);
                            return Ok(());
                        }
                        let limit = text(&menu.prefs,if command == "todomenubar" {"maxtodos"} else {"maxitems"})
                            .parse::<usize>().unwrap_or(10).clamp(1,40);
                        if menu.prefs["showtext"] != false {
                            items.push(json!({"id":"count","title":format!("{} shown by GitLab",rows.len()),"enabled":false}));
                        }
                        for (index,row) in rows.iter().take(limit).enumerate() {
                            let id = format!("row-{}-{index}",menu.revision);
                            let title = ui::clean(&gitlab::menu_title(row,kind),100);
                            let title = if title.trim().is_empty() {"GitLab item".into()} else {title};
                            let url = gitlab::menu_link(&api,row,kind);
                            items.push(json!({"id":id,"title":title,"enabled":url.is_some()}));
                            if let Some(url) = url {targets.insert(id,url);}
                        }
                    }
                    Err(_) => items.push(json!({"id":"message","title":"GitLab is unavailable. Refresh or check your token.","enabled":false})),
                }
            }
            _ => items.push(json!({"id":"message","title":"Connect your GitLab account in Tezbar","enabled":false})),
        }
        items.extend([
            json!({"id":"view","title":"Open in Tezbar"}),
            json!({"id":"configure","title":"Configure Account"}),
            json!({"id":"refresh","title":"Refresh Menu"}),
            json!({"id":"stop","title":"Turn Off Menu"}),
        ]);
        host(
            ctx,
            "host.tray.set",
            json!({"resourceId":command,"title":gitlab::title(command),
            "tooltip":gitlab::title(command),"icon":"resources/gitlab.png","items":items}),
        )
        .await?;
        menu.targets = targets;
        menu.due = Instant::now() + interval(command);
        menu.account_version = self
            .account_version
            .load(std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub async fn tray_event(&self, ctx: &ExtensionContext, params: &Value) -> Result<(), String> {
        let key = text(params, "resourceId");
        let verb = text(params, "actionId");
        let _account = self.account_lock.lock().await;
        let mut menus = self.trays.menus.lock().await;
        let Some(menu) = menus.get_mut(key) else {
            return Ok(());
        };
        match verb {
            "stop" => {
                host(ctx, "host.background.release", json!({"key":key})).await?;
                host(ctx, "host.tray.remove", json!({"resourceId":key})).await?;
                menus.remove(key);
            }
            "refresh" => self.update_menu(ctx, key, menu).await?,
            "view" | "configure" => {
                host(
                    ctx,
                    "host.window.launchCommand",
                    json!({"commandName":related_view(key),
                    "launchContext":{"configure":verb=="configure"}}),
                )
                .await?;
            }
            id if menu.account_version
                == self
                    .account_version
                    .load(std::sync::atomic::Ordering::Relaxed) =>
            {
                if let Some(url) = menu.targets.get(id) {
                    open(ctx, url).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
