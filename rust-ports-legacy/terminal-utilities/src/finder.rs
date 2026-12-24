use crate::{iterm, platform, text};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;

pub const TERMINAL_WINDOW: &str = r#"tell application "Terminal"
do script ""
activate
end tell"#;

pub const TERMINAL_TAB: &str = r#"tell application "Terminal"
activate
if (count of windows) is 0 then
    do script ""
    return
end if
end tell
tell application "System Events" to tell process "Terminal"
if not frontmost then error "Terminal could not take focus"
keystroke "t" using command down
end tell"#;

const FINDER_WINDOW: &str = r#"if application "Finder" is not running then error "Finder is not running"
tell application "Finder"
if (count of Finder windows) is 0 then error "No Finder window is open"
return POSIX path of (target of front Finder window as alias)
end tell"#;

const TERMINAL_FINDER: &str = r#"if application "Terminal" is not running then error "Terminal is not running"
tell application "Terminal"
if (count of windows) is 0 then error "No Terminal window is open"
do script "open -a Finder ./" in selected tab of front window
end tell"#;

const ITERM_FINDER: &str = r#"if application "iTerm" is not running then error "iTerm is not running"
tell application "iTerm"
if (count of windows) is 0 then error "No iTerm window is open"
tell current session of current window to write text "open -a Finder ./"
end tell"#;

const GHOSTTY_FINDER: &str = r#"if application "Ghostty" is not running then error "Ghostty is not running"
tell application "Ghostty"
if (count of windows) is 0 then error "No Ghostty window is open"
return working directory of focused terminal of selected tab of front window
end tell"#;

const GUI_FINDER: &str = r#"on run argv
set bundleId to item 1 of argv
tell application "System Events"
set terminalProcesses to every application process whose bundle identifier is bundleId
if (count of terminalProcesses) is 0 then error "The terminal is not running"
set terminalProcess to item 1 of terminalProcesses
if (count of windows of terminalProcess) is 0 then error "The terminal has no open window"
set frontmost of terminalProcess to true
repeat 20 times
    if frontmost of terminalProcess then exit repeat
    delay 0.05
end repeat
if not frontmost of terminalProcess then error "The terminal could not take focus"
tell terminalProcess
    keystroke "open -a Finder ./"
    key code 36
end tell
end tell
end run"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Terminal {
    Cmux,
    Ghostty,
    ITerm,
    Kitty,
    Terminal,
    Tern,
    Warp,
    Wez,
}

const TERMINALS: &[(&str, Terminal, &str, &str)] = &[
    ("Cmux", Terminal::Cmux, "cmux", "com.cmuxterm.app"),
    (
        "Ghostty",
        Terminal::Ghostty,
        "Ghostty",
        "com.mitchellh.ghostty",
    ),
    ("ITerm", Terminal::ITerm, "iTerm", "com.googlecode.iterm2"),
    ("Kitty", Terminal::Kitty, "kitty", "net.kovidgoyal.kitty"),
    (
        "Terminal",
        Terminal::Terminal,
        "Terminal",
        "com.apple.Terminal",
    ),
    ("Tern", Terminal::Tern, "Tern", ""),
    ("Warp", Terminal::Warp, "Warp", "dev.warp.Warp-Stable"),
    ("Wez", Terminal::Wez, "WezTerm", "com.github.wez.wezterm"),
];

impl Terminal {
    fn parse(name: &str) -> Option<Self> {
        TERMINALS
            .iter()
            .find(|(suffix, _, app, _)| {
                name.eq_ignore_ascii_case(suffix) || name.eq_ignore_ascii_case(app)
            })
            .map(|(_, terminal, _, _)| *terminal)
    }

