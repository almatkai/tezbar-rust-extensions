use crate::{accepted, copy, pref_flag, RUN};
#[cfg(any(target_os = "macos", test))]
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
#[cfg(any(target_os = "macos", test))]
use url::Url;

#[derive(Default)]
pub struct Adapter;

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Frontmost {
    bundle_id: String,
    name: String,
    app_path: String,
    window_title: String,
    document: String,
    picker_paths: Vec<String>,
    url: String,
    tab_title: String,
    browser: bool,
}

struct CopyValue {
    text: String,
    tip: String,
    emoji: &'static str,
}

fn path_text(path: &str, home: Option<&Path>) -> String {
    if let Some(relative) = home.and_then(|home| Path::new(path).strip_prefix(home).ok()) {
        if relative.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~{}{}", std::path::MAIN_SEPARATOR, relative.display());
    }
    path.into()
}

fn tip(text: &str, budget: usize) -> String {
    let chars: Vec<_> = text.lines().next().unwrap_or_default().chars().collect();
    if chars.len() <= budget {
        return chars.into_iter().collect();
    }
    let head = (budget - 1) * 3 / 4;
    let tail = budget - 1 - head;
    format!(
        "{}\u{2026}{}",
        chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

fn paths_value(
    paths: Vec<String>,
    prefs: &Value,
    home: Option<&Path>,
) -> Result<CopyValue, String> {
    if paths.is_empty()
        || paths.len() > 128
        || paths.iter().any(|p| p.is_empty() || p.contains('\0'))
    {
        return Err("No usable file or folder path was selected.".into());
    }
    let home = home.filter(|_| pref_flag(prefs, "useTildeForHome", false));
    let paths = paths
        .into_iter()
        .map(|p| path_text(&p, home))
        .collect::<Vec<_>>();
    let separator = match prefs["multiPathSeparator"].as_str() {
        Some(" ") => " ",
        Some(",") => ",",
        Some(";") => ";",
        Some(":") => ":",
        _ => "\n",
    };
    let count = if paths.len() > 1 {
        format!(" (+{})", paths.len() - 1)
    } else {
        String::new()
    };
    Ok(CopyValue {
        text: paths.join(separator),
        tip: format!("{}{count}", tip(&paths[0], 46 - count.len())),
        emoji: if paths.len() > 1 {
            "\u{1f4d1}"
        } else {
            "\u{1f4c4}"
        },
    })
}

#[cfg(any(target_os = "macos", test))]
fn document_path(raw: &str) -> Option<String> {
    if raw.starts_with('/') {
        return Some(raw.into());
    }
    let url = Url::parse(raw).ok()?;
    url.to_file_path().ok()?.into_os_string().into_string().ok()
}

#[cfg(any(target_os = "macos", test))]
fn frontmost_value(
    frontmost: &Frontmost,
    prefs: &Value,
    home: Option<&Path>,
) -> Result<CopyValue, String> {
    if !frontmost.picker_paths.is_empty() {
        return paths_value(frontmost.picker_paths.clone(), prefs, home);
    }
    if let Some(path) = document_path(&frontmost.document) {
        return paths_value(vec![path], prefs, home);
    }
    if !frontmost.url.is_empty() {
        let parsed = Url::parse(&frontmost.url)
            .map_err(|_| "The active tab did not provide a valid URL.")?;
        let text = match (prefs["copyUrlContent"].as_str(), parsed.host_str()) {
            (Some("Protocol://host/pathname"), Some(host)) => {
                format!("{}://{host}{}", parsed.scheme(), parsed.path())
            }
            (Some("Protocol://host"), Some(host)) => format!("{}://{host}", parsed.scheme()),
            (Some("Host"), Some(host)) => host.into(),
            _ => frontmost.url.clone(),
        };
        let title = if frontmost.tab_title.is_empty() {
            &frontmost.window_title
        } else {
            &frontmost.tab_title
        };
        return Ok(CopyValue {
            tip: tip(&text, 46),
            text: if pref_flag(prefs, "showTabTitle", false) && !title.is_empty() {
                format!("{title}\n{text}")
            } else {
                text
            },
            emoji: "\u{1f517}",
        });
    }
    if frontmost.browser {
        return Err("The active tab URL is unavailable. Check macOS Automation permissions or use Safari or a supported Chromium browser.".into());
    }
    let (text, emoji) = match prefs["copyWhenUnSupported"]
        .as_str()
        .unwrap_or("windowTitle")
    {
        "windowTitle" => (&frontmost.window_title, "\u{1f5a5}"),
        "appName" => (&frontmost.name, "\u{1f4bb}"),
        "appPath" => (&frontmost.app_path, "\u{1f4c2}"),
        "bundleId" => (&frontmost.bundle_id, "\u{1faaa}"),
        _ => return Err("Nothing to copy for the frontmost app.".into()),
    };
    if text.is_empty() {
        return Err("The frontmost app did not expose the requested information.".into());
    }
    Ok(CopyValue {
        text: text.clone(),
        tip: tip(text, 46),
        emoji,
    })
}

async fn selected_paths(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let result = ctx
        .host(
            "host.selection.read",
            json!({
                "kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":true
            }),
        )
        .await?;
    serde_json::from_value(result).map_err(|_| "Tezbar returned an invalid file selection.".into())
}

#[cfg(target_os = "macos")]
async fn script(language: &str, input: &str) -> Result<Vec<u8>, String> {
    use std::process::Stdio;
    use std::time::Duration;
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command
        .args(["-l", language, "-e", input])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(6), command.output())
        .await
        .map_err(|_| "macOS Automation did not respond in time.")?
        .map_err(|_| "Could not start macOS Automation.")?;
    if !output.status.success() || output.stdout.len() > 1024 * 1024 {
        return Err("macOS Automation could not read the frontmost window.".into());
    }
    Ok(output.stdout)
}

#[cfg(target_os = "macos")]
async fn capture(
    ctx: &ExtensionContext,
    prefs: &Value,
    home: Option<&Path>,
) -> Result<CopyValue, String> {
    let info: Frontmost = serde_json::from_slice(
        &script("JavaScript", include_str!("copy_path/frontmost.js")).await?,
    )
    .map_err(|_| "macOS returned an invalid frontmost application.")?;
    match info.bundle_id.as_str() {
        "com.apple.finder" => {
            let mut paths = selected_paths(ctx).await?;
            if paths.is_empty() {
                // With only the Finder desktop focused there may be no window target.
                let output = script(
                    "AppleScript",
                    include_str!("copy_path/finder-desktop.applescript"),
                )
                .await?;
                let output =
                    String::from_utf8(output).map_err(|_| "Finder returned an invalid path.")?;
                let path = output.strip_suffix('\n').unwrap_or(&output);
                if let Some(path) = document_path(path) {
                    paths.push(path);
                }
            }
            paths_value(paths, prefs, home)
        }
        "com.jinghaoshe.qspace.pro" => {
            let output =
                script("AppleScript", include_str!("copy_path/qspace.applescript")).await?;
            let output =
                String::from_utf8(output).map_err(|_| "QSpace returned an invalid path.")?;
            let paths = output
                .lines()
                .filter(|s| !s.is_empty())
                .map(|s| document_path(s).ok_or("QSpace returned a non-local path."))
                .collect::<Result<Vec<_>, _>>()?;
            paths_value(paths, prefs, home)
        }
        _ => frontmost_value(&info, prefs, home),
    }
}

#[cfg(not(target_os = "macos"))]
async fn capture(
    ctx: &ExtensionContext,
    prefs: &Value,
    home: Option<&Path>,
) -> Result<CopyValue, String> {
    paths_value(selected_paths(ctx).await?, prefs, home)
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.copy-path"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["copy-path"]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            let prefs = &payload["preferences"];
            let hidden = ctx
                .host("host.window.visibility", json!({"visible":false}))
                .await?;
            if !accepted(&hidden) {
                return Err("Tezbar could not restore focus to the active app.".into());
            }
            let home = pref_flag(prefs, "useTildeForHome", false)
                .then(std::env::home_dir)
                .flatten();
            let content = capture(ctx, prefs, home.as_deref()).await?;
            copy(ctx, &content.text).await?;
            let text = if !pref_flag(prefs, "showCopyTip", true) {
                String::new()
            } else if pref_flag(prefs, "showHudEmoji", true) {
                format!("{} {}", content.emoji, content.tip)
            } else {
                content.tip
            };
            Ok(sdk::no_view(&text))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_and_abbreviates_paths_without_prefix_collisions() {
        let home = Path::new(if cfg!(windows) {
            "C:\\Users\\Test"
        } else {
            "/Users/Test"
        });
        let file = home.join("A file.txt").to_string_lossy().into_owned();
        let sibling = home
            .with_file_name("Testing")
            .join("B.txt")
            .to_string_lossy()
            .into_owned();
        let prefs = json!({"multiPathSeparator":";","useTildeForHome":true});
        let value = paths_value(vec![file, sibling.clone()], &prefs, Some(home)).unwrap();
        assert_eq!(
            value.text,
            format!("~{}A file.txt;{sibling}", std::path::MAIN_SEPARATOR)
        );
        assert!(value.tip.ends_with("(+1)"));
        assert!(tip(&"\u{1f680}".repeat(90), 46).chars().count() <= 46);
        assert!(paths_value(vec![], &prefs, Some(home)).is_err());
    }

    #[test]
    fn active_tab_formats_and_title_without_reading_a_browser() {
        let app = Frontmost {
            url: "https://example.test:8443/a%20b?q=1#hash".into(),
            tab_title: "Fixture Tab".into(),
            browser: true,
            ..Frontmost::default()
        };
        for (format, expected) in [
            ("Original", "https://example.test:8443/a%20b?q=1#hash"),
            ("Protocol://host/pathname", "https://example.test/a%20b"),
            ("Protocol://host", "https://example.test"),
            ("Host", "example.test"),
        ] {
            let value = frontmost_value(
                &app,
                &json!({"copyUrlContent":format,"showTabTitle":true}),
                None,
            )
            .unwrap();
            assert_eq!(value.text, format!("Fixture Tab\n{expected}"));
        }
        assert!(frontmost_value(
            &Frontmost {
                browser: true,
                ..Frontmost::default()
            },
            &Value::Null,
            None
        )
        .is_err());
    }

    #[test]
    fn open_panel_selection_precedes_document_and_browser() {
        let app = Frontmost {
            picker_paths: vec![
                "/fixture/selected a.txt".into(),
                "/fixture/selected b.txt".into(),
            ],
            document: "/fixture/document.txt".into(),
            url: "https://example.test".into(),
            ..Frontmost::default()
        };
        assert_eq!(
            frontmost_value(&app, &Value::Null, None).unwrap().text,
            "/fixture/selected a.txt\n/fixture/selected b.txt"
        );
    }

    #[test]
    fn window_document_and_explicit_app_fallback_use_fixture_values() {
        let app = Frontmost {
            name: "Fixture Editor".into(),
            app_path: "/Applications/Fixture.app".into(),
            window_title: "Fixture Window".into(),
            bundle_id: "test.app".into(),
            ..Frontmost::default()
        };
        assert_eq!(
            frontmost_value(&app, &Value::Null, None).unwrap().text,
            "Fixture Window"
        );
        assert_eq!(
            frontmost_value(&app, &json!({"copyWhenUnSupported":"appName"}), None)
                .unwrap()
                .text,
            "Fixture Editor"
        );
        assert!(frontmost_value(&app, &json!({"copyWhenUnSupported":"none"}), None).is_err());
    }
}
