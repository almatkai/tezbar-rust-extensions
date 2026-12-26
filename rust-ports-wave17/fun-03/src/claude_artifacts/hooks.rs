//! What the settings of Claude Code say about the hook that records artifacts.
use super::index;
use crate::{files, kit::{self, text}};
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const DOCS: &str = "https://github.com/chrismessina/raycast-claude-artifacts#setup";
const SCRIPT: &str = "https://raw.githubusercontent.com/chrismessina/raycast-claude-artifacts/main/scripts/record-artifact.sh";
/// The entry for `hooks.PostToolUse`.
pub const ENTRY: &str = r#"{
  "matcher": "Artifact",
  "hooks": [
    {
      "type": "command",
      "command": "$HOME/.claude/hooks/record-artifact.sh",
      "timeout": 10
    }
  ]
}"#;
const COUNT: &str = r#"jq '[.hooks.PostToolUse[]? | select(.matcher == "Artifact") | .hooks[]? | select((.command // "") | test("record-artifact"))] | length' ~/.claude/settings.json"#;
/// Programs that may stand before the script in a command.
const LAUNCHERS: [&str; 10] = ["env", "sh", "bash", "zsh", "dash", "ksh", "node", "perl", "python", "python3"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Registered,
    Missing,
    /// Hooks are switched off, whatever is registered.
    Disabled,
    /// There are no readable settings, which says nothing about the hook.
    Unknown,
}

pub struct Recorder {
    pub script: PathBuf,
    /// The program that runs the script; then the script needs no permission to be executed.
    pub launcher: Option<&'static str>,
}

/// The settings of the user and the ones for this computer only.
pub fn settings() -> [PathBuf; 2] {
    ["settings.json", "settings.local.json"].map(|name| index::folder().join(name))
}

pub fn prompt() -> String {
    format!(
        "Set up Claude Code so that it records the artifacts I publish. The Claude Artifacts extension of Tezbar reads that record.\n\n\
         1. Show me the script {SCRIPT} and wait until I have read it. Then save it as ~/.claude/hooks/record-artifact.sh and make it executable.\n\n\
         2. Make a backup of ~/.claude/settings.json. Then add this entry at the end of hooks.PostToolUse. Create the list if there is none; do not change, move or remove any entry that is already in it.\n\n{ENTRY}\n\n\
         3. Check that the entry is there:\n\n{COUNT}\n\nThe result must be 1 or more. Tell me if it is 0.\n\n\
         4. Check that neither disableAllHooks nor allowManagedHooksOnly is true in that file. Each of them keeps the hook from running.\n\n\
         5. The script needs the programs jq and perl. Tell me if one of them is missing.\n\n\
         At the end, ask me to publish an artifact as a test. If it is not recorded, I should restart Claude Code first, because a running session may not notice a new hook."
    )
}

