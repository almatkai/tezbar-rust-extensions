//! Lark AppLink: opens places in the Feishu or Lark app through its public link pages.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

fn address(app: &str, command: &str) -> Result<String, String> {
    let site = match app {
        "feishu" => "https://applink.feishu.cn/client/",
        "lark" => "https://applink.larksuite.com/client/",
        _ => return Err("Choose Feishu or Lark in the extension settings first".into()),
    };
    let place = match command {
        "open_calender" => "calendar/open",
        "open_calender_account" => "calendar/account",
        "open_calender_create" => "calendar/event/create",
        "open_calender_view_meeting" => "calendar/view?type=meeting",
        "open_calender_view_week" => "calendar/view?type=week",
        "open_chat" => "chat/open",
        "open_lark_app" => "op/open",
        "open_todo" => "todo/open",
        "open_todo_tab_all" => "todo/view?tab=all",
        "open_todo_tab_assign_from_me" => "todo/view?tab=assign_from_me",
        "open_todo_tab_followed" => "todo/view?tab=followed",
        _ => return Err("Unknown command".into()),
    };
    Ok(format!("{site}{place}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::open_url(ctx, &address(text(&payload["preferences"], "type"), command)?).await?;
    Ok(sdk::no_view("Opened the link"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_belong_to_the_chosen_app() {
        assert_eq!(address("lark", "open_chat").as_deref(), Ok("https://applink.larksuite.com/client/chat/open"));
        assert_eq!(address("feishu", "open_calender_view_week").as_deref(), Ok("https://applink.feishu.cn/client/calendar/view?type=week"));
        assert!(address("other", "open_chat").is_err_and(|why| why.contains("settings")));
        assert!(address("lark", "nope").is_err());
    }
}
