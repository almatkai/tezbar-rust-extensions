use crate::{acknowledged, toast, RUN};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use md5::Md5;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

// The beta.24 host bounds clipboard.write's text field to 1 MiB.
const MAX_COPY_BYTES: usize = 1024 * 1024;
const OUTPUT_TOO_LARGE: &str = "Encoded output exceeds the 1 MiB clipboard limit";

pub struct EncodingTools;

impl Extension for EncodingTools {
    fn id(&self) -> &'static str {
        "com.tezbar.native.encoding-tools"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &[
            "md5",
            "sha1",
            "sha256",
            "sha512",
            "base64-encode",
            "base64-decode",
            "bcrypt",
        ]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        _payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == "extension:dispose-session" {
                return Ok(sdk::unchanged());
            }
            if operation != RUN {
                return Err("Unsupported operation".into());
            }
            let reply = convert_and_copy(ctx, command).await;
            Ok(match reply {
                Ok(title) => toast(
                    sdk::no_view(title),
                    "success",
                    title,
                    "Copied output to clipboard",
                ),
                Err(message) => toast(sdk::no_view(&message), "failure", "Error", &message),
            })
        })
    }
}

async fn convert_and_copy(ctx: &ExtensionContext, command: &str) -> Result<&'static str, String> {
    let clipboard = ctx
        .host("host.clipboard.read", json!({"format": "content"}))
        .await?;
    let input = clipboard_input(clipboard).await?;
    let command = command.to_owned();
    let (output, title) = tokio::task::spawn_blocking(move || transform(&command, &input))
        .await
        .map_err(|_| "Could not process clipboard contents")??;
    if output.len() > MAX_COPY_BYTES {
        return Err(OUTPUT_TOO_LARGE.into());
    }
    acknowledged(
        ctx.host("host.clipboard.write", json!({"text": output}))
            .await,
        "Could not copy output to clipboard",
    )?;
    Ok(title)
}

async fn clipboard_input(content: Value) -> Result<Vec<u8>, String> {
    if content["hasFiles"] == true {
        let file = tokio::task::spawn_blocking(copied_file)
            .await
            .map_err(|_| "Could not read the copied file")??;
        if let Some(bytes) = file {
            return Ok(bytes);
        }
    }
    content["text"]
        .as_str()
        .map(|text| text.as_bytes().to_vec())
        .ok_or_else(|| "Clipboard contents unsupported.".into())
}

#[cfg(target_os = "macos")]
fn copied_file() -> Result<Option<Vec<u8>>, String> {
    // beta.24 exposes the file-presence bit, but does not send the Finder path.
    // Ask macOS for the first file URL, as the pinned AppleScript workflow does.
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "POSIX path of (the clipboard as «class furl»)"])
        .output()
        .map_err(|_| "Could not read the Finder clipboard")?;
    if !output.status.success() {
        return Ok(None);
    }
    let path = std::str::from_utf8(&output.stdout).map_err(|_| "Invalid Finder file path")?;
    let path = path.strip_suffix('\n').unwrap_or(path);
    if path.is_empty() {
        return Ok(None);
    }
    read_file(std::path::Path::new(path))
}

#[cfg(not(target_os = "macos"))]
fn copied_file() -> Result<Option<Vec<u8>>, String> {
    Err("Copied Finder files require macOS.".into())
}

#[cfg(any(target_os = "macos", test))]
fn read_file(path: &std::path::Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::{ErrorKind, Read};

    const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not open the copied file".into()),
    };
    let metadata = file
        .metadata()
        .map_err(|_| "Could not inspect the copied file")?;
    if !metadata.is_file() {
        return Err(if metadata.is_dir() {
            "Clipboard contains directory."
        } else {
            "Clipboard contains a non-regular file."
        }
        .into());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err("Copied file exceeds the 64 MiB input limit".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the copied file")?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("Copied file exceeds the 64 MiB input limit".into());
    }
    Ok(Some(bytes))
}

fn transform(command: &str, input: &[u8]) -> Result<(String, &'static str), String> {
    Ok(match command {
        "md5" => (format!("{:x}", Md5::digest(input)), "Created MD5 Hash"),
        "sha1" => (format!("{:x}", Sha1::digest(input)), "Created SHA1 Hash"),
        "sha256" => (
            format!("{:x}", Sha256::digest(input)),
            "Created SHA256 Hash",
        ),
        "sha512" => (
            format!("{:x}", Sha512::digest(input)),
            "Created SHA512 Hash",
        ),
        "base64-encode" => {
            if input.len() > MAX_COPY_BYTES / 4 * 3 {
                return Err(OUTPUT_TOO_LARGE.into());
            }
            (STANDARD.encode(input), "Encoded to Base64")
        }
        "base64-decode" => {
            let invalid = "Clipboard contents not Base64-encoded.";
            let encoded = std::str::from_utf8(input)
                .map_err(|_| invalid)?
                .replace('\n', "");
            let decoded = STANDARD.decode(&encoded).map_err(|_| invalid)?;
            let text = String::from_utf8(decoded).map_err(|_| invalid)?;
            (text, "Decoded from Base64")
        }
        "bcrypt" => {
            let text = String::from_utf8_lossy(input);
            let hash = bcrypt::hash_with_result(text.as_bytes(), 10)
                .map_err(|_| "Could not create bcrypt hash")?;
            (
                hash.format_for_version(bcrypt::Version::TwoA),
                "Created Bcrypt Hash",
            )
        }
        _ => return Err("Unknown encoding command".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_file_uses_exact_binary_bytes() {
        let folder = std::env::temp_dir();
        let file = folder.join(format!("tezbar-encoding-fixture-{}", std::process::id()));
        std::fs::write(&file, [0, 255, 10]).unwrap();
        #[cfg(target_os = "macos")]
        {
            let alias = file.with_extension("symlink");
            std::os::unix::fs::symlink(&file, &alias).unwrap();
            let result = read_file(&alias);
            std::fs::remove_file(alias).unwrap();
            assert!(result.is_err());
        }
        let contents = read_file(&file);
        std::fs::remove_file(&file).unwrap();
        let bytes = contents.unwrap().unwrap();
        assert_eq!(transform("base64-encode", &bytes).unwrap().0, "AP8K");
        assert_eq!(read_file(&file).unwrap(), None);
        assert!(read_file(&folder).is_err());
    }

    #[test]
    fn bcrypt_preserves_upstream_cost_variant_and_72_byte_limit() {
        let text = "🚁".repeat(30);
        let (hash, _) = transform("bcrypt", text.as_bytes()).unwrap();
        assert!(hash.starts_with("$2a$10$"));
        assert!(bcrypt::verify(&text, &hash).unwrap());
        assert!(!bcrypt::verify("different", &hash).unwrap());
    }
}
