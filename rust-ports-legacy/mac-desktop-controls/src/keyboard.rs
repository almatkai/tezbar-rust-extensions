use crate::{
    checkpoint, close, confirm, effect, empty, flag, list, matches_query, row, text, View, RUN,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Layout {
    pub id: String,
    pub name: String,
    pub active: bool,
}

fn layouts() -> Result<Vec<Layout>, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        return crate::fixture::read("layouts.json");
    }
    #[cfg(target_os = "macos")]
    return crate::mac::layouts();
    #[cfg(not(target_os = "macos"))]
    Err("Keyboard Layout Switcher requires macOS".into())
}

fn sorted() -> Result<Vec<Layout>, String> {
    let mut available = layouts()?;
    available.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(available)
}

pub(crate) fn validate(
    available: &[Layout],
    target: &Layout,
    previous: Option<&str>,
) -> Result<(), String> {
    let mut matched = available.iter().filter(|layout| layout.id == target.id);
    if matched.next() != Some(target) || matched.next().is_some() {
        return Err("The selected keyboard input source changed or is no longer selectable".into());
    }
    if available
        .iter()
        .find(|layout| layout.active)
        .map(|layout| layout.id.as_str())
        != previous
    {
        return Err("The current keyboard input source changed. Try again.".into());
    }
    Ok(())
}

async fn activate(
    ctx: &ExtensionContext,
    target: Layout,
    previous: Option<&str>,
    dismiss: bool,
) -> Result<Option<String>, String> {
    validate(&layouts()?, &target, previous)?;
    if target.active {
        return Ok(Some(format!("{} is already active", target.name)));
    }
    if !confirm(
        ctx,
        "Switch Keyboard Layout",
        &format!("Activate {}?", target.name),
        "Switch Layout",
    )
    .await?
    {
        return Ok(None);
    }
    checkpoint(ctx).await?;
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        let mut available = layouts()?;
        validate(&available, &target, previous)?;
        for layout in &mut available {
            layout.active = layout.id == target.id;
        }
        crate::fixture::write("layouts.json", &available)?;
        if dismiss {
            close(ctx).await?;
        }
        return Ok(Some(format!("Activated {}", target.name)));
    }
    #[cfg(target_os = "macos")]
    crate::mac::select_layout(&target, previous)?;
    if dismiss {
        close(ctx).await?;
    }
    Ok(Some(format!("Activated {}", target.name)))
}

pub(crate) async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: Value,
) -> CoreResult {
    let dismiss = flag(state, "closeRaycast");
    let available = sorted()?;
    let previous = available
        .iter()
        .find(|layout| layout.active)
        .map(|layout| layout.id.as_str());
    if command == "toggle" {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let next = available
            .iter()
            .position(|layout| layout.active)
            .map_or(0, |index| index + 1);
        let target = available
            .get(next)
            .or_else(|| available.first())
            .ok_or("No selectable keyboard input sources")?;
        let result = activate(ctx, target.clone(), previous, dismiss).await?;
        return Ok(sdk::no_view(
            result
                .as_deref()
                .unwrap_or("Keyboard layout change cancelled"),
        ));
    }
    match text(&route, "verb") {
        "settings" => {
            effect(
                ctx,
                "host.shell.open",
                json!({"target":"x-apple.systempreferences:com.apple.Keyboard-Settings.extension"}),
            )
            .await?;
        }
        "select" => {
            let target = serde_json::from_value(route["layout"].clone())
                .map_err(|_| "Invalid layout action")?;
            let result = activate(ctx, target, route["previous"].as_str(), dismiss).await?;
            if let Some(message) = result.filter(|_| dismiss) {
                return Ok(sdk::no_view(&message));
            }
        }
        _ => {}
    }
    let mut view = View::default();
    let settings = view.action("Open Keyboard Settings", json!({"verb":"settings"}));
    let mut rows = Vec::new();
    let available = sorted()?;
    let previous = available
        .iter()
        .find(|layout| layout.active)
        .map(|layout| layout.id.as_str());
    for layout in &available {
        if !matches_query(state, &format!("{} {}", layout.name, layout.id)) {
            continue;
        }
        let active = layout.active;
        let actions = if active {
            vec![settings.clone()]
        } else {
            vec![
                view.action(
                    "Activate Layout",
                    json!({"verb":"select","previous":previous,"layout":layout}),
                ),
                settings.clone(),
            ]
        };
        rows.push(row(
            &layout.id,
            &layout.name,
            if active { "Current Layout" } else { "" },
            actions,
        ));
    }
    if rows.is_empty() {
        rows.push(empty(
            "No Matching Layouts",
            "Add input sources in Keyboard Settings or change the search.",
            vec![settings],
        ));
    }
    let root = list(state, "Search available layouts", rows);
    Ok(view.finish(state, "Switch Layouts", root))
}
