//! Starting programs. A `fixture-network` build only writes down what it would have started.
use std::{path::Path, time::Duration};

/// What a finished program left behind.
#[derive(Debug, Default)]
pub struct Finished {
    pub success: bool,
    pub output: String,
}

/// Starts a program that keeps running after the command closes.
#[cfg(feature = "fixture-network")]
pub fn detached(program: &Path, arguments: &[String]) -> Result<(), String> {
    let entry = serde_json::json!({"start": program.to_string_lossy(), "arguments": arguments});
    crate::fixture::act(entry, |_| {})
}

#[cfg(feature = "fixture-network")]
pub async fn finish(program: &Path, arguments: &[String], _limit: Duration) -> Result<Finished, String> {
    let entry = serde_json::json!({"run": program.to_string_lossy(), "arguments": arguments});
    crate::fixture::act(entry, |_| {})?;
    let world = crate::fixture::read()?;
    Ok(Finished {
        success: world["exit"].as_i64().unwrap_or(0) == 0,
        output: world["output"].as_str().unwrap_or_default().to_owned(),
    })
}

#[cfg(all(not(feature = "fixture-network"), windows))]
pub use crate::detached::start as detached;

#[cfg(all(not(feature = "fixture-network"), not(windows)))]
pub fn detached(program: &Path, arguments: &[String]) -> Result<(), String> {
    use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
    // A process group of its own, so that it is not stopped together with this extension.
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Runs a program to its end and returns what it printed.
#[cfg(not(feature = "fixture-network"))]
pub async fn finish(program: &Path, arguments: &[String], limit: Duration) -> Result<Finished, String> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let done = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| "The program did not finish in time and was stopped")?
        .map_err(|e| format!("The program could not start: {e}"))?;
    let mut output = String::from_utf8_lossy(&done.stderr).into_owned();
    output.push('\n');
    output.push_str(&String::from_utf8_lossy(&done.stdout));
    Ok(Finished { success: done.status.success(), output: tezbar_port_kit::ui::bounded(&output, 64 * 1024) })
}

#[cfg(all(test, not(feature = "fixture-network")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_missing_program_is_reported() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("no such program");
        assert!(finish(&missing, &[], Duration::from_secs(5)).await.unwrap_err().contains("could not start"));
        assert!(detached(&missing, &[]).is_err());
    }
}
