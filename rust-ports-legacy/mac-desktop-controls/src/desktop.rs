use crate::{checkpoint, close, confirm, flag};
use serde::{Deserialize, Serialize};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct App {
    pub pid: i32,
    pub bundle_id: String,
    pub path: String,
    pub name: String,
    pub launched: f64,
    pub visible: bool,
}

impl App {
    pub(crate) fn eligible(&self, parent: i32) -> bool {
        self.visible
            && self.pid > 1
            && self.pid != parent
            && self.pid != std::process::id() as i32
            && self.launched.is_finite()
            && self.launched > 0.0
            && self.path.starts_with('/')
            && self.path.ends_with(".app")
            && !self.bundle_id.is_empty()
            && !self.bundle_id.starts_with("com.tezbar.")
            && !matches!(
                self.bundle_id.as_str(),
                "com.apple.dock" | "com.apple.SystemUIServer" | "com.apple.loginwindow"
            )
    }
}

fn running() -> Result<(i32, Vec<App>), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        return Ok((0, crate::fixture::read("apps.json")?));
    }
    #[cfg(target_os = "macos")]
    return Ok((crate::mac::parent_pid(), crate::mac::running_apps()?));
    #[cfg(not(target_os = "macos"))]
    Err("Hide All Apps requires macOS".into())
}

fn hide_current(targets: &[App]) -> Result<(usize, usize), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        let (_, mut apps) = running()?;
        let mut hidden = 0;
        for app in &mut apps {
            if app.eligible(0) && targets.contains(app) {
                app.visible = false;
                hidden += 1;
            }
        }
        crate::fixture::write("apps.json", &apps)?;
        return Ok((hidden, targets.len() - hidden));
    }
    #[cfg(target_os = "macos")]
    return crate::mac::hide_apps(targets);
    #[cfg(not(target_os = "macos"))]
    Err("Hide All Apps requires macOS".into())
}

pub(crate) async fn hide(ctx: &ExtensionContext, state: &serde_json::Value) -> CoreResult {
    let (parent, apps) = running()?;
    let targets: Vec<_> = apps
        .into_iter()
        .filter(|app| app.eligible(parent))
        .collect();
    let dismiss = flag(state, "alsoHideRaycast");
    if targets.is_empty() && !dismiss {
        return Ok(sdk::no_view("No visible apps to hide"));
    }
    let mut names: Vec<_> = targets.iter().take(8).map(|app| app.name.clone()).collect();
    if targets.len() > names.len() {
        names.push(format!("{} more", targets.len() - names.len()));
    }
    if dismiss {
        names.push("Tezbar window".into());
    }
    if !confirm(
        ctx,
        "Hide All Apps",
        &format!("Hide {}?", names.join(", ")),
        "Hide Apps",
    )
    .await?
    {
        return Ok(sdk::no_view("Hide cancelled"));
    }
    checkpoint(ctx).await?;
    let (hidden, skipped) = hide_current(&targets)?;
    if dismiss {
        close(ctx).await?;
    }
    Ok(sdk::no_view(&if skipped == 0 {
        format!("Hidden apps: {hidden}")
    } else {
        format!("Hidden apps: {hidden}. Changed or unavailable apps skipped: {skipped}.")
    }))
}