/// A text as one word for a POSIX shell.
fn quoted(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

/// For a script that is registered but no longer understands the answers of Claude Code.
pub fn repair_prompt(script: &str) -> String {
    let word = quoted(script);
    format!(
        "The Claude Code hook that records my published artifacts does not record them any more. It is registered correctly; only the script is out of date.\n\n\
         1. Show me the script {SCRIPT} and wait until I have read it. Then replace the contents of {word} with it and keep the permissions of that file.\n\n\
         2. Leave ~/.claude/settings.json alone. A second entry would record every artifact twice.\n\n\
         3. Test the new script with a temporary home folder, so that my real record is not touched:\n\n\
         d=\"$(mktemp -d)\" && mkdir -p \"$d/.claude\" && echo '{{\"cwd\":\"/tmp\",\"tool_name\":\"Artifact\",\"tool_input\":{{}},\"tool_response\":{{\"url\":\"https://claude.ai/artifact/TezbarDoctorSelfTest1\",\"title\":\"Self-Test\",\"audience\":\"owner\"}}}}' | HOME=\"$d\" bash {word}; cat \"$d/.claude/artifacts.json\"\n\n\
         It must print an entry with the id TezbarDoctorSelfTest1.\n\n\
         No restart is needed, because Claude Code starts the script anew for every artifact. At the end, tell me to run the command Run Doctor of the Claude Artifacts extension in Tezbar again and to add the missing artifacts there."
    )
}

pub fn guide() -> String {
    let windows = if cfg!(windows) { "\nOn Windows, Claude Code runs hooks in Git Bash, so Git for Windows has to be installed. Run the commands in Git Bash too.\n" } else { "" };
    format!(
        "# Turn On Artifact Tracking\n\nThis list shows what a hook of Claude Code writes to `~/.claude/artifacts.json`. Nothing writes to that file at the moment, so **new artifacts do not appear here**.\n\n\
         ## Let Claude Code do it\n\nCopy the setup prompt and paste it into a Claude Code session. Claude Code shows you the script first, installs it, adds the hook next to the ones you have, and checks the result.\n\n\
         ## Do it yourself\n{windows}\n**1. Read the script and save it**\n\n[record-artifact.sh]({SCRIPT})\n\n```bash\nmkdir -p ~/.claude/hooks\ncurl -fsSL -o ~/.claude/hooks/record-artifact.sh \\\n  {SCRIPT}\nchmod +x ~/.claude/hooks/record-artifact.sh\n```\n\n\
         **2. Register it** in `~/.claude/settings.json` under `hooks.PostToolUse`. Add it to the list that may be there already:\n\n```json\n{ENTRY}\n```\n\n\
         **3. Check it.** This has to print 1 or more:\n\n```bash\n{COUNT}\n```\n\n\
         `disableAllHooks` and `allowManagedHooksOnly` must not be `true` in that file; each of them keeps the hook from running.\n\n\
         The script needs `jq` and `perl` and records nothing without them. Publish an artifact as a test, and restart Claude Code if it does not appear.\n"
    )
}

/// Whether an entry runs after the Artifact tool. No matcher means every tool.
fn concerns(entry: &Value) -> bool {
    match &entry["matcher"] {
        Value::Null => true,
        Value::String(matcher) => matcher.is_empty() || Regex::new(matcher).is_ok_and(|matcher| matcher.is_match("Artifact")),
        _ => false,
    }
}

/// The command that records artifacts. Other tools register hooks for everything, so the command
/// itself has to be about artifacts. The probe of the original project records nothing.
fn command(settings: &Value) -> Option<&str> {
    let hooks = kit::array(&settings["hooks"]["PostToolUse"]).iter().filter(|entry| concerns(entry)).flat_map(|entry| kit::array(&entry["hooks"]));
    hooks.map(|hook| text(hook, "command")).find(|command| {
        let command = command.to_lowercase();
        command.contains("artifact") && !command.contains("probe-artifact-hook.sh")
    })
}

/// A path as the shell of the hook sees it, for this system.
fn native(word: &str) -> Option<PathBuf> {
    let home = files::home().to_string_lossy().into_owned();
    let mut word = word.to_owned();
    for short in ["${HOME}", "$HOME", "~"] {
        if let Some(rest) = word.strip_prefix(short).filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
            word = format!("{home}{rest}");
            break;
        }
    }
    if cfg!(windows) {
        // Git Bash writes C:\ as /c/.
        let mut letters = word.chars();
        if let (Some('/'), Some(disk @ ('a'..='z' | 'A'..='Z')), Some('/')) = (letters.next(), letters.next(), letters.next()) {
            word = format!("{disk}:/{}", letters.as_str());
        }
    }
    let path = PathBuf::from(&word);
    (path.is_absolute() || word.starts_with('/')).then_some(path)
}

fn launcher(word: &str) -> Option<&'static str> {
    let name = index::base(word);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    LAUNCHERS.into_iter().find(|known| *known == name)
}

/// The script in a command line. Whether it exists is not asked here: a script that is gone has to
/// be reported and not replaced by another one.
fn script(command: &str) -> Option<PathBuf> {
    let found = |word: &str| native(word).filter(|_| launcher(word).is_none());
    // A path with a space is always quoted, so quoted parts come first; `A="..."` only sets a value.
    let parts = Regex::new(r#"(=?)["']([^"']+)["']"#).ok()?;
    let quoted = parts.captures_iter(command).filter(|part| part[1].is_empty()).find_map(|part| found(&part[2]));
    quoted.or_else(|| command.split_whitespace().filter(|word| !word.contains('=')).find_map(|word| found(word.trim_matches(['"', '\'']))))
}

/// The first word that is no setting decides: a launcher, or the script itself.
fn runs_with(command: &str) -> Option<&'static str> {
    let words = command.split_whitespace().filter(|word| !word.contains('='));
    let mut words = words.map(|word| word.trim_matches(['"', '\''])).skip_while(|word| launcher(word) == Some("env"));
    words.next().and_then(launcher)
}

