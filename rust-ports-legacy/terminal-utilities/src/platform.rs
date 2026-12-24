use crate::text;
use serde_json::{json, Value};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tokio::{process::Command, time::timeout};

pub async fn host(ctx: &ExtensionContext, method: &str, args: Value) -> CoreResult {
    let reply = ctx.host(method, args).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        let message = text(&reply, "message");
        return Err(if message.is_empty() {
            format!("{method} failed")
        } else {
            message.into()
        });
    }
    Ok(reply)
}

pub async fn hide(ctx: &ExtensionContext) {
    let _ = host(ctx, "host.window.visibility", json!({"visible":false})).await;
}

pub async fn execute(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    seconds: u64,
    label: &str,
) -> Result<String, String> {
    run(program, args, seconds, label, None).await
}

pub async fn execute_with_path(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    seconds: u64,
    label: &str,
    path: &OsStr,
) -> Result<String, String> {
    run(program, args, seconds, label, Some(path)).await
}

async fn run(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    seconds: u64,
    label: &str,
    path: Option<&OsStr>,
) -> Result<String, String> {
    let mut cmd = Command::new(program);
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .env_remove("LC_ALL")
        .kill_on_drop(true);
    let out = timeout(Duration::from_secs(seconds), cmd.output())
        .await
        .map_err(|_| format!("{label} timed out"))?
        .map_err(|err| format!("{label}: {err}"))?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr);
        let hint = if detail.contains("(-1743)") {
            " Grant Tezbar access to the target application in Privacy & Security → Automation."
        } else if detail.contains("not allowed assistive access") || detail.contains("(-1719)") {
            " Grant Tezbar Accessibility access in Privacy & Security."
        } else if detail.contains("AppleScript is disabled") {
            " Enable macos-applescript = true in Ghostty."
        } else {
            ""
        };
        return Err(format!(
            "{label}: {}{hint}",
            detail.trim().chars().take(800).collect::<String>()
        ));
    }
    let mut result =
        String::from_utf8(out.stdout).map_err(|_| format!("{label} returned invalid UTF-8"))?;
    if result.ends_with('\n') {
        result.pop();
    }
    Ok(result)
}

pub async fn apple(script: &str, args: &[&str]) -> Result<String, String> {
    execute(
        "/usr/bin/osascript",
        ["-e", script, "--"].into_iter().chain(args.iter().copied()),
        20,
        "AppleScript",
    )
    .await
}

pub async fn jxa(script: &str, args: &[&str]) -> Result<String, String> {
    execute(
        "/usr/bin/osascript",
        ["-l", "JavaScript", "-e", script, "--"]
            .into_iter()
            .chain(args.iter().copied()),
        10,
        "macOS automation",
    )
    .await
}

pub fn expand_path(path: &str) -> Result<PathBuf, String> {
    if path.contains('\0') {
        return Err("A local path cannot contain a NUL character".into());
    }
    if path == "~" || path.starts_with("~/") {
        let home = dirs::home_dir().ok_or("Home directory is unavailable")?;
        return Ok(if path == "~" {
            home
        } else {
            home.join(&path[2..])
        });
    }
    if !Path::new(path).is_absolute() {
        return Err("An absolute local path is required".into());
    }
    Ok(PathBuf::from(path))
}

pub fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| "The path is not valid UTF-8".into())
}

pub fn directory(path: &Path) -> Result<&Path, String> {
    if path.is_dir() {
        Ok(path)
    } else if path.is_file() {
        path.parent()
            .ok_or_else(|| "The file has no parent directory".into())
    } else {
        Err(format!("Path does not exist: {}", path.display()))
    }
}

pub async fn selection(ctx: &ExtensionContext, fallback: bool) -> Result<Vec<PathBuf>, String> {
    let reply = host(
        ctx,
        "host.selection.read",
        json!({
            "kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":fallback
        }),
    )
    .await?;
    let paths = reply
        .as_array()
        .ok_or("The host returned an invalid file selection")?;
    paths
        .iter()
        .take(128)
        .map(|value| {
            expand_path(
                value
                    .as_str()
                    .ok_or("The host returned an invalid file path")?,
            )
        })
        .collect()
}

pub async fn open_with(ctx: &ExtensionContext, path: &Path, app: &Path) -> Result<(), String> {
    host(
        ctx,
        "host.shell.openWithApp",
        json!({"path":path_text(path)?,"appPath":path_text(app)?}),
    )
    .await?;
    Ok(())
}

pub async fn app(ctx: &ExtensionContext, name: &str, bundles: &[&str]) -> Result<PathBuf, String> {
    let list = host(ctx, "host.apps.list", json!({})).await?;
    let installed = list
        .as_array()
        .ok_or("The host returned an invalid application list")?;
    installed
        .iter()
        .find(|app| {
            bundles.iter().any(|bundle| {
                !bundle.is_empty() && text(app, "bundleId").eq_ignore_ascii_case(bundle)
            })
        })
        .or_else(|| {
            installed.iter().find(|app| {
                ["name", "localizedName", "bundleId", "path"]
                    .iter()
                    .any(|field| text(app, field).eq_ignore_ascii_case(name))
            })
        })
        .map(|app| expand_path(text(app, "path")))
        .transpose()?
        .ok_or_else(|| format!("{name} is not installed"))
}

pub async fn copy(ctx: &ExtensionContext, value: &str) -> Result<(), String> {
    host(ctx, "host.clipboard.write", json!({"text":value})).await?;
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn osascript_preserves_argv_as_data() {
        let fixture = "/fixture/' \" $ newline\npath ";
        let result = apple("on run argv\nreturn item 1 of argv\nend run", &[fixture])
            .await
            .unwrap();
        assert_eq!(result, fixture);
    }
}
