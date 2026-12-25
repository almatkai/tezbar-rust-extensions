//! Opening several links, in the default browser or in one from Tezbar's list of installed programs.
//! The table comes from the accepted lane `search-sites`.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The name shown, the macOS bundle id, and other names the program has in its list entry.
type Browser = (&'static str, &'static str, &'static [&'static str]);

const KNOWN: [Browser; 15] = [
    ("Chrome", "com.google.Chrome", &["Google Chrome"]),
    ("Safari", "com.apple.Safari", &[]),
    ("Firefox", "org.mozilla.firefox", &["Mozilla Firefox"]),
    ("Edge", "com.microsoft.edgemac", &["Microsoft Edge"]),
    ("Brave", "com.brave.Browser", &["Brave Browser"]),
    ("Opera", "com.operasoftware.Opera", &["Opera Browser"]),
    ("Vivaldi", "com.vivaldi.Vivaldi", &[]),
    ("Chromium", "org.chromium.Chromium", &[]),
    ("Arc", "company.thebrowser.Browser", &[]),
    ("Dia", "company.thebrowser.dia", &[]),
    ("Comet", "ai.perplexity.comet", &["Perplexity Comet"]),
    ("SigmaOS", "com.sigmaos.sigmaos.macos", &[]),
    ("Zen", "app.zen-browser.zen", &["Zen Browser"]),
    ("LibreWolf", "io.gitlab.librewolf-community", &[]),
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

/// The browsers on this computer with their paths, in the order of `KNOWN`.
pub async fn installed(ctx: &ExtensionContext) -> Result<Vec<(&'static str, String)>, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    Ok(KNOWN.iter().filter_map(|browser| Some((browser.0, path(kit::list(&apps), browser)?))).collect())
}

/// Opens the links one after the other. `browser` is empty for the default browser.
pub async fn open_all(ctx: &ExtensionContext, links: &[String], browser: &str) -> CoreResult {
    let program = if browser.is_empty() {
        None
    } else {
        let found = installed(ctx).await?.into_iter().find(|(label, _)| *label == browser);
        Some(found.ok_or_else(|| format!("{} was not found on this computer. Edit the entry and choose another browser.", kit::line(browser)))?.1)
    };
    for (done, link) in links.iter().enumerate() {
        let opened = match &program {
            None => ui::open_url(ctx, link).await,
            Some(program) => open_with(ctx, program, link).await,
        };
        if let Err(reason) = opened {
            return Err(if done == 0 { reason } else { format!("Opened {done} of {} links. {reason}", links.len()) });
        }
    }
    Ok(ui::hud(&format!("Opened {}", kit::count(links.len(), "link"))))
}

async fn open_with(ctx: &ExtensionContext, program: &str, link: &str) -> CoreResult {
    let link = web::safe_link(link).ok_or("That link cannot be opened")?;
    let reply = ctx.host("host.shell.openWithApp", json!({"path": link, "appPath": program})).await?;
    ui::checked(reply, "Tezbar could not start that browser")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_known_by_bundle_or_name() {
        let apps = [
            json!({"name": "Firefox Private Browsing", "path": "/p"}),
            json!({"name": "google chrome", "path": "/c"}),
            json!({"name": "Браузер", "bundleId": "com.brave.browser", "path": "/b"}),
            json!({"name": "Safari", "path": ""}),
            json!(7),
        ];
        let found: Vec<_> = KNOWN.iter().filter_map(|known| Some((known.0, path(&apps, known)?))).collect();
        assert_eq!(found, [("Chrome", "/c".to_owned()), ("Brave", "/b".to_owned())]);
    }
}
