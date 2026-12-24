//! WinUtils: starts Chris Titus Tech's WinUtil the way its author describes, after a question.
use crate::{detached::Launch, kit, places};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Fixed text: nothing from outside ever becomes part of it.
const START: &str = "irm 'https://christitus.com/win' | iex";

fn launch() -> Launch {
    let shell = places::system_program(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut launch = Launch::new(&shell, &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", START]);
    launch.console = true;
    launch
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let detail = "This downloads the current script from christitus.com and runs it with administrator rights. It can change Windows in many ways. Continue only if you trust it.";
    if !kit::confirm(ctx, "Run WinUtil?", detail, "Run WinUtil").await? {
        return Ok(sdk::no_view("WinUtil was not started"));
    }
    launch().elevated(None).await?;
    Ok(sdk::no_view("WinUtil is starting in its own window"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_is_one_argument() {
        let launch = launch();
        assert_eq!(launch.line, format!("-NoProfile -ExecutionPolicy Bypass -Command \"{START}\""));
        assert!(launch.console && launch.program.ends_with(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    }
}
