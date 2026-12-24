use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub const BIN: &str = env!("CARGO_BIN_EXE_tezbar-video-downloader");
pub const ID: &str = "com.tezbar.native.video-downloader";

pub const CAPABILITIES: &[&str] = &[
    "clipboard.read",
    "clipboard.write",
    "selection.read",
    "shell.open",
    "shell.reveal",
    "settings.open",
];

type HostReplyFn = Box<dyn FnMut(&str, &Value) -> Result<Value, String> + Send>;

pub struct Peer {
    pub child: Child,
    pub input: ChildStdin,
    pub reader: BufReader<ChildStdout>,
    pub calls: Vec<(String, Value)>,
    pub reply_fn: HostReplyFn,
    pub temp_dir: tempfile::TempDir,
    pub sequence: AtomicU64,
}

impl Peer {
    pub async fn spawn(
        custom_env: HashMap<String, String>,
        reply_fn: HostReplyFn,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let temp_dir = tempfile::tempdir()?;

        let mut cmd = Command::new(BIN);
        cmd.envs(custom_env);
        cmd.current_dir(temp_dir.path());
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::inherit());
        cmd.kill_on_drop(true);

        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or("Failed to open stdin")?;
        let stdout = child.stdout.take().ok_or("Failed to open stdout")?;
        let reader = BufReader::new(stdout);

        let mut peer = Self {
            child,
            input: stdin,
            reader,
            calls: Vec::new(),
            reply_fn,
            temp_dir,
            sequence: AtomicU64::new(1),
        };

        // 1. Receive hello frame
        let hello = peer.read_frame().await?;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["id"], ID);
        assert_eq!(hello["protocol"], 1);
        assert_eq!(hello["version"], env!("CARGO_PKG_VERSION"));

        // 2. Send initialize
        let package_dir = peer.temp_dir.path().join("pkg");
        let data_dir = peer.temp_dir.path().join("data");
        let cache_dir = peer.temp_dir.path().join("cache");
        std::fs::create_dir_all(&package_dir)?;
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&cache_dir)?;

        let platform = if cfg!(windows) {
            "x86_64-pc-windows-msvc"
        } else {
            "aarch64-apple-darwin"
        };

        let init_res = peer
            .request(
                "initialize",
                json!({
                    "protocol": 1,
                    "extensionId": ID,
                    "packageDir": package_dir,
                    "dataDir": data_dir,
                    "tempDir": cache_dir,
                    "platform": platform,
                    "grantedCapabilities": CAPABILITIES
                }),
            )
            .await?;

        assert_eq!(init_res["ready"], true);

        Ok(peer)
    }

    pub fn next_id(&self) -> String {
        let seq = self.sequence.fetch_add(1, Ordering::SeqCst);
        format!("h:00000000-0000-4000-8000-{seq:012x}")
    }

    pub async fn send_frame(&mut self, frame: Value) -> Result<(), Box<dyn std::error::Error>> {
        let mut bytes = serde_json::to_vec(&frame)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        self.input.flush().await?;
        Ok(())
    }

    pub async fn read_frame(&mut self) -> Result<Value, Box<dyn std::error::Error>> {
        let mut line = String::new();
        let bytes_read = self.reader.read_line(&mut line).await?;
        if bytes_read == 0 {
            return Err("Unexpected EOF from extension process".into());
        }
        let val: Value = serde_json::from_str(&line)?;
        Ok(val)
    }

    pub async fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let id = self.next_id();
        let req = json!({
            "type": "request",
            "id": id,
            "method": method,
            "params": params
        });
        self.send_frame(req).await?;

        loop {
            let frame = self.read_frame().await?;
            let ftype = frame.get("type").and_then(Value::as_str).unwrap_or("");

            if ftype == "response" {
                if frame.get("id").and_then(Value::as_str) == Some(&id) {
                    if let Some(err) = frame.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Unknown extension error");
                        return Err(msg.into());
                    }
                    return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
                }
            } else if ftype == "request" {
                // Reverse RPC from extension to host
                let req_id = frame["id"].as_str().unwrap_or("").to_string();
                let req_method = frame["method"].as_str().unwrap_or("").to_string();
                let req_params = frame.get("params").cloned().unwrap_or(Value::Null);

                self.calls.push((req_method.clone(), req_params.clone()));

                let reply_result = (self.reply_fn)(&req_method, &req_params);
                let resp = match reply_result {
                    Ok(res) => json!({
                        "type": "response",
                        "id": req_id,
                        "result": res
                    }),
                    Err(err_msg) => json!({
                        "type": "response",
                        "id": req_id,
                        "error": {
                            "code": "host_error",
                            "message": err_msg
                        }
                    }),
                };
                self.send_frame(resp).await?;
            }
        }
    }

    pub async fn session_open(
        &mut self,
        session_id: &str,
        command_name: &str,
        preferences: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        self.request(
            "session.open",
            json!({
                "sessionId": session_id,
                "commandName": command_name,
                "preferences": preferences
            }),
        )
        .await
    }

    pub async fn session_call(
        &mut self,
        session_id: &str,
        operation: &str,
        payload: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        self.request(
            "session.call",
            json!({
                "sessionId": session_id,
                "operation": operation,
                "payload": payload
            }),
        )
        .await
    }

    pub async fn session_dispose(
        &mut self,
        session_id: &str,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        self.request(
            "session.dispose",
            json!({
                "sessionId": session_id
            }),
        )
        .await
    }

    pub async fn shutdown(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let _ = self.request("shutdown", json!({})).await?;
        let _ = self.child.wait().await;
        Ok(())
    }
}

pub fn make_fake_cli(dir: &Path, name: &str, script_body: &str) -> String {
    let script_path = dir.join(name);
    let full_content = format!("#!/usr/bin/env python3\n{script_body}\n");
    std::fs::write(&script_path, full_content).expect("Failed to write fake CLI");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("Failed to set permissions");
    }
    script_path.to_str().unwrap().to_string()
}
