//! Trimmy: turns a copied multi-line shell command into one line that runs, and mends wrapped
//! addresses and paths.
use crate::shared::{self, rx};
use regex::Regex;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LIMIT: usize = 4 * 1024 * 1024;
const SHOWN: usize = 60_000;
const LEVELS: &[(&str, &str)] = &[("low", "Low (safer)"), ("normal", "Normal"), ("high", "High (eager)")];
const COMMANDS: &[&str] = &[
    "sudo", "apt", "brew", "git", "python", "pip", "pnpm", "npm", "yarn", "cargo", "bundle", "rails", "go", "make",
    "xcodebuild", "swift", "kubectl", "docker", "podman", "aws", "gcloud", "az", "ls", "cd", "cat", "echo", "env",
    "export", "open", "node", "java", "ruby", "perl", "bash", "zsh", "fish", "pwsh", "sh", "apt-get", "npx", "pipx",
    "curl", "wget", "ssh", "helm", "terraform",
];

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Low,
    Normal,
    High,
}

impl Level {
    fn new(name: &str) -> Self {
        match name {
            "low" => Self::Low,
            "high" => Self::High,
            _ => Self::Normal,
        }
    }
}

fn most(count: usize) -> usize {
    count / 2 + 1
}

fn known_command(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or_default().to_lowercase();
    let name = word.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    word.starts_with("./") || word.starts_with("~/") || COMMANDS.contains(&name)
}

fn command_line(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("[[") || (!line.ends_with('.') && rx!(r"^(sudo\s+)?[A-Za-z0-9./~_-]+(\s|$)").is_match(line))
}

/// Removes the frame that terminal programs draw around text.
fn unbox(text: &str) -> String {
    if !rx!("[│┃╎╏┆┇┊┋╽╿￨｜]").is_match(text) {
        return text.to_owned();
    }
    let mut text = text.replace("│ │", " ");
    let left = rx!(r"^\s*[│┃╎╏┆┇┊┋╽╿￨｜]+ ?");
    let right = rx!(r" ?[│┃╎╏┆┇┊┋╽╿￨｜]+\s*$");
    let filled: Vec<&str> = text.split('\n').filter(|line| !line.trim().is_empty()).collect();
    let framed = |side: &Regex| filled.iter().filter(|line| side.is_match(line)).count() >= most(filled.len());
    let (on_left, on_right) = (framed(left), framed(right));
    if on_left || on_right {
        let strip = |line: &str| {
            let line = if on_left { left.replace(line, "").into_owned() } else { line.to_owned() };
            if on_right { right.replace(&line, "").into_owned() } else { line }
        };
        text = text.split('\n').map(strip).collect::<Vec<_>>().join("\n");
    }
    // What is left stood in the middle of a line. In a path it goes; between words it is a space.
    let text = rx!(r"\|\s*[│┃╎╏┆┇┊┋╽╿￨｜]+\s*").replace_all(&text, "| ");
    let text = rx!(r"([:/])\s*[│┃╎╏┆┇┊┋╽╿￨｜]+\s*([A-Za-z0-9])").replace_all(&text, "$1$2");
    let text = rx!(r"\s*[│┃╎╏┆┇┊┋╽╿￨｜]+\s*").replace_all(&text, " ");
    rx!(" {2,}").replace_all(&text, " ").trim().to_owned()
}

/// The line without a leading `$` or `#`, if a command follows.
fn unprompted(line: &str) -> Option<String> {
    let start = line.len() - line.trim_start().len();
    let (space, rest) = line.split_at(start);
    let (mark, command) = (rest.chars().next()?, rest.get(1..)?.trim());
    let usable = !command.ends_with(['.', '?', '!']) && command_line(command);
    let likely = match mark {
        '$' => known_command(command) || command.contains(|c: char| "-./~$".contains(c) || c.is_ascii_digit()),
        // A hash also starts comments and headings, so only a command that is known counts.
        '#' => known_command(command),
        _ => false,
    };
    (usable && likely).then(|| format!("{space}{command}"))
}

fn strip_prompts(text: &str) -> String {
    let filled = text.split('\n').filter(|line| !line.trim().is_empty()).count();
    let lines: Vec<(&str, Option<String>)> = text.split('\n').map(|line| (line, unprompted(line))).collect();
    let found = lines.iter().filter(|(_, stripped)| stripped.is_some()).count();
    if found < most(filled) {
        return text.to_owned();
    }
    lines.into_iter().map(|(line, stripped)| stripped.unwrap_or_else(|| line.to_owned())).collect::<Vec<_>>().join("\n")
}

