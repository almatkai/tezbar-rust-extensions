#![cfg(target_os = "macos")]

use serde::Deserialize;

#[derive(Deserialize)]
pub struct Tab {
    pub url: String,
    pub title: String,
}

#[cfg(feature = "fixture")]
pub async fn active_tab() -> Option<Tab> {
    Some(Tab {
        url: std::env::var("TEZBAR_READING_FIXTURE_TAB").ok()?,
        title: "Fixture browser title".to_owned(),
    })
}

#[cfg(feature = "fixture")]
pub async fn capture(url: &str) -> Option<Tab> {
    let mut tab = active_tab().await?;
    if crate::web_url(&tab.url)?.as_str() != url {
        return None;
    }
    tab.title = std::env::var("TEZBAR_BOOKMARK_FIXTURE_PAGE").ok()?;
    Some(tab)
}

#[cfg(feature = "fixture")]
pub async fn open_current(_: &str) -> bool {
    active_tab().await.is_some()
}

#[cfg(not(feature = "fixture"))]
async fn browser_action(action: &str, url: &str) -> Option<String> {
    use std::{process::Stdio, time::Duration};
    use tokio::io::AsyncWriteExt;
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.args(["-l", "JavaScript", "-", action, url]);
    let mut child = command.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    stdin
        .write_all(include_str!("active_tab.js").as_bytes())
        .await
        .ok()?;
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() || output.stdout.len() > 130_000 {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

#[cfg(not(feature = "fixture"))]
pub async fn active_tab() -> Option<Tab> {
    serde_json::from_str(&browser_action("info", "").await?).ok()
}

#[cfg(not(feature = "fixture"))]
pub async fn capture(url: &str) -> Option<Tab> {
    serde_json::from_str(&browser_action("capture", url).await?).ok()
}

#[cfg(not(feature = "fixture"))]
pub async fn open_current(url: &str) -> bool {
    browser_action("open", url)
        .await
        .is_some_and(|output| output.trim() == "opened")
}