fn load(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn judge(all: &[Value]) -> Status {
    let off = |settings: &Value| ["disableAllHooks", "allowManagedHooksOnly"].iter().any(|name| settings[*name] == true);
    if all.is_empty() {
        Status::Unknown
    } else if all.iter().any(off) {
        Status::Disabled
    } else if all.iter().any(|settings| command(settings).is_some()) {
        Status::Registered
    } else {
        Status::Missing
    }
}

pub fn read() -> (Status, Recorder) {
    let all: Vec<Value> = settings().iter().filter_map(|path| load(path)).collect();
    let named = all.iter().filter_map(command).find_map(|command| Some(Recorder { script: script(command)?, launcher: runs_with(command) }));
    let usual = || Recorder { script: index::folder().join("hooks").join("record-artifact.sh"), launcher: None };
    (judge(&all), named.unwrap_or_else(usual))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with(matcher: Value, command: &str) -> Value {
        json!({"hooks": {"PostToolUse": [{"matcher": "Bash", "hooks": [{"command": "/srv/artifact-bash.sh"}]}, {"matcher": matcher, "hooks": [{"command": 5}, {"command": command}]}]}})
    }

    #[test]
    fn the_recorder_is_recognised() {
        for matcher in [json!(null), json!(""), json!("Artifact"), json!("Write|Artifact"), json!("^Art.*")] {
            assert_eq!(judge(&[with(matcher.clone(), "/srv/record-artifact.sh")]), Status::Registered, "{matcher}");
        }
        for (matcher, command) in [(json!("Write"), "/srv/record-artifact.sh"), (json!("("), "/srv/record-artifact.sh"), (json!(7), "/srv/record-artifact.sh"),
            (json!(""), "/srv/notify.sh"), (json!("Artifact"), "bash '/srv/probe-artifact-hook.sh'")] {
            assert_eq!(judge(&[with(matcher, command)]), Status::Missing, "{command}");
        }
        let mut off = with(json!("Artifact"), "/srv/record-artifact.sh");
        off["disableAllHooks"] = json!(true);
        assert_eq!((judge(&[off]), judge(&[])), (Status::Disabled, Status::Unknown));
        for odd in [json!([]), json!({"hooks": []}), json!({"hooks": {"PostToolUse": {"a": 1}}}), json!("x")] {
            assert_eq!(judge(&[odd]), Status::Missing);
        }
    }

    #[test]
    fn the_script_is_found_in_a_command() {
        let of = |command: &str| script(command).map(|path| path.to_string_lossy().replace('\\', "/"));
        assert_eq!(of("/srv/record-artifact.sh").as_deref(), Some("/srv/record-artifact.sh"));
        assert_eq!(of("env CONFIG=\"/srv/config\" bash \"/srv/my hooks/artifact.sh\"").as_deref(), Some("/srv/my hooks/artifact.sh"));
        assert_eq!(of("A=1 /usr/bin/env bash /srv/Артефакт.sh --x").as_deref(), Some("/srv/Артефакт.sh"));
        assert_eq!(of("record-artifact.sh"), None);
        let home = files::home().to_string_lossy().replace('\\', "/");
        for short in ["$HOME/a.sh", "\"${HOME}/a.sh\"", "~/a.sh"] {
            assert_eq!(of(short), Some(format!("{home}/a.sh")), "{short}");
        }
        if cfg!(windows) {
            assert_eq!(of("/c/hooks/artifact.sh").as_deref(), Some("c:/hooks/artifact.sh"));
            assert_eq!(of("\"C:\\my hooks\\artifact.sh\"").as_deref(), Some("C:/my hooks/artifact.sh"));
        }
    }

    #[test]
    fn the_launcher_is_found_in_a_command() {
        assert_eq!(runs_with("bash /srv/a.sh"), Some("bash"));
        assert_eq!(runs_with("X=1 /usr/bin/env python3 /srv/a.py"), Some("python3"));
        assert_eq!((runs_with("/srv/a.sh bash"), runs_with(""), runs_with("env /srv/a.sh")), (None, None, None));
    }

    #[test]
    fn prompts_name_the_real_script() {
        assert!(repair_prompt("/srv/it's/a.sh").contains(r"bash '/srv/it'\''s/a.sh';"));
        assert!(prompt().contains(ENTRY) && guide().contains(ENTRY));
    }
}