/// One address that a narrow window broke into several lines.
fn join_address(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    let one = lower.matches("https://").count() + lower.matches("http://").count() == 1;
    if !one || !lower.starts_with("http") || !lower.contains('\n') {
        return None;
    }
    let joined: String = text.lines().map(str::trim).collect();
    let valid = url::Url::parse(&joined).is_ok() && !joined.contains(char::is_whitespace);
    valid.then_some(joined)
}

fn quote_path(text: &str) -> Option<String> {
    let path = text.trim();
    let first = path.split_whitespace().next()?;
    let quoted = path.len() > 1 && ['"', '\''].iter().any(|q| path.starts_with(*q) && path.ends_with(*q));
    // A script with arguments, or a program with options, is a command and not a path.
    let command = rx!(r"\s--?[A-Za-z]|^\S+\.(sh|py|js|rb|pl|ps1|bat|cmd|exe)\s").is_match(path);
    if path.contains('\n') || !path.contains(' ') || quoted || command || path.contains("://") || !first.contains('/') {
        return None;
    }
    Some(format!("\"{}\"", path.replace('"', "\\\"")))
}

fn list_like(lines: &[&str]) -> bool {
    let entry = |line: &&&str| rx!(r"^\s*([-*•]\s+\S|[0-9]+[.)]\s+\S|[A-Za-z0-9]{4,}\s*$)").is_match(line);
    lines.iter().filter(entry).count() >= most(lines.len())
}

/// The first line starts a command and all others continue it.
fn continued(lines: &[&str]) -> bool {
    let rest = lines.get(1..).unwrap_or_default();
    let indented = |line: &&str| line.starts_with(char::is_whitespace);
    let follows = |line: &&str| {
        indented(line) || line.starts_with(['|', ';', '>', '<', '-']) || line.starts_with("&&") || line.starts_with("2>")
    };
    lines.first().is_some_and(|line| command_line(line)) && rest.iter().any(indented) && rest.iter().all(follows)
}

