//! Selected text, the clipboard and random numbers.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

/// More than any extension of this lane works with.
const LIMIT: usize = 8 * 1024 * 1024;

fn given(reply: &Value) -> Result<String, String> {
    let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    if text.len() > LIMIT {
        return Err("This text is too long".into());
    }
    Ok(text.to_owned())
}

/// The text on the clipboard, or nothing.
pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    given(&ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "Tezbar could not read the clipboard")?)
}

/// Hides Tezbar, so that the app behind it has the focus and can say what is selected in it.
pub async fn step_aside(ctx: &ExtensionContext) -> Result<(), String> {
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    Ok(())
}

pub async fn come_back(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
}

/// The text selected in the app in front, or nothing. Tezbar has to step aside first.
pub async fn selection(ctx: &ExtensionContext) -> Result<String, String> {
    // Without a selection some systems answer with an error.
    match ctx.host("host.selection.read", json!({"kind": "text"})).await {
        Ok(reply) => given(&reply),
        Err(_) => Ok(String::new()),
    }
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(drop)
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(drop)
}

/// Random bytes of the operating system.
pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random numbers")?;
    Ok(bytes)
}

/// A random number below `limit`, all of them equally likely.
pub fn below(limit: usize) -> Result<usize, String> {
    let limit = u32::try_from(limit.max(1)).map_err(|_| "Too many choices")?;
    // The last, incomplete run of numbers would favour the small ones.
    let fair = u32::MAX - u32::MAX % limit;
    loop {
        let number = u32::from_le_bytes(random()?);
        if number < fair {
            return Ok((number % limit) as usize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_numbers_stay_below_their_limit() {
        let drawn: Vec<usize> = (0..400).map(|_| below(3).unwrap()).collect();
        assert!((0..3).all(|n| drawn.contains(&n)) && drawn.iter().all(|n| *n < 3));
        assert_eq!((below(1).unwrap(), below(0).unwrap()), (0, 0));
        assert_ne!(random::<32>().unwrap(), random::<32>().unwrap());
    }
}
