use crate::{checkpoint, confirm, effect, empty, list, matches_query, row, section, View, RUN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Mutex;

pub(crate) const MENU: &str = "display-modes-status-menu-bar";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Mode {
    pub id: i32,
    pub width: usize,
    pub height: usize,
    pub pixels_wide: usize,
    pub pixels_high: usize,
    pub hz: f64,
    pub safe: bool,
    pub suitable: bool,
}

impl Mode {
    fn label(&self) -> String {
        let rate = if self.hz > 0.0 {
            format!("{} Hz", self.hz)
        } else {
            "Variable / unspecified Hz".into()
        };
        format!(
            "{} × {} · {}× · {rate}",
            self.width,
            self.height,
            self.pixels_wide as f64 / self.width as f64
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Display {
    pub id: u32,
    pub uuid: String,
    pub built_in: bool,
    pub current: Mode,
    pub modes: Vec<Mode>,
}

impl Display {
    fn label(&self) -> String {
        format!(
            "Display {} ({})",
            self.id,
            if self.built_in {
                "Built-in"
            } else {
                "External"
            }
        )
    }

    fn eligible(&self, mode: &Mode) -> bool {
        mode.safe
            && mode.suitable
            && self.modes.iter().filter(|item| item.id == mode.id).count() == 1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Change {
    pub id: u32,
    pub uuid: String,
    pub current: Mode,
    pub target: Mode,
}

impl Change {
    fn new(display: &Display, target: &Mode) -> Self {
        Self {
            id: display.id,
            uuid: display.uuid.clone(),
            current: display.current.clone(),
            target: target.clone(),
        }
    }
}

pub(crate) fn validate<'a>(
    displays: &'a [Display],
    change: &Change,
) -> Result<&'a Display, String> {
    let display = displays
        .iter()
        .find(|display| display.id == change.id && display.uuid == change.uuid)
        .ok_or("The selected display is no longer connected")?;
    if display.current != change.current {
        return Err("The current display mode changed. Review the available modes again.".into());
    }
    if !display.modes.contains(&change.target) || !display.eligible(&change.target) {
        return Err("The selected display mode is no longer safe and available".into());
    }
    Ok(display)
}

fn displays() -> Result<Vec<Display>, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        return crate::fixture::read("displays.json");
    }
    #[cfg(target_os = "macos")]
    return crate::mac::displays();
    #[cfg(not(target_os = "macos"))]
    Err("Display Modes requires macOS".into())
}

async fn apply(ctx: &ExtensionContext, change: &Change) -> Result<String, String> {
    let current = displays()?;
    let display = validate(&current, change)?;
    if change.current == change.target {
        return Ok(format!(
            "{} is already at {}",
            display.label(),
            change.target.label()
        ));
    }
    if !confirm(
        ctx,
        "Change Display Mode",
        &format!("Set {} to {}?", display.label(), change.target.label()),
        "Change Mode",
    )
    .await?
    {
        return Ok("Display mode change cancelled".into());
    }
    checkpoint(ctx).await?;
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        let mut fresh = displays()?;
        validate(&fresh, change)?;
        for display in &mut fresh {
            if display.id == change.id {
                display.current = change.target.clone();
            }
        }
        crate::fixture::write("displays.json", &fresh)?;
        return Ok(format!(
            "Display {} changed to {}",
            change.id,
            change.target.label()
        ));
    }
    #[cfg(target_os = "macos")]
    crate::mac::set_display(change)?;
    Ok(format!(
        "Display {} changed to {}",
        change.id,
        change.target.label()
    ))
}

fn positive(args: &Value, key: &str) -> Result<u32, String> {
    let value = args[key]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| args[key].as_str()?.trim().parse().ok())
        .filter(|n| *n > 0);
    value.ok_or_else(|| format!("{key} must be a positive integer"))
}

