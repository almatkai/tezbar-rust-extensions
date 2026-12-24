//! Browsers that Tezbar's list of installed programs may contain.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The name shown, the macOS bundle id, and other names the program has in its list entry.
type Browser = (&'static str, &'static str, &'static [&'static str]);

const KNOWN: [Browser; 14] = [
    ("Safari", "com.apple.Safari", &[]),
    ("Brave", "com.brave.Browser", &["Brave Browser"]),
    ("Chrome", "com.google.Chrome", &["Google Chrome"]),
    ("Firefox", "org.mozilla.firefox", &["Mozilla Firefox"]),
    ("Edge", "com.microsoft.edgemac", &["Microsoft Edge"]),
    ("Opera", "com.operasoftware.Opera", &["Opera Browser"]),
    ("Opera GX", "com.operasoftware.OperaGX", &["Opera GX Browser"]),
    ("Vivaldi", "com.vivaldi.Vivaldi", &[]),
    ("Chromium", "org.chromium.Chromium", &[]),
    ("Arc", "company.thebrowser.Browser", &[]),
    ("Zen", "app.zen-browser.zen", &["Zen Browser"]),
    ("LibreWolf", "io.gitlab.librewolf-community", &[]),
    ("DuckDuckGo", "com.duckduckgo.macos.browser", &[]),
    ("Yandex", "ru.yandex.desktop.yandex-browser", &["Yandex Browser"]),
];

fn path(apps: &[Value], (label, bundle, names): &Browser) -> Option<String> {
    let app = apps.iter().find(|app| {
        let name = ui::text(app, "name");
        ui::text(app, "bundleId").eq_ignore_ascii_case(bundle)
            || name.eq_ignore_ascii_case(label)
            || names.iter().any(|other| name.eq_ignore_ascii_case(other))
    })?;
    Some(ui::text(app, "path").to_owned()).filter(|path| !path.is_empty() && !path.contains('\0'))
}

/// The browsers in `apps` with their paths, in the order of `KNOWN`.
fn installed(apps: &Value) -> Vec<(&'static str, String)> {
    let apps = apps.as_array().map(Vec::as_slice).unwrap_or_default();
    KNOWN.iter().filter_map(|browser| Some((browser.0, path(apps, browser)?))).collect()
}

async fn find(ctx: &ExtensionContext) -> Result<Vec<(&'static str, String)>, String> {
    Ok(installed(&ctx.host("host.apps.list", json!({})).await?))
}

pub async fn names(ctx: &ExtensionContext) -> Result<Vec<&'static str>, String> {
    Ok(find(ctx).await?.into_iter().map(|(label, _)| label).collect())
}

pub async fn open(ctx: &ExtensionContext, browser: &str, target: &str) -> CoreResult {
    let link = web::safe_link(target).ok_or("That link cannot be opened")?;
    let found = find(ctx).await?.into_iter().find(|(label, _)| *label == browser);
    let (_, path) = found.ok_or_else(|| format!("{browser} was not found on this computer"))?;
    let reply = ctx.host("host.shell.openWithApp", json!({"path": link, "appPath": path})).await?;
    ui::checked(reply, "Tezbar could not start that browser")?;
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_known_by_bundle_or_name() {
        let apps = json!([
            {"name": "Firefox Private Browsing", "path": "/p"}, {"name": "google chrome", "path": "/c"},
            {"name": "Браузер", "bundleId": "com.brave.browser", "path": "/b"}, {"name": "Safari", "path": ""}, {},
        ]);
        assert_eq!(installed(&apps), [("Brave", "/b".to_owned()), ("Chrome", "/c".to_owned())]);
        assert!(installed(&Value::Null).is_empty());
    }
}
