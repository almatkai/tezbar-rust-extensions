//! Runs a macOS system tool. Also compiled for unit tests on Windows, which never call it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
use std::{path::Path, process::Stdio, time::Duration};

/// Standard output of a program that succeeded. Call it from `shared::blocking`.
pub fn run(program: &Path, args: &[&str], seconds: u64) -> Result<String, String> {
    let name = program.file_name().unwrap_or_default().to_string_lossy().into_owned();
    tokio::runtime::Handle::current().block_on(async {
        let mut command = tokio::process::Command::new(program);
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(seconds), command.output())
            .await
            .map_err(|_| format!("{name} took too long to answer"))?
            .map_err(|_| format!("{name} could not be started"))?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            return Err(match tezbar_port_kit::ui::clean_line(&reason, 300) {
                reason if reason.is_empty() => format!("{name} failed"),
                reason => reason,
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    })
}
