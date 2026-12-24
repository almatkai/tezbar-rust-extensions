#[cfg(feature = "fixture")]
pub async fn active_tab() -> Option<String> {
    std::env::var("TEZBAR_READING_FIXTURE_TAB").ok()
}

#[cfg(all(target_os = "macos", not(feature = "fixture")))]
pub async fn active_tab() -> Option<String> {
    use std::time::Duration;
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command.kill_on_drop(true).args(["-l", "JavaScript", "-e", include_str!("active_tab.js")]);
    let output = tokio::time::timeout(Duration::from_secs(4), command.output()).await.ok()?.ok()?;
    if !output.status.success() || output.stdout.len() > 4097 {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

#[cfg(all(not(target_os = "macos"), not(feature = "fixture")))]
pub async fn active_tab() -> Option<String> {
    None
}
