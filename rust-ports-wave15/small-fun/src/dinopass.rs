//! DinoPass: fetches one password from dinopass.com and copies it.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Rejects anything that is not one plain word, such as an error page.
fn password(body: &str) -> Result<&str, String> {
    let word = body.trim();
    if (4..=100).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_graphic()) && !word.starts_with('<') {
        Ok(word)
    } else {
        Err("DinoPass did not return a password. Try again later.".into())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let kind = match command {
        "simple-password" => "simple",
        "strong-password" => "strong",
        _ => return Err("Unknown command".into()),
    };
    let reply = web::Request::get(format!("https://dinopass.com/password/{kind}")).limit(64 * 1024).follow().send().await?;
    let body = reply.success()?.text();
    let word = password(&body)?;
    ui::checked(sdk::copy(ctx, word).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view("Password copied"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_password_is_accepted() {
        assert_eq!(password("happycat12\n"), Ok("happycat12"));
        assert_eq!(password("H@ppy!Cat<1"), Ok("H@ppy!Cat<1"));
        let long = "a".repeat(101);
        for bad in ["", "  ", "two words", "<html></html>", "пароль123", &long] {
            let problem = password(bad).unwrap_err();
            assert!(bad.trim().is_empty() || !problem.contains(bad), "the answer must not be shown");
        }
    }
}
