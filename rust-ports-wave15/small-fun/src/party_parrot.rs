//! Party Parrot: plays the text frames of the dancing parrot.
use crate::kit;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web};
use tokio::{task::JoinSet, time::MissedTickBehavior};

/// The public frames behind `curl parrot.live`.
const FRAMES: &str = "https://raw.githubusercontent.com/hugomd/parrot.live/master/frames";
const COUNT: usize = 10;
const STEP_MS: u64 = 100;
const STORE: &str = "frames";

/// Accepts plain text pictures only, so that nothing can leave the code block they are shown in.
fn frame(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    let plain = text.chars().all(|c| matches!(c, '\n' | ' ') || (c.is_ascii_graphic() && c != '`'));
    let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
    (plain && text.len() <= 8192 && lines >= 5).then(|| text.trim_matches('\n').to_owned())
}

async fn download() -> Result<Vec<String>, String> {
    let mut requests = JoinSet::new();
    for index in 0..COUNT {
        requests.spawn(async move {
            let request = web::Request::get(format!("{FRAMES}/{index}.txt")).limit(64 * 1024);
            let reply = request.send().await?.success()?;
            let frame = frame(&reply.text()).ok_or("The parrot's pictures have changed and cannot be shown")?;
            Ok::<_, String>((index, frame))
        });
    }
    let mut frames = vec![String::new(); COUNT];
    while let Some(done) = requests.join_next().await {
        let (index, frame) = done.map_err(|_| "The parrot's pictures could not be loaded")??;
        frames[index] = frame;
    }
    Ok(frames)
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let known: Vec<String> =
        stored["frames"].as_array().into_iter().flatten().filter_map(|f| frame(f.as_str()?)).collect();
    if known.len() == COUNT {
        return Ok(known);
    }
    let frames = download().await?;
    let copy = json!(frames);
    // Without the copy the frames are simply loaded again next time.
    let _ = sdk::update_store(ctx, STORE, move |stored| {
        stored["frames"] = copy;
        Ok(())
    })
    .await;
    Ok(frames)
}

fn dance(state: &mut Value) -> Value {
    let frames = state["frames"].as_array().map(Vec::as_slice).unwrap_or_default();
    let step = kit::now_ms().saturating_sub(state["started"].as_u64().unwrap_or(0)) / STEP_MS;
    let index = step as usize % frames.len().max(1);
    let picture = frames.get(index).and_then(Value::as_str).unwrap_or_default();
    let root = ui::node("Detail", json!({"markdown": format!("```\n{picture}\n```")}), vec![]);
    View::default().finish(state, "Party Parrot", root)
}

/// Asks for a new picture ten times a second. The task ends with the session.
fn keep_time(ctx: &ExtensionContext) -> Result<(), String> {
    let session = ctx.clone();
    ctx.spawn(async move {
        let mut beat = tokio::time::interval(Duration::from_millis(STEP_MS));
        beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
        beat.tick().await;
        loop {
            beat.tick().await;
            if session.invalidate().is_err() {
                break;
            }
        }
    })
}

async fn start(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let reason = match load(ctx).await {
        Ok(frames) => {
            state["frames"] = json!(frames);
            state["started"] = json!(kit::now_ms());
            keep_time(ctx)?;
            return Ok(dance(state));
        }
        Err(reason) => reason,
    };
    let mut view = View::default();
    let retry = view.action("Refresh", "retry", Value::Null);
    let markdown = format!(
        "# The parrot is not here yet\n\n{reason}\n\nIts pictures are loaded once from the parrot.live project on GitHub. After that it dances without a connection."
    );
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": [retry]}), vec![]);
    Ok(view.finish(state, "Party Parrot", root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, state: &mut Value) -> CoreResult {
    let dancing = state["frames"].is_array();
    match op {
        "extension:run-command" => start(ctx, state).await,
        "extension:invoke-action" if !dancing => start(ctx, state).await,
        "extension:refresh-session" | "extension:invoke-action" if dancing => Ok(dance(state)),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_pictures_are_shown() {
        assert_eq!(frame("\r\n a\r\nb\r\nc\r\nd\r\ne\r\n").as_deref(), Some(" a\nb\nc\nd\ne"));
        let long = "x\n".repeat(5000);
        for bad in ["", "404: Not Found", "a\nb\nc\nd\n```\n# e", "a\nb\nc\nd\n\u{1b}[31m", "а\nб\nв\nг\nд", &long] {
            assert_eq!(frame(bad), None);
        }
    }

    #[test]
    fn an_empty_state_does_not_panic() {
        assert_eq!(dance(&mut json!({"frames": []}))["mode"], "view");
    }
}