fn flatten(text: &str) -> String {
    // A word that was cut at a hyphen, in capitals or after a slash belongs together.
    let text = rx!(r"([A-Za-z0-9._~-])-\s*\n\s*([A-Za-z0-9._~])").replace_all(text, "$1-$2");
    let text = rx!(r"([A-Z0-9_.])\n([A-Z0-9_.])").replace_all(&text, "$1$2");
    let text = rx!(r"([/~])\s*\n\s*([A-Za-z0-9._])").replace_all(&text, "$1$2");
    let text = rx!(r"\\\s*\n").replace_all(&text, " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn one_line(text: &str, level: Level) -> Option<String> {
    let count = text.split('\n').count();
    let lines: Vec<&str> = text.split('\n').filter(|line| !line.trim().is_empty()).collect();
    if lines.len() < 2 || count > 10 || (level == Level::Low && count > 4) {
        return None;
    }
    let slashed = text.contains("\\\n");
    let piped = rx!(r"[|&]{1,2}").is_match(text);
    let prompted = rx!(r"(?m)^\s*\$").is_match(text);
    let path = rx!(r"[A-Za-z0-9._~-]+/[A-Za-z0-9._~-]+").is_match(text);
    let known = lines.iter().any(|line| known_command(line));
    let commands = lines.iter().filter(|line| command_line(line)).count();
    if level != Level::High {
        let joined = slashed || rx!(r"(?m)(\\|[|&]{1,2}|;)\s*$|^\s*[|&]{1,2}\s+\S").is_match(text);
        // Several commands of their own must not run as one.
        if list_like(&lines) || (!joined && lines.len() >= 3 && commands == lines.len()) {
            return None;
        }
        let strong = slashed || piped || prompted || path;
        let marked = rx!(r"(?m)[@<>]|(^|\s)(--?[A-Za-z0-9]|\.?/|~/|\.[A-Za-z0-9_-])|\b[A-Za-z_][A-Za-z0-9_]*=").is_match(text);
        let source = rx!(r"[{}]|(?i:begin)").is_match(text)
            && rx!(r"(?m)^\s*(import|package|namespace|using|template|class|struct|enum|extension|protocol|interface|func|def|fn|let|var|public|private|internal|open|protected|if|for|while)\b").is_match(text);
        if !strong && (source || !(known || marked)) {
            return None;
        }
    }
    let signs = [
        slashed,
        piped,
        prompted,
        continued(&lines),
        known,
        commands == lines.len(),
        rx!(r"(?m)^\s*(sudo\s+)?[A-Za-z0-9./~_-]+").is_match(text),
        path,
    ];
    let needed = match level {
        Level::Low => 3,
        Level::Normal => 2,
        Level::High => 1,
    };
    (signs.iter().filter(|sign| **sign).count() >= needed).then(|| flatten(text))
}

fn clean(text: &str, level: Level) -> String {
    let mut text = strip_prompts(&unbox(text));
    for step in [join_address(&text), quote_path(&text)] {
        text = step.unwrap_or(text);
    }
    one_line(&text, level).unwrap_or(text)
}

struct Input {
    text: String,
    source: &'static str,
}

async fn input(ctx: &ExtensionContext, payload: &Value) -> Result<Input, String> {
    let prefer = payload["preferences"]["preferSelectionFallback"] != false;
    if prefer {
        let text = shared::selection(ctx).await;
        if !text.trim().is_empty() {
            return sized(text, "selected text");
        }
        if cfg!(target_os = "macos") {
            let ask = json!({"kind": "files", "includeDirectories": true});
            let files = ctx.host("host.selection.read", ask).await.unwrap_or_default();
            if let Some(path) = files.as_str().or_else(|| files[0].as_str()).filter(|path| !path.is_empty()) {
                return sized(path.to_owned(), "Finder path");
            }
        }
    }
    let mut text = shared::clipboard(ctx).await?;
    if text.trim().is_empty() {
        // A copy made just before the command may still be on its way.
        tokio::time::sleep(Duration::from_millis(150)).await;
        text = shared::clipboard(ctx).await?;
    }
    if text.trim().is_empty() {
        let empty = if prefer {
            "There is no selected text and no text on the clipboard"
        } else {
            "The clipboard has no text. Copy some first."
        };
        return Err(empty.into());
    }
    sized(text, "clipboard")
}

fn sized(text: String, source: &'static str) -> Result<Input, String> {
    if text.len() > LIMIT {
        return Err("The text is too large. The limit is 4 MB.".into());
    }
    Ok(Input { text, source })
}

async fn trim(ctx: &ExtensionContext, payload: &Value, into_app: bool) -> CoreResult {
    let Input { text, source } = input(ctx, payload).await?;
    let cleaned = clean(&text, Level::new(ui::text(&payload["preferences"], "aggressiveness")));
    let same = cleaned == text;
    if into_app {
        shared::paste(ctx, &cleaned).await?;
        let said = if same { format!("Pasted {source} unchanged") } else { format!("Trimmed and pasted {source}") };
        return Ok(sdk::no_view(&said));
    }
    if same && source == "clipboard" {
        return Ok(sdk::no_view("Already clean, nothing changed"));
    }
    shared::copy(ctx, &cleaned).await?;
    let said = if same { format!("Copied {source} to clipboard") } else { format!("Trimmed {source} to clipboard") };
    Ok(sdk::no_view(&said))
}

fn preview(state: &mut Value) -> Value {
    let (text, level) = (ui::text(state, "text").to_owned(), ui::text(state, "level").to_owned());
    let cleaned = clean(&text, Level::new(&level));
    let mut view = View::default();
    let mut actions = vec![
        view.action("Copy Trimmed Result", "copy", Value::Null),
        view.action("Paste Trimmed Result", "paste", Value::Null),
        view.action("Copy Original Input", "original", Value::Null),
    ];
    for (id, name) in LEVELS.iter().filter(|(id, _)| *id != level) {
        actions.push(view.action(&format!("Aggressiveness: {name}"), "level", *id));
    }
    let name = LEVELS.iter().find(|(id, _)| *id == level).map_or("Normal", |(_, name)| name);
    let block = |text: &str| shared::fence(&shared::short(text, SHOWN), "");
    let mut markdown = format!(
        "# Trim Preview\n\n**Source:** {}\n\n**Aggressiveness:** {name}\n\n## Original\n\n{}\n\n## Trimmed\n\n{}",
        ui::text(state, "source"),
        block(&text),
        block(&cleaned),
    );
    if cleaned == text {
        markdown.push_str("\n\nNothing had to be changed.");
    }
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    shared::finish(view, state, "Trim and Preview", root)
}

fn failed(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = [view.action("Try Again", "again", Value::Null)];
    let markdown = format!("# Nothing to preview\n\n{reason}");
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    shared::finish(view, state, "Trim and Preview", root)
}

async fn open_preview(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let input = input(ctx, payload).await;
    if payload["preferences"]["preferSelectionFallback"] != false {
        shared::show_window(ctx).await;
    }
    let input = match input {
        Ok(input) => input,
        Err(reason) => return failed(state, &reason),
    };
    let stored = sdk::read_store(ctx, "preview").await.unwrap_or_default();
    let choices = [ui::text(&stored, "aggressiveness"), ui::text(&payload["preferences"], "aggressiveness")];
    let level = choices.into_iter().find(|level| LEVELS.iter().any(|(id, _)| id == level)).unwrap_or("normal");
    *state = json!({"text": input.text, "source": input.source, "level": level});
    preview(state)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        if command == "preview-trim" {
            return Ok(open_preview(ctx, payload, state).await);
        }
        let result = trim(ctx, payload, command == "trim-and-paste").await;
        if result.is_err() {
            shared::show_window(ctx).await;
        }
        return result;
    }
    if op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if verb == "again" || !state["text"].is_string() {
        return Ok(open_preview(ctx, payload, state).await);
    }
    let text = ui::text(state, "text");
    let level = Level::new(ui::text(state, "level"));
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, &clean(text, level), "Copied the trimmed result").await,
        "paste" => shared::paste(ctx, &clean(text, level)).await,
        "original" => ui::copy_text(ctx, text, "Copied the original input").await,
        "level" => {
            state["level"] = data.clone();
            let saved = sdk::update_store(ctx, "preview", move |store| {
                store["aggressiveness"] = data;
                Ok(())
            });
            let saved = saved.await.is_ok();
            let view = preview(state);
            Ok(if saved { view } else { shared::with_notice(view, "This choice could not be saved for next time", false) })
        }
        _ => Ok(preview(state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(text: &str) -> String {
        clean(text, Level::Normal)
    }

    #[test]
    fn commands_become_one_line() {
        assert_eq!(normal("docker run \\\n  -p 80:80 \\\n  nginx"), "docker run -p 80:80 nginx");
        assert_eq!(normal("cat x |\n  grep имя"), "cat x | grep имя");
        assert_eq!(normal("$ brew install jq\n"), "brew install jq\n");
        assert_eq!(normal("curl https://a.b/very/\nlong/path -o x"), "curl https://a.b/very/long/path -o x");
        assert_eq!(normal("kubectl apply -f some-\nfile.yaml"), "kubectl apply -f some-file.yaml");
        assert_eq!(clean("docker run -p 80:80\n-d nginx", Level::High), "docker run -p 80:80 -d nginx");
    }

    #[test]
    fn other_text_stays() {
        for text in [
            "Dear all,\nthis is a letter. 👋",
            "- one\n- two\n- three",
            "git add .x\ngit commit\ngit push",
            "fn main() {\n    let x = 1;\n}",
            "# Version 2",
            "",
            "one line",
        ] {
            assert_eq!(normal(text), text);
        }
        let long = "echo a \\\n".repeat(11);
        assert_eq!(clean(&long, Level::High), long);
        let five = "ls \\\n-a \\\n-b \\\n-c \\\n-d";
        assert_eq!((clean(five, Level::Low).as_str(), normal(five).as_str()), (five, "ls -a -b -c -d"));
    }

    #[test]
    fn frames_addresses_and_paths_are_mended() {
        assert_eq!(normal("│ git status │\n│ --short     │"), "git status --short");
        assert_eq!(normal("https://example.com/a\n  /b?x=1\n"), "https://example.com/a/b?x=1");
        assert_eq!(normal("/Users/me/My Файл.txt"), "\"/Users/me/My Файл.txt\"");
        for command in ["/bin/ls -la x", "./build.sh all", "\"/a b\""] {
            assert_eq!(normal(command), command);
        }
    }

    #[test]
    fn eager_mode_joins_what_normal_mode_leaves() {
        let text = "some words\nin two lines";
        assert_eq!((normal(text).as_str(), clean(text, Level::High).as_str()), (text, "some words in two lines"));
    }

    #[test]
    fn odd_text_does_not_panic() {
        for text in ["$", "#", "$é", "é$ ls", "│", "\n\n", "\"", "'", "👋\n👋", "$ \n$ "] {
            for level in [Level::Low, Level::Normal, Level::High] {
                clean(text, level);
            }
        }
    }
}
