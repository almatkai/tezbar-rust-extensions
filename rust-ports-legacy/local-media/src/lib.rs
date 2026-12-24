use serde_json::Value;
use std::{
    io,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tezbar_extension_sdk as sdk;
use tokio::io::{AsyncRead, AsyncReadExt};

pub mod battery;
pub mod dns;
pub mod media;
pub mod qr;

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";

fn accepted(value: &Value) -> bool {
    value == true || value["ok"] == true || value["success"] == true
}

fn title(title: &str, contents: &str, actions: Vec<Value>) -> Value {
    sdk::view(
        title,
        serde_json::json!({"type":"Detail","props":{"markdown":contents}}),
        actions,
    )
}

async fn process(
    program: impl AsRef<Path>,
    args: &[impl AsRef<std::ffi::OsStr>],
    seconds: u64,
) -> Result<Output, String> {
    let program = program.as_ref();
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    tokio::time::timeout(Duration::from_secs(seconds), async {
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let (status, stdout, stderr) = tokio::try_join!(
            child.wait(),
            read_child_pipe(stdout, 8 * 1024 * 1024),
            read_child_pipe(stderr, 256 * 1024),
        )?;
        Ok::<_, io::Error>(Output {
            status,
            stdout,
            stderr,
        })
    })
    .await
    .map_err(|_| format!("{} timed out", program.display()))?
    .map_err(|err| format!("Could not run {}: {err}", program.display()))
}

async fn read_child_pipe(pipe: impl AsyncRead + Unpin, limit: u64) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    pipe.take(limit + 1).read_to_end(&mut output).await?;
    if output.len() as u64 > limit {
        return Err(io::Error::other("subprocess exceeded its output limit"));
    }
    Ok(output)
}

fn checked(output: Output, label: &str) -> Result<Vec<u8>, String> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail: String = stderr.trim().chars().take(800).collect();
    if detail.is_empty() {
        Err(format!("{label} exited with {}", output.status))
    } else {
        Err(format!("{label}: {detail}"))
    }
}
