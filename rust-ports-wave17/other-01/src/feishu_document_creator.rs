//! Feishu Document Creator: opens the page on which Feishu or Lark makes a new document.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

fn address(app: &str, kind: &str) -> Result<String, String> {
    let site = match app {
        "feishu" => "https://www.feishu.cn",
        "lark" => "https://www.larksuite.com",
        _ => return Err("Choose Feishu or Lark in the extension settings first".into()),
    };
    if !["docx", "base", "sheet", "mindnote"].contains(&kind) {
        return Err("Unknown command".into());
    }
    Ok(format!("{site}/drive/create/?type={kind}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::open_url(ctx, &address(text(&payload["preferences"], "appType"), command)?).await?;
    Ok(sdk::no_view("Opened in the browser"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_has_its_own_site() {
        assert_eq!(address("lark", "sheet").as_deref(), Ok("https://www.larksuite.com/drive/create/?type=sheet"));
        assert_eq!(address("feishu", "docx").as_deref(), Ok("https://www.feishu.cn/drive/create/?type=docx"));
        assert!(address("", "docx").is_err_and(|why| why.contains("settings")));
        assert!(address("lark", "docx&x=1").is_err());
    }
}