fn closest(display: &Display, height: u32, hz: Option<u32>) -> Option<&Mode> {
    let dimension_score = |difference: f64| {
        if difference == 0.0 {
            1500.0
        } else {
            (1000.0 - difference).max(0.0)
        }
    };
    let score = |mode: &Mode| {
        dimension_score((mode.height as f64 - f64::from(height)).abs())
            + hz.map_or(0.0, |hz| dimension_score((mode.hz - f64::from(hz)).abs()))
    };
    display
        .modes
        .iter()
        .filter(|mode| display.eligible(mode))
        .max_by(|a, b| {
            score(a)
                .total_cmp(&score(b))
                .then_with(|| (*a == &display.current).cmp(&(*b == &display.current)))
        })
}

fn sorted_modes(display: &Display) -> Vec<&Mode> {
    let mut modes: Vec<_> = display
        .modes
        .iter()
        .filter(|mode| display.eligible(mode))
        .collect();
    modes.sort_by(|a, b| {
        (b.width * b.height)
            .cmp(&(a.width * a.height))
            .then_with(|| b.hz.total_cmp(&a.hz))
    });
    modes
}

enum MenuAction {
    Change(Change),
    Refresh,
    Remove,
}

#[derive(Default)]
pub(crate) struct Menu {
    retained: bool,
    next_id: u64,
    actions: HashMap<String, MenuAction>,
}

impl Menu {
    pub(crate) fn schedule_refresh(
        ctx: &ExtensionContext,
        menu: Arc<Mutex<Self>>,
    ) -> Result<(), String> {
        let background = ctx.clone();
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                if let Err(error) = menu.lock().await.refresh(&background).await {
                    eprintln!("Display Modes refresh: {error}");
                }
            }
        })
    }

    pub(crate) async fn start(
        &mut self,
        ctx: &ExtensionContext,
        restore: bool,
    ) -> Result<(), String> {
        let needs_lease = !self.retained;
        if needs_lease {
            effect(
                ctx,
                "host.background.retain",
                json!({"key":MENU,"durable":true,"data":{}}),
            )
            .await?;
            self.retained = true;
        }
        let result = self.refresh(ctx).await;
        if result.is_err() && needs_lease && !restore {
            self.release(ctx).await?;
        }
        result
    }

    pub(crate) async fn refresh(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        if !self.retained {
            return Ok(());
        }
        let mut actions = HashMap::new();
        let mut items = Vec::new();
        match displays() {
            Ok(inventory) if !inventory.is_empty() => {
                // The host accepts 128 entries including all submenu children.
                // Reserve three controls, share the rest across displays, and
                // leave the searchable list available for any overflow.
                const DISPLAY_SLOTS: usize = 128 - 3;
                let count = inventory.len().min(DISPLAY_SLOTS / 2);
                let mode_slots = DISPLAY_SLOTS / count - 2;
                for display in inventory.iter().take(count) {
                    let mut modes = vec![self.item(
                        format!("Current: {}", display.current.label()),
                        json!({"kind":"section"}),
                    )];
                    for mode in sorted_modes(display)
                        .into_iter()
                        .filter(|mode| **mode != display.current)
                        .take(mode_slots)
                    {
                        let item = self.item(mode.label(), json!({}));
                        actions.insert(
                            crate::text(&item, "id").to_owned(),
                            MenuAction::Change(Change::new(display, mode)),
                        );
                        modes.push(item);
                    }
                    items.push(self.item(display.label(), json!({"kind":"submenu","items":modes})));
                }
            }
            Ok(_) => items.push(self.item("No active displays", json!({"kind":"section"}))),
            Err(error) => {
                eprintln!("Display Modes inventory: {error}");
                items.push(self.item("Displays unavailable", json!({"kind":"section"})));
            }
        }
        items.push(self.item("Browse All Modes…", json!({"commandName":"index"})));
        for (title, action) in [
            ("Refresh Displays", MenuAction::Refresh),
            ("Remove Display Modes", MenuAction::Remove),
        ] {
            let item = self.item(title, json!({}));
            actions.insert(crate::text(&item, "id").to_owned(), action);
            items.push(item);
        }
        effect(
            ctx,
            "host.tray.set",
            json!({
                "resourceId":MENU, "title":"Display Modes",
                "tooltip":"Change display resolution or refresh rate",
                "icon":"resources/display-icon.png", "items":items,
            }),
        )
        .await?;
        self.actions = actions;
        Ok(())
    }

    fn item(&mut self, title: impl Into<String>, mut fields: Value) -> Value {
        self.next_id += 1;
        fields["id"] = json!(format!("display-{}", self.next_id));
        fields["title"] = json!(title.into());
        fields
    }

    pub(crate) async fn event(&mut self, ctx: &ExtensionContext, params: &Value) -> CoreResult {
        if params["resourceId"] != MENU {
            return Ok(sdk::unchanged());
        }
        let id = crate::text(params, "actionId");
        let result = match self.actions.get(id) {
            Some(MenuAction::Remove) => {
                async {
                    self.release(ctx).await?;
                    self.remove(ctx).await?;
                    Ok("Display Modes removed".into())
                }
                .await
            }
            Some(MenuAction::Refresh) if self.retained => self
                .refresh(ctx)
                .await
                .map(|()| "Displays refreshed".into()),
            Some(MenuAction::Change(change)) if self.retained => {
                let change = change.clone();
                self.actions.remove(id);
                let result = apply(ctx, &change).await;
                let refresh = self.refresh(ctx).await;
                result.and_then(|message| refresh.map(|()| message))
            }
            _ => return Ok(sdk::unchanged()),
        };
        // beta.24 stops the worker on a background RPC error. A rejected
        // selection or transient effect failure must leave the menu usable.
        let message = result.unwrap_or_else(|error| {
            eprintln!("Display Modes menu: {error}");
            error
        });
        Ok(sdk::no_view(&message))
    }

    async fn release(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        if self.retained {
            effect(ctx, "host.background.release", json!({"key":MENU})).await?;
            self.retained = false;
        }
        Ok(())
    }

    async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        effect(ctx, "host.tray.remove", json!({"resourceId":MENU})).await?;
        self.actions.clear();
        Ok(())
    }

    pub(crate) async fn shutdown(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        // Remove this worker's item but preserve the durable lease for restart.
        if !self.actions.is_empty() {
            self.remove(ctx).await?;
        }
        Ok(())
    }
}

