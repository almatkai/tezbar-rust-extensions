//! Starting Google Chrome. A `fixture-network` build only writes down what it would have started.
use std::path::Path;

#[cfg(feature = "fixture-network")]
pub async fn start(program: &Path, arguments: Vec<String>) -> Result<(), String> {
    let entry = serde_json::json!({"start": program.to_string_lossy(), "arguments": arguments});
    crate::fixture::act(entry, |_| {})
}

/// Chrome has to outlive this extension, so Explorer becomes its parent.
#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn start(program: &Path, arguments: Vec<String>) -> Result<(), String> {
    let program = program.to_owned();
    crate::shared::blocking(move || crate::detached::start(&program, &arguments)).await
}

/// `open` hands the app over to macOS and ends.
#[cfg(all(not(windows), not(feature = "fixture-network")))]
pub async fn start(program: &Path, arguments: Vec<String>) -> Result<(), String> {
    use std::{process::Stdio, time::Duration};
    let mut command = tokio::process::Command::new("/usr/bin/open");
    command.arg("-na").arg(program).arg("--args").args(arguments).kill_on_drop(true);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let status = tokio::time::timeout(Duration::from_secs(15), command.status()).await;
    match status {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ => Err("macOS could not open Google Chrome".into()),
    }
}
