mod finder;
mod ghostty;
mod ghostty_config;
mod ghostty_launch;
mod iterm;
mod platform;
mod ui;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Utility {
    Terminal,
    ITerm,
    Ghostty,
    TerminalFinder,
}

impl Utility {
    fn commands_and_titles(self) -> &'static Value {
        use std::sync::OnceLock;
        static TERMINAL: OnceLock<Value> = OnceLock::new();
        static ITERM: OnceLock<Value> = OnceLock::new();
        static GHOSTTY: OnceLock<Value> = OnceLock::new();
        static FINDER: OnceLock<Value> = OnceLock::new();
        let (slot, manifest) = match self {
            Self::Terminal => (&TERMINAL, include_str!("../terminal/extension.json")),
            Self::ITerm => (&ITERM, include_str!("../iterm/extension.json")),
            Self::Ghostty => (&GHOSTTY, include_str!("../ghostty/extension.json")),
            Self::TerminalFinder => (&FINDER, include_str!("../terminalfinder/extension.json")),
        };
        slot.get_or_init(|| serde_json::from_str(manifest).expect("valid bundled manifest"))
    }

    fn title(self, command: &str) -> &'static str {
        self.commands_and_titles()["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["name"] == command)
            .and_then(|entry| entry["title"].as_str())
            .unwrap_or("Terminal Utilities")
    }

    async fn dispatch(
        self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        if operation == "extension:dispose-session" {
            return Ok(sdk::unchanged());
        }
        if !cfg!(target_os = "macos") {
            return Err("This terminal workflow requires macOS".into());
        }
        if operation == RUN {
            let revision = state["revision"].clone();
            *state = json!({"preferences":payload["preferences"],"query":"","revision":revision});
        }
        let title = self.title(command);
        match self {
            Self::Terminal if operation == RUN => {
                let tab = command == "new-terminal-tab";
                if tab {
                    platform::hide(ctx).await;
                }
                platform::apple(
                    if tab {
                        finder::TERMINAL_TAB
                    } else {
                        finder::TERMINAL_WINDOW
                    },
                    &[],
                )
                .await?;
                Ok(sdk::no_view(title))
            }
            Self::TerminalFinder if operation == RUN => {
                finder::transfer(ctx, command, &payload["argumentValues"]).await?;
                Ok(sdk::no_view(title))
            }
            Self::ITerm => iterm::handle(ctx, command, title, operation, payload, state).await,
            Self::Ghostty => ghostty::handle(ctx, command, title, operation, payload, state).await,
            _ => Ok(sdk::unchanged()),
        }
    }
}

impl Extension for Utility {
    fn id(&self) -> &'static str {
        self.commands_and_titles()["id"]
            .as_str()
            .expect("bundled ID")
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        use std::sync::OnceLock;
        static TERMINAL: OnceLock<Vec<&'static str>> = OnceLock::new();
        static ITERM: OnceLock<Vec<&'static str>> = OnceLock::new();
        static GHOSTTY: OnceLock<Vec<&'static str>> = OnceLock::new();
        static FINDER: OnceLock<Vec<&'static str>> = OnceLock::new();
        let slot = match self {
            Self::Terminal => &TERMINAL,
            Self::ITerm => &ITERM,
            Self::Ghostty => &GHOSTTY,
            Self::TerminalFinder => &FINDER,
        };
        slot.get_or_init(|| {
            self.commands_and_titles()["commands"]
                .as_array()
                .expect("bundled commands")
                .iter()
                .map(|command| command["name"].as_str().expect("bundled command name"))
                .collect()
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(self.dispatch(ctx, command, operation, payload, state))
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
