//! Chess.com: opens the website's new-game page with a time control already chosen.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Command, starting minutes, seconds added per move.
const GAMES: [(&str, u32, u32); 12] = [
    ("play-1-min", 1, 0),
    ("play-1-1", 1, 1),
    ("play-2-1", 2, 1),
    ("play-3-min", 3, 0),
    ("play-3-2", 3, 2),
    ("play-5-min", 5, 0),
    ("play-10-min", 10, 0),
    ("play-10-5", 10, 5),
    ("play-15-10", 15, 10),
    ("play-20-min", 20, 0),
    ("play-30-min", 30, 0),
    ("play-60-min", 60, 0),
];

fn address(minutes: u32, increment: u32) -> String {
    format!(
        "https://www.chess.com/play/online/new?base={}&timeIncrement={increment}&action=createLiveChallenge",
        minutes * 60
    )
}

fn name(minutes: u32, increment: u32) -> String {
    match increment {
        0 => format!("{minutes} minute"),
        _ => format!("{minutes} | {increment}"),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    _payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (_, minutes, increment) =
        GAMES.into_iter().find(|game| game.0 == command).ok_or("Unknown time control")?;
    ui::open_url(ctx, &address(minutes, increment)).await?;
    Ok(sdk::no_view(&format!("Opened a {} game on Chess.com", name(minutes, increment))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_match_their_time_control() {
        for (command, minutes, increment) in GAMES {
            let expected = match increment {
                0 => format!("play-{minutes}-min"),
                _ => format!("play-{minutes}-{increment}"),
            };
            assert_eq!(command, expected);
        }
    }
}
