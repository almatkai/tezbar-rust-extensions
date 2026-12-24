//! Windows to Linux Path: `C:\a` becomes `/c/a` for Git Bash or `/mnt/c/a` for WSL.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn convert(raw: &str, prefix: &str) -> Option<String> {
    let path = raw.trim().trim_matches('"').trim();
    let (drive, rest) = path.split_once(':')?;
    let letter = drive.chars().next().filter(|c| drive.len() == 1 && c.is_ascii_alphabetic())?;
    // `C:name` is relative to some folder on that drive, so there is no fixed answer.
    if !rest.starts_with(['\\', '/']) || rest.contains(char::is_control) {
        return None;
    }
    Some(format!("{prefix}{}{}", letter.to_ascii_lowercase(), rest.replace('\\', "/")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let prefix = if command == "windows-linux-path-mnt" { "/mnt/" } else { "/" };
    let path = ui::text(&payload["argumentValues"], "path");
    let converted = convert(path, prefix).ok_or("That is not a full Windows path. It has to start with a drive, such as C:\\")?;
    ui::copy_text(ctx, &converted, "Copied").await?;
    Ok(sdk::no_view(&format!("Copied {}", ui::clean_line(&converted, 200))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_paths_are_converted() {
        for (path, expected) in [
            (r"C:\Users\Public\Blender 3Ds", "/c/Users/Public/Blender 3Ds"),
            ("d:/Проект 🚀\\x", "/d/Проект 🚀/x"),
            ("  \"E:\\a b\\\" ", "/e/a b/"),
            (r"Z:\", "/z/"),
        ] {
            assert_eq!(convert(path, "/").as_deref(), Some(expected), "{path}");
        }
        assert_eq!(convert(r"C:\logs", "/mnt/").as_deref(), Some("/mnt/c/logs"));
    }

    #[test]
    fn everything_else_is_refused() {
        for wrong in ["", "C:", "C:x", r"\\server\share", "/usr/bin", "Ж:\\x", "CD:\\x", "C:\\a\nb", "привет 🚀", ":\\"] {
            assert_eq!(convert(wrong, "/"), None, "{wrong}");
        }
    }
}
