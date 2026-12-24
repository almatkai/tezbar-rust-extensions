use crate::{hide_window, show_window, RUN};
#[cfg(feature = "fixture")]
use serde_json::json;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &["start-screen-saver"];

pub async fn handle(ctx: &ExtensionContext, command: &str, operation: &str) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Screen Saver requires macOS".into());
    }
    if command != "start-screen-saver" {
        return Err("Unknown Screen Saver command".into());
    }
    if operation != RUN {
        return Ok(sdk::unchanged());
    }

    hide_window(ctx).await;
    if let Err(error) = activate_screen_saver().await {
        show_window(ctx).await;
        return Err(error);
    }
    Ok(sdk::no_view("Screen Saver Activated"))
}

async fn activate_screen_saver() -> Result<(), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        if std::env::var_os("TEZBAR_FIXTURE_FAIL_SCREEN_SAVER").is_some() {
            return Err("Simulated ScreenSaverEngine launch failure".into());
        }
        return crate::fixture_log(&json!({
            "kind": "open_app",
            "app": "ScreenSaverEngine",
        }));
    }

    let mut cmd = tokio::process::Command::new("/usr/bin/open");
    cmd.args(["-a", "ScreenSaverEngine"]);
    cmd.kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| "Timed out launching ScreenSaverEngine".to_string())?
        .map_err(|e| format!("Failed to launch ScreenSaverEngine: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("ScreenSaverEngine failed with status {}", output.status)
        } else {
            stderr
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tezbar_extension_sdk::{Extension, ExtensionPaths, TestContext};

    #[test]
    fn command_list_preserves_platform_declaration() {
        let adapter = crate::Adapter::new(crate::Port::ScreenSaver);
        if cfg!(target_os = "macos") {
            assert_eq!(adapter.commands(), &["start-screen-saver"]);
        } else {
            assert!(adapter.commands().is_empty());
        }
    }

    #[tokio::test]
    async fn non_macos_refuses_screen_saver() {
        if cfg!(target_os = "macos") {
            return;
        }
        let dir = tempdir().unwrap();
        let ctx = TestContext::new(
            ExtensionPaths {
                package_dir: dir.path().to_path_buf(),
                data_dir: dir.path().to_path_buf(),
                temp_dir: dir.path().to_path_buf(),
            },
            &["window.visibility"],
        );
        let err = ctx
            .run(handle(&ctx.context, "start-screen-saver", RUN))
            .await
            .unwrap_err();
        assert!(err.contains("macOS"));
    }
}
