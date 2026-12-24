use crate::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(windows)]
mod windows_overlay;

const OVERLAY_TIMEOUT: Duration = Duration::from_secs(175);
static ACTIVE: AtomicBool = AtomicBool::new(false);

struct OverlayLease;
impl Drop for OverlayLease {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

pub(crate) async fn handle(call: Call<'_>) -> CoreResult {
    if call.operation != RUN {
        return Ok(sdk::unchanged());
    }
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return Err("Ruler is already measuring".into());
    }
    let _lease = OverlayLease;
    let prefs = &call.state["prefs"];
    let drag = prefs["dragMode"] == true;
    check(
        call.ctx
            .host("host.window.visibility", json!({"visible":false}))
            .await?,
    )?;
    let Some(distance) = measure(call.ctx, drag).await? else {
        return Ok(sdk::no_view(""));
    };
    let message = if prefs["copyToClipboard"] == true {
        effect(call.ctx, "copy", &distance.to_string()).await?;
        format!("Copied distance of {distance} pixels")
    } else {
        format!("Distance: {distance} pixels")
    };
    Ok(hud(sdk::no_view(&message), message))
}

async fn measure(ctx: &ExtensionContext, drag: bool) -> Result<Option<u64>, String> {
    if std::env::var("TEZBAR_RULER_FIXTURE").as_deref() == Ok("1") {
        let bytes = std::fs::read(ctx.paths.temp_dir.join("ruler-fixture.json"))
            .map_err(|_| "Missing synthetic Ruler fixture")?;
        let fixture: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid Ruler fixture")?;
        if fixture["mode"].as_str() != Some(if drag { "drag" } else { "click" }) {
            return Err("Ruler fixture does not match the requested mode".into());
        }
        if fixture["cancelled"] == true {
            return Ok(None);
        }
        let (ax, ay) = point(&fixture["a"])?;
        let (bx, by) = point(&fixture["b"])?;
        return Ok(Some(rounded_distance(ax, ay, bx, by)));
    }

    let program = if cfg!(windows) {
        std::env::current_exe().map_err(|e| e.to_string())?
    } else if cfg!(target_os = "macos") {
        std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("ruler-overlay")
    } else {
        return Err("The Ruler overlay is available on macOS and Windows".into());
    };
    let output = tokio::time::timeout(
        OVERLAY_TIMEOUT,
        tokio::process::Command::new(program)
            .kill_on_drop(true)
            .arg("--measure-overlay")
            .arg(if drag { "drag" } else { "click" })
            .output(),
    )
    .await
    .map_err(|_| "Ruler measurement timed out")?
    .map_err(|e| format!("Could not start the native Ruler overlay: {e}"))?;
    if !output.status.success() {
        return Err("The native Ruler overlay could not measure the screen".into());
    }
    let value = std::str::from_utf8(&output.stdout)
        .map_err(|_| "Invalid Ruler output")?
        .trim();
    if value.is_empty() {
        return Ok(None);
    }
    Ok(Some(value.parse().map_err(|_| "Invalid Ruler distance")?))
}

fn point(point: &Value) -> Result<(i32, i32), String> {
    let coords = point
        .as_array()
        .filter(|p| p.len() == 2)
        .ok_or("Expected a synthetic coordinate pair")?;
    let coordinate = |i: usize| {
        coords[i]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("Invalid synthetic coordinate")
    };
    Ok((coordinate(0)?, coordinate(1)?))
}

fn rounded_distance(ax: i32, ay: i32, bx: i32, by: i32) -> u64 {
    (f64::from(bx) - f64::from(ax))
        .hypot(f64::from(by) - f64::from(ay))
        .round() as u64
}

pub fn run_overlay(drag: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        if let Some(distance) = windows_overlay::measure_distance(drag)? {
            println!("{distance}");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = drag;
        Err("Use the packaged AppKit overlay on macOS".into())
    }
}