    fn app(self) -> (&'static str, &'static str) {
        let (_, _, name, bundle) = TERMINALS.iter().find(|entry| entry.1 == self).unwrap();
        (name, bundle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Clipboard(Terminal),
    Finder(Terminal),
    OpenFinder(Terminal),
}

fn route(command: &str, args: &Value) -> Result<Route, String> {
    if command == "index" {
        let (from, to) = (text(args, "from"), text(args, "to"));
        return match (from, to) {
            ("Clipboard", target) => Terminal::parse(target).map(Route::Clipboard),
            ("Finder", target) => Terminal::parse(target).map(Route::Finder),
            (source, "Finder") => Terminal::parse(source).map(Route::OpenFinder),
            _ => None,
        }
        .ok_or_else(|| "Choose a valid source and destination".into());
    }
    if let Some(target) = command.strip_prefix("clipboardTo") {
        return Terminal::parse(target)
            .map(Route::Clipboard)
            .ok_or("Unknown terminal".into());
    }
    if let Some(target) = command.strip_prefix("finderTo") {
        return Terminal::parse(target)
            .map(Route::Finder)
            .ok_or("Unknown terminal".into());
    }
    command
        .strip_suffix("ToFinder")
        .and_then(Terminal::parse)
        .map(Route::OpenFinder)
        .ok_or_else(|| "Unknown transfer command".into())
}

pub async fn transfer(ctx: &ExtensionContext, command: &str, args: &Value) -> Result<(), String> {
    let route = route(command, args)?;
    let terminal = match route {
        Route::Clipboard(app) | Route::Finder(app) | Route::OpenFinder(app) => app,
    };
    if matches!(route, Route::OpenFinder(_)) {
        return to_finder(ctx, terminal, command == "index").await;
    }
    let source = match route {
        Route::Clipboard(_) => {
            let reply =
                platform::host(ctx, "host.clipboard.read", json!({"format":"text"})).await?;
            let candidate = reply
                .as_str()
                .or_else(|| reply["text"].as_str())
                .ok_or("The clipboard does not contain a local path")?;
            // Preserve significant whitespace, and also accept a path copied with a trailing newline.
            if platform::expand_path(candidate).is_ok_and(|path| path.is_dir()) {
                candidate.to_owned()
            } else {
                candidate.trim().to_owned()
            }
        }
        Route::Finder(_) => platform::apple(FINDER_WINDOW, &[]).await?,
        Route::OpenFinder(_) => unreachable!(),
    };
    let path = platform::expand_path(&source)?;
    if !path.is_dir() {
        return Err("The source must be an existing local directory".into());
    }
    let (name, bundle) = terminal.app();
    match terminal {
        Terminal::Cmux => {
            let path = platform::path_text(&path)?;
            cmux(ctx, &[path]).await?;
        }
        Terminal::ITerm if command != "index" => {
            iterm::open_directory(ctx, "tab", &path).await?;
        }
        Terminal::Wez if command != "index" => {
            platform::execute(
                "/usr/bin/open",
                [
                    "-n",
                    "-b",
                    bundle,
                    "--args",
                    "start",
                    "--cwd",
                    platform::path_text(&path)?,
                ],
                10,
                "WezTerm",
            )
            .await?;
        }
        _ => {
            let app = platform::app(ctx, name, &[bundle]).await?;
            platform::open_with(ctx, &path, &app).await?;
        }
    }
    Ok(())
}

async fn to_finder(
    ctx: &ExtensionContext,
    terminal: Terminal,
    generic: bool,
) -> Result<(), String> {
    let path = match terminal {
        Terminal::Cmux => {
            let reply = cmux(ctx, &["--json", "sidebar-state"]).await?;
            let result: Value =
                serde_json::from_str(&reply).map_err(|_| "cmux returned invalid JSON")?;
            cmux_cwd(&result)
                .ok_or("cmux did not return a focused working directory")?
                .to_owned()
        }
        Terminal::Tern => {
            let app = platform::app(ctx, "Tern", &[]).await?;
            let reply = platform::execute(
                app.join("Contents/MacOS/tern"),
                ["ls", "--json"],
                10,
                "Tern",
            )
            .await?;
            let result: Value =
                serde_json::from_str(&reply).map_err(|_| "Tern returned invalid JSON")?;
            tern_cwd(&result)
                .ok_or("Tern did not return a focused working directory")?
                .to_owned()
        }
        Terminal::Ghostty => platform::apple(GHOSTTY_FINDER, &[]).await?,
        Terminal::Terminal | Terminal::ITerm if !generic => {
            platform::apple(
                if terminal == Terminal::Terminal {
                    TERMINAL_FINDER
                } else {
                    ITERM_FINDER
                },
                &[],
            )
            .await?;
            return Ok(());
        }
        _ => {
            let (_, bundle) = terminal.app();
            platform::hide(ctx).await;
            platform::apple(GUI_FINDER, &[bundle]).await?;
            return Ok(());
        }
    };
    let directory = platform::expand_path(&path)?;
    if !directory.is_dir() {
        return Err("The terminal did not return an existing local directory".into());
    }
    platform::open_with(
        ctx,
        &directory,
        Path::new("/System/Library/CoreServices/Finder.app"),
    )
    .await
}

async fn cmux(ctx: &ExtensionContext, args: &[&str]) -> Result<String, String> {
    let app = platform::app(ctx, "cmux", &["com.cmuxterm.app"]).await?;
    platform::execute(app.join("Contents/Resources/bin/cmux"), args, 10, "cmux").await
        .map_err(|err| {
            if ["Access denied", "Broken pipe", "Failed to write to socket", "timed out"].iter().any(|s| err.contains(s)) {
                format!("{err}. Check cmux Settings → Automation → Socket Mode and allow local automation.")
            } else {
                err
            }
        })
}

fn walk(value: &Value, mut find: impl FnMut(&Value) -> Option<&str> + Copy) -> Option<&str> {
    find(value).or_else(|| match value {
        Value::Array(items) => items.iter().find_map(|item| walk(item, find)),
        Value::Object(items) => items.values().find_map(|item| walk(item, find)),
        _ => None,
    })
}

fn first_text<'a>(node: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        node.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
    })
}

