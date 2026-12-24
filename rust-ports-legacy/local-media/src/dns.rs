use crate::RUN;
#[cfg(not(feature = "fixture-system"))]
use crate::{checked, process};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Default)]
pub struct Adapter {
    flush: tokio::sync::Mutex<()>,
}

#[cfg(all(not(feature = "fixture-system"), windows))]
async fn flush() -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").ok_or("Windows SystemRoot is missing.")?;
    let ipconfig = std::path::PathBuf::from(root)
        .join("System32")
        .join("ipconfig.exe");
    let output = process(ipconfig, &["/flushdns"], 15).await?;
    if !output.status.success() {
        let messages = String::from_utf8_lossy(&output.stdout);
        if messages.to_lowercase().contains("elevation") {
            return Err("Windows requires administrator privileges to flush the DNS cache.".into());
        }
    }
    checked(output, "Windows DNS flush")?;
    Ok(())
}

#[cfg(all(not(feature = "fixture-system"), target_os = "macos"))]
async fn flush() -> Result<(), String> {
    let version = checked(
        process("/usr/bin/sw_vers", &["-productVersion"], 5).await?,
        "macOS version",
    )?;
    let major = String::from_utf8_lossy(&version)
        .trim()
        .split('.')
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or("Could not determine the macOS version.")?;
    if major < 11 {
        return Err("This build supports the macOS 11 and newer DNS commands.".into());
    }
    // Verify both commands are allowed before executing either half of the flush.
    for (program, args) in [
        ("/usr/bin/dscacheutil", &["-flushcache"][..]),
        ("/usr/bin/killall", &["-HUP", "mDNSResponder"][..]),
    ] {
        let mut check = vec!["-n", "-l", "--", program];
        check.extend_from_slice(args);
        checked(
            process("/usr/bin/sudo", &check, 5).await?,
            "Privileged DNS commands are unavailable",
        )?;
    }
    checked(
        process(
            "/usr/bin/sudo",
            &["-n", "--", "/usr/bin/dscacheutil", "-flushcache"],
            10,
        )
        .await?,
        "Directory cache flush",
    )?;
    checked(
        process(
            "/usr/bin/sudo",
            &["-n", "--", "/usr/bin/killall", "-HUP", "mDNSResponder"],
            10,
        )
        .await?,
        "mDNSResponder reload after directory cache flush",
    )?;
    Ok(())
}

#[cfg(all(
    not(feature = "fixture-system"),
    not(any(windows, target_os = "macos"))
))]
async fn flush() -> Result<(), String> {
    Err("DNS flush is supported on Windows and macOS.".into())
}

#[cfg(feature = "fixture-system")]
async fn flush() -> Result<(), String> {
    match std::env::var("TEZBAR_PORT_TEST_DNS").as_deref() {
        Ok("success") => Ok(()),
        Ok("denied") => Err("Fixture: access denied.".into()),
        _ => Err("Fixture: no DNS result configured.".into()),
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.flush-dns"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        _: &'a Value,
        _: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if op != RUN {
                return Ok(sdk::unchanged());
            }
            let _flush = self
                .flush
                .try_lock()
                .map_err(|_| "A DNS flush is already in progress.")?;
            let reply = ctx
                .host(
                    "host.dialog.confirm",
                    json!({
                        "title":"Flush DNS Cache?",
                        "message":"Clear the operating system's DNS resolver cache.",
                        "buttons":["Cancel","Flush DNS"]
                    }),
                )
                .await?;
            if reply["response"] != 1 {
                return Ok(sdk::no_view("DNS flush cancelled."));
            }
            flush().await?;
            Ok(sdk::no_view("DNS cache flushed successfully."))
        })
    }
}