pub(crate) async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: Value,
) -> CoreResult {
    if command == "quick-display-mode" {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let args = &payload["argumentValues"];
        let id = positive(args, "display")?;
        let height = positive(args, "height")?;
        let hz = if args["refreshRate"].is_null()
            || args["refreshRate"]
                .as_str()
                .is_some_and(|s| s.trim().is_empty())
        {
            None
        } else {
            Some(positive(args, "refreshRate")?)
        };
        let inventory = displays()?;
        let display = inventory
            .iter()
            .find(|display| display.id == id)
            .ok_or_else(|| {
                let ids: Vec<_> = inventory
                    .iter()
                    .map(|display| display.id.to_string())
                    .collect();
                format!(
                    "Display {id} is unavailable. Connected display IDs: {}",
                    ids.join(", ")
                )
            })?;
        let mode = closest(display, height, hz).ok_or("No safe display mode is available")?;
        return Ok(sdk::no_view(
            &apply(ctx, &Change::new(display, mode)).await?,
        ));
    }
    if route.is_object() {
        let change = serde_json::from_value(route).map_err(|_| "Invalid display mode action")?;
        apply(ctx, &change).await?;
    }
    let mut view = View::default();
    let mut groups = Vec::new();
    for display in displays()? {
        let display_title = display.label();
        let mut rows = Vec::new();
        for mode in sorted_modes(&display) {
            let label = mode.label();
            if !matches_query(state, &format!("{display_title} {label}")) {
                continue;
            }
            let current = *mode == display.current;
            let action = (!current)
                .then(|| view.action("Set Display Mode", json!(Change::new(&display, mode))));
            rows.push(row(
                &format!("{}-{}", display.id, mode.id),
                &label,
                if current { "Current" } else { "" },
                action.into_iter().collect(),
            ));
        }
        if !rows.is_empty() {
            groups.push(section(&display_title, rows));
        }
    }
    if groups.is_empty() {
        groups.push(empty(
            "No Matching Display Modes",
            "Connect a display or change the search.",
            vec![],
        ));
    }
    Ok(view.finish(
        state,
        "Display Modes",
        list(state, "Search displays and modes", groups),
    ))
}