fn cmux_cwd(data: &Value) -> Option<&str> {
    walk(data, |node| {
        first_text(
            node,
            &[
                "focusedCwd",
                "focused_cwd",
                "focusedWorkingDirectory",
                "focused_working_directory",
            ],
        )
    })
    .or_else(|| {
        walk(data, |node| {
            [
                "focused",
                "active",
                "isFocused",
                "isActive",
                "selected",
                "current",
            ]
            .iter()
            .any(|key| node[*key] == true)
            .then(|| {
                walk(node, |child| {
                    first_text(child, &["cwd", "workingDirectory", "working_directory"])
                })
            })
            .flatten()
        })
    })
}

fn tern_cwd(data: &Value) -> Option<&str> {
    fn matching<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
        data.as_array()?.iter().find(|item| item[key] == true)
    }
    let session = matching(&data["sessions"], "shown")?;
    let tab = matching(&session["tabs"], "shown")?;
    let block = matching(&tab["blocks"], "focused")?;
    first_text(block, &["cwd"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Utility;
    use tezbar_extension_sdk::Extension;

    #[test]
    fn every_declared_transfer_routes() {
        for command in Utility::TerminalFinder.commands() {
            let args = json!({"from":"Clipboard","to":"Ghostty"});
            assert!(route(command, &args).is_ok(), "{command}");
        }
        assert_eq!(
            route("index", &json!({"from":"cmux","to":"Finder"})),
            Ok(Route::OpenFinder(Terminal::Cmux))
        );
        assert!(route("index", &json!({"from":"Ghostty","to":"Warp"})).is_err());
    }

    #[test]
    fn resolves_only_reported_focused_cwds() {
        let fixture = "/fixture/quotes '\" $ amp& newline\nhere";
        assert_eq!(
            cmux_cwd(
                &json!({"other":{"cwd":"/wrong"},"focused":{"isFocused":true,"nested":{"working_directory":fixture}}})
            ),
            Some(fixture)
        );
        assert_eq!(cmux_cwd(&json!({"tabs":[{"cwd":"/not-focused"}]})), None);
        assert_eq!(
            tern_cwd(&json!({"sessions":[
                {"shown":false,"tabs":[{"shown":true,"blocks":[{"focused":true,"cwd":"/wrong"}]}]},
                {"shown":true,"tabs":[{"shown":true,"blocks":[{"focused":true,"cwd":fixture}]}]}
            ]})),
            Some(fixture)
        );
    }
}
