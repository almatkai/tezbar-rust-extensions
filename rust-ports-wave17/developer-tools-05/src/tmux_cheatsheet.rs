//! A cheat sheet of tmux commands with the keys that work in the user's own setup.
//!
//! The prefix and changed keys are read from the configuration files. tmux itself is not started,
//! because a new server would run the plugins and scripts of that configuration.
use crate::{kit, places};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

struct Entry {
    group: &'static str,
    /// What to type after `tmux `. Parts in angle brackets are for the user to fill in.
    usage: &'static str,
    about: &'static str,
    /// The key tmux gives it after the prefix.
    key: &'static str,
}

const fn entry(group: &'static str, usage: &'static str, about: &'static str, key: &'static str) -> Entry {
    Entry { group, usage, about, key }
}

const GROUPS: [&str; 7] = ["Sessions", "Windows", "Panes", "Pane Size", "Copy and Paste", "Layout and Options", "Other"];

const ENTRIES: &[Entry] = &[
    entry("Sessions", "new-session -s <name>", "Starts a session with a name", ""),
    entry("Sessions", "attach-session -t <name>", "Returns to a session that is running", ""),
    entry("Sessions", "list-sessions", "Shows every session", ""),
    entry("Sessions", "kill-session -t <name>", "Ends a session and its windows", ""),
    entry("Sessions", "rename-session <new-name>", "Gives the session another name", "$"),
    entry("Sessions", "detach-client", "Leaves the session running in the background", "d"),
    entry("Sessions", "kill-server", "Ends tmux with all sessions", ""),
    entry("Sessions", "list-clients", "Shows the terminals connected to tmux", ""),
    entry("Sessions", "switch-client -t <session>", "Moves this terminal to another session", ""),
    entry("Windows", "new-window -n <name>", "Opens a window with a name", "c"),
    entry("Windows", "rename-window <new-name>", "Gives the window another name", ","),
    entry("Windows", "kill-window", "Closes the window and its panes", "&"),
    entry("Windows", "list-windows", "Shows the windows of the session", "w"),
    entry("Windows", "next-window", "Goes to the next window", "n"),
    entry("Windows", "previous-window", "Goes to the window before", "p"),
    entry("Windows", "last-window", "Goes back to the window used last", "l"),
    entry("Windows", "select-window -t <name-or-number>", "Goes to a certain window", ""),
    entry("Windows", "respawn-window -k -t <window>", "Restarts the program of a window", ""),
    entry("Panes", "split-window -v", "Splits the pane into an upper and a lower one", "\""),
    entry("Panes", "split-window -h", "Splits the pane into a left and a right one", "%"),
    entry("Panes", "select-pane -U", "Goes to the pane above", "Up"),
    entry("Panes", "select-pane -D", "Goes to the pane below", "Down"),
    entry("Panes", "select-pane -L", "Goes to the pane on the left", "Left"),
    entry("Panes", "select-pane -R", "Goes to the pane on the right", "Right"),
    entry("Panes", "display-panes", "Shows the number of each pane for a moment", "q"),
    entry("Panes", "kill-pane", "Closes the pane", "x"),
    entry("Panes", "swap-pane -s <from> -t <to>", "Lets two panes change places", ""),
    entry("Panes", "move-pane -s <from> -t <to>", "Moves a pane next to another one", ""),
    entry("Panes", "break-pane", "Turns the pane into a window of its own", "!"),
    entry("Panes", "join-pane -s <from> -t <to>", "Brings a pane from another window here", ""),
    entry("Panes", "capture-pane -S -", "Copies the whole history of the pane to a buffer", ""),
    entry("Panes", "list-panes", "Shows the panes of the window", ""),
    entry("Panes", "pipe-pane -o 'cat > output.txt'", "Starts or stops writing the pane's output to a file", ""),
    entry("Panes", "respawn-pane -k -t <pane>", "Restarts the program of a pane", ""),
    entry("Pane Size", "resize-pane -Z", "Makes the pane fill the window, or puts it back", "z"),
    entry("Pane Size", "resize-pane -L 10", "Moves the border 10 cells to the left", ""),
    entry("Pane Size", "resize-pane -R 10", "Moves the border 10 cells to the right", ""),
    entry("Pane Size", "resize-pane -U 5", "Moves the border 5 lines up", ""),
    entry("Pane Size", "resize-pane -D 5", "Moves the border 5 lines down", ""),
    entry("Copy and Paste", "copy-mode", "Lets you scroll and select text", "["),
    entry("Copy and Paste", "paste-buffer", "Types the text copied last", "]"),
    entry("Copy and Paste", "save-buffer <file>", "Writes the copied text to a file", ""),
    entry("Copy and Paste", "show-buffer", "Prints the copied text", ""),
    entry("Copy and Paste", "set-buffer <text>", "Puts text into a buffer", ""),
    entry("Copy and Paste", "list-buffers", "Shows everything copied so far", "#"),
    entry("Copy and Paste", "choose-buffer", "Lets you pick a copied text to paste", "="),
    entry("Layout and Options", "select-layout <layout>", "Arranges the panes, for example as tiled or even-vertical", ""),
    entry("Layout and Options", "set-window-option synchronize-panes", "Types into all panes of the window at once, or stops that", ""),
    entry("Layout and Options", "set-option -g <option> <value>", "Changes an option for all sessions", ""),
    entry("Layout and Options", "show-options -g", "Shows the options for all sessions", ""),
    entry("Other", "command-prompt", "Opens the line for typing tmux commands", ":"),
    entry("Other", "list-keys", "Shows every key", "?"),
    entry("Other", "source-file ~/.tmux.conf", "Reads the configuration again", ""),
    entry("Other", "lock-session", "Locks the terminals of the session", ""),
    entry("Other", "clock-mode", "Shows a large clock", "t"),
    entry("Other", "display-message '<text>'", "Shows a text in the status line", ""),
    entry("Other", "list-commands", "Shows every command tmux knows", ""),
    entry("Other", "run-shell '<command>'", "Runs a shell command in the background", ""),
    entry("Other", "if-shell '<test>' '<then>' '<else>'", "Runs one of two tmux commands, depending on a shell command", ""),
    entry("Other", "confirm-before -p '<question>' '<command>'", "Asks before it runs a tmux command", ""),
    entry("Other", "wait-for <channel>", "Waits until another client wakes the channel", ""),
    entry("Other", "refresh-client -S", "Draws the status line again", ""),
];

// ------------------------------------------------------------------ the configuration

#[derive(Debug, Default, PartialEq)]
struct Config {
    prefix: Option<String>,
    /// Keys, whether they need the prefix, and the command they run.
    bound: Vec<(String, bool, Vec<String>)>,
    /// Keys after the prefix that no longer do what tmux gave them.
    freed: HashSet<String>,
    all_freed: bool,
    files: Vec<String>,
}

/// The commands of a configuration text as lists of words.
fn commands(text: &str) -> Vec<Vec<String>> {
    let (mut all, mut words, mut word) = (vec![], vec![], None::<String>);
    let mut chars = text.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\\') | (Some('"'), '\\') => match chars.next() {
                Some('\n') | None => {}
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                }
                Some(next) => word.get_or_insert_default().push(next),
            },
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                word.get_or_insert_default();
                quote = Some(c);
            }
            (None, '#') if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            (None, '\n' | ';') => {
                words.extend(word.take());
                if !words.is_empty() {
                    all.push(std::mem::take(&mut words));
                }
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    if !words.is_empty() {
        all.push(words);
    }
    all
}

/// The letters of the flags in front, the values of those that take one, and the other words.
fn split<'a>(words: &'a [String], with_value: &str) -> (String, Vec<(char, &'a str)>, &'a [String]) {
    let (mut flags, mut values, mut at) = (String::new(), vec![], 0);
    while let Some(word) = words.get(at).filter(|w| w.len() > 1 && w.starts_with('-')) {
        at += 1;
        for (place, letter) in word.char_indices().skip(1) {
            flags.push(letter);
            if with_value.contains(letter) {
                let rest = &word[place + letter.len_utf8()..];
                let next = if rest.is_empty() { words.get(at).map_or("", String::as_str) } else { rest };
                at += usize::from(rest.is_empty());
                values.push((letter, next));
                break;
            }
        }
    }
    (flags, values, words.get(at.min(words.len())..).unwrap_or_default())
}

impl Config {
    /// Adds a configuration text and returns the files it asks to read as well.
    fn read(&mut self, text: &str) -> Vec<String> {
        let mut more = vec![];
        for command in commands(text) {
            let Some((name, words)) = command.split_first() else { continue };
            match name.as_str() {
                "set" | "set-option" => {
                    let (flags, _, rest) = split(words, "t");
                    if let ([option, value, ..], false) = (rest, flags.contains('u')) {
                        if option == "prefix" && !value.is_empty() {
                            self.prefix = Some(value.clone());
                        }
                    }
                }
                "source" | "source-file" => more.extend(split(words, "t").2.iter().cloned()),
                "bind" | "bind-key" | "unbind" | "unbind-key" => {
                    let (flags, values, rest) = split(words, "TN");
                    let table = values.iter().find(|(letter, _)| *letter == 'T').map(|(_, value)| *value);
                    let prefixed = match table {
                        Some("prefix") => true,
                        Some("root") => false,
                        Some(_) => continue,
                        None => !flags.contains('n'),
                    };
                    let removes = name.starts_with("unbind");
                    if removes && flags.contains('a') {
                        self.bound.retain(|(_, p, _)| *p != prefixed);
                        self.all_freed |= prefixed;
                        continue;
                    }
                    let Some((key, runs)) = rest.split_first() else { continue };
                    self.bound.retain(|(k, p, _)| k != key || *p != prefixed);
                    if prefixed {
                        self.freed.insert(key.clone());
                    }
                    if !removes && !runs.is_empty() {
                        self.bound.push((key.clone(), prefixed, runs.to_vec()));
                    }
                }
                _ => {}
            }
        }
        more
    }

    fn load() -> Self {
        let home = places::home();
        let folder = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|f| f.is_absolute());
        let mut waiting = vec![home.join(".tmux.conf")];
        waiting.extend(folder.map(|f| f.join("tmux").join("tmux.conf")));
        waiting.push(home.join(".config").join("tmux").join("tmux.conf"));
        waiting.reverse();
        let (mut config, mut seen) = (Self::default(), HashSet::new());
        while let Some(path) = waiting.pop() {
            if seen.len() >= 32 || !seen.insert(path.clone()) {
                continue;
            }
            let Some(text) = small_text(&path) else { continue };
            config.files.push(path.display().to_string());
            // Files with patterns or variables other than the home folder are left out.
            let more = config.read(&text).into_iter().map(|name| name.replace("$HOME", "~").replace("${HOME}", "~"));
            let mut more: Vec<PathBuf> = more.map(|name| places::expand(&name)).filter(|p| p.is_absolute()).collect();
            more.reverse();
            waiting.extend(more);
        }
        config
    }

    /// Every way to run the command with keys.
    fn keys(&self, entry: &Entry, prefix: &str) -> Vec<String> {
        let shown = |key: &str, prefixed: bool| if prefixed { format!("{prefix} then {}", pretty(key)) } else { pretty(key) };
        let mut keys = vec![];
        if !entry.key.is_empty() && !self.all_freed && !self.freed.contains(entry.key) {
            keys.push(shown(entry.key, true));
        }
        let wanted: Vec<String> = entry.usage.split_whitespace().map(str::to_owned).collect();
        keys.extend(self.bound.iter().filter(|(_, _, runs)| does(runs, &wanted)).map(|(key, prefixed, _)| shown(key, *prefixed)));
        keys.dedup();
        keys.truncate(4);
        keys
    }
}

fn small_text(path: &Path) -> Option<String> {
    let size = path.metadata().ok().filter(|m| m.is_file())?.len();
    let bytes = if size <= 512 * 1024 { std::fs::read(path).ok()? } else { return None };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The full name of a tmux command; the short ones are common in configurations.
fn full_name(name: &str) -> &str {
    match name {
        "splitw" => "split-window",
        "neww" => "new-window",
        "selectp" => "select-pane",
        "selectw" => "select-window",
        "killp" => "kill-pane",
        "killw" => "kill-window",
        "resizep" => "resize-pane",
        "next" => "next-window",
        "prev" => "previous-window",
        "last" => "last-window",
        "detach" => "detach-client",
        "breakp" => "break-pane",
        "pasteb" => "paste-buffer",
        "lsw" => "list-windows",
        "ls" => "list-sessions",
        "displayp" => "display-panes",
        "source" => "source-file",
        "setw" => "set-window-option",
        "refresh" => "refresh-client",
        name => name,
    }
}

/// Whether a key's command is the one of the cheat sheet: the same name and the same switches
/// that change its meaning.
fn does(runs: &[String], wanted: &[String]) -> bool {
    let name = |words: &[String]| words.first().map(|n| full_name(n).to_owned());
    if name(runs) != name(wanted) {
        return false;
    }
    let letters = |words: &[String]| -> HashSet<char> {
        let flags = words.iter().skip(1).filter(|w| w.starts_with('-') && !w.contains(char::is_whitespace));
        flags.flat_map(|w| w.chars().skip(1)).filter(|c| "hUDLRZ".contains(*c)).collect()
    };
    let named = |words: &[String]| words.iter().any(|w| w == "synchronize-panes");
    let general = wanted.iter().any(|w| w == "<option>");
    let special = name(wanted).is_some_and(|n| n == "set-window-option") && !named(runs);
    letters(runs) == letters(wanted) && !general && !special
}

/// A tmux key such as `C-b` or `M-Left` in words.
fn pretty(key: &str) -> String {
    let (mut rest, mut parts) = (key, vec![]);
    loop {
        let found = [("C-", "Ctrl"), ("M-", "Alt"), ("S-", "Shift"), ("^", "Ctrl")]
            .into_iter()
            .find_map(|(short, name)| rest.strip_prefix(short).filter(|r| !r.is_empty()).map(|r| (name, r)));
        let Some((name, after)) = found else { break };
        parts.push(name.to_owned());
        rest = after;
    }
    parts.push(match rest {
        "Up" => "↑".into(),
        "Down" => "↓".into(),
        "Left" => "←".into(),
        "Right" => "→".into(),
        "DC" => "Delete".into(),
        "IC" => "Insert".into(),
        "BSpace" => "Backspace".into(),
        "PPage" => "Page Up".into(),
        "NPage" => "Page Down".into(),
        letter if !parts.is_empty() && letter.chars().count() == 1 => letter.to_uppercase(),
        other => ui::clean_line(other, 40),
    });
    parts.join("+")
}

// ------------------------------------------------------------------ screens

fn title(entry: &Entry) -> String {
    format!("tmux {}", entry.usage)
}

fn icon(group: &str) -> &'static str {
    match group {
        "Sessions" => "Terminal",
        "Windows" => "Square",
        "Panes" | "Pane Size" => "Minus",
        "Copy and Paste" => "Clipboard",
        "Layout and Options" => "Gear",
        _ => "Code",
    }
}

async fn list(payload: &Value, state: &mut Value, query: &str, group: &str) -> CoreResult {
    let config = kit::blocking(Config::load).await?;
    let typed = ui::clean_line(ui::text(&payload["preferences"], "prefix"), 40);
    let (prefix, origin) = match (&config.prefix, typed.is_empty()) {
        (_, false) => (pretty(&typed), "from the extension settings"),
        (Some(prefix), _) => (pretty(prefix), "from your tmux configuration"),
        (None, _) => (pretty("C-b"), "tmux's own"),
    };
    let mut view = View::default();
    let groups = [("", "All Commands")].into_iter().chain(GROUPS.into_iter().map(|g| (g, g)));
    let dropdown = view.dropdown("Group", group, "group", groups);
    let settings = view.action("Set Another Prefix", "settings", Value::Null);
    let mut sections = vec![];
    for name in GROUPS.into_iter().filter(|name| group.is_empty() || group == *name) {
        let mut rows = vec![];
        for (index, entry) in ENTRIES.iter().enumerate().filter(|(_, e)| e.group == name) {
            let keys = config.keys(entry, &prefix);
            let command = title(entry);
            if !kit::matches(query, &format!("{command} {} {name} {}", entry.about, keys.join(" "))) {
                continue;
            }
            let actions = vec![
                view.action("Show Details", "details", json!({"index": index, "keys": keys, "prefix": prefix, "files": config.files})),
                view.action("Paste to Terminal", "paste", command.as_str()),
                view.action("Copy Command", "copy", command.as_str()),
                settings.clone(),
            ];
            rows.push(kit::row(&format!("c{index}"), &command, entry.about, icon(name), &[&keys.join(" or ")], actions));
        }
        if !rows.is_empty() {
            sections.push(ui::section(name, rows));
        }
    }
    if sections.is_empty() {
        sections.push(kit::nothing("Nothing found", "Try another word, or another group.", &[settings]));
    }
    let mut root = kit::list(&format!("Search tmux commands. The prefix is {prefix}, {origin}."), sections);
    kit::set(&mut root, "searchBarAccessory", dropdown);
    let reply = view.finish(state, "Tmux Commands", root);
    if let Some(state) = state.as_object_mut() {
        state.insert("query".into(), json!(query));
        state.insert("group".into(), json!(group));
        state.insert("screen".into(), json!("list"));
    }
    Ok(reply)
}

fn details(data: &Value, state: &mut Value) -> Option<Value> {
    let entry = ENTRIES.get(usize::try_from(data["index"].as_u64()?).ok()?)?;
    let lines = |key: &str| data[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
    let command = title(entry);
    let mut view = View::default();
    let actions = [view.action("Paste to Terminal", "paste", command.as_str()), view.action("Copy Command", "copy", command.as_str())];
    let root = kit::detail(&format!("{}\n\n{}.", kit::fence(&command), entry.about), &actions);
    let keys = lines("keys");
    let facts = [
        ("Group", entry.group.to_owned()),
        ("Keys", if keys.is_empty() { "None".into() } else { keys.join(" or ") }),
        ("Prefix", ui::text(data, "prefix").to_owned()),
        ("Configuration", lines("files").join(", ")),
    ];
    let mut root = kit::with_facts(root, &facts);
    kit::back(&mut view, &mut root);
    let reply = view.finish(state, "Tmux Command", root);
    if let Some(state) = state.as_object_mut() {
        state.insert("screen".into(), json!("details"));
    }
    Some(reply)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (query, group) = (ui::text(state, "query").to_owned(), ui::text(state, "group").to_owned());
    match op {
        "extension:run-command" => {
            *state = json!({});
            list(payload, state, "", "").await
        }
        "extension:search-text-changed" if state["screen"] == "list" => {
            list(payload, state, &ui::bounded(ui::text(payload, "searchText"), 300), &group).await
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, text, "Command copied").await,
                "paste" => {
                    kit::effect(ctx, "host.clipboard.pasteText", json!({"text": text})).await?;
                    Ok(sdk::unchanged())
                }
                "settings" => kit::open_settings(ctx).await,
                "details" => Ok(details(&data, state).unwrap_or_else(sdk::unchanged)),
                "group" => {
                    let chosen = ui::text(&payload["formValues"], "value");
                    let group = GROUPS.into_iter().find(|g| *g == chosen).unwrap_or_default();
                    list(payload, state, &query, group).await
                }
                "back" => list(payload, state, "", &group).await,
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(config: &Config, usage: &str) -> Vec<String> {
        config.keys(ENTRIES.iter().find(|e| e.usage == usage).unwrap(), "P")
    }

    #[test]
    fn words_are_split_like_tmux_does() {
        let text = "# note\nset -g prefix C-a # why\nbind '\"' splitw -v; bind \\; last\\\n -x\n\nbind \"\\\"\" 'два слова'\n";
        let found = commands(text);
        assert_eq!(found[0], ["set", "-g", "prefix", "C-a"]);
        assert_eq!(found[1], ["bind", "\"", "splitw", "-v"]);
        assert_eq!(found[2], ["bind", ";", "last", "-x"]);
        assert_eq!(found[3], ["bind", "\"", "два слова"]);
        assert!(commands("").is_empty() && commands("'open").len() == 1);
    }

    #[test]
    fn the_configuration_changes_the_keys() {
        let mut config = Config::default();
        assert_eq!(keys(&config, "split-window -h"), ["P then %"]);
        assert_eq!(keys(&config, "kill-server"), Vec::<String>::new());
        let more = config.read(
            "set-option -g prefix 'C-Space'\nset -gu prefix\nunbind %\nbind | split-window -h -c \"#{pane_current_path}\"\nbind -n M-Left select-pane -L\n\
             bind - splitw\nbind -r -N 'Bigger' H resizep -L 5\nbind -T copy-mode-vi v send -X begin\nbind d kill-server\nsource-file ~/more.conf\nbind",
        );
        assert_eq!((config.prefix.as_deref(), more), (Some("C-Space"), vec!["~/more.conf".to_owned()]));
        assert_eq!(keys(&config, "split-window -h"), ["P then |"]);
        assert_eq!(keys(&config, "split-window -v"), ["P then \"", "P then -"]);
        assert_eq!(keys(&config, "select-pane -L"), ["P then ←", "Alt+←"]);
        assert_eq!(keys(&config, "resize-pane -L 10"), ["P then H"]);
        assert_eq!(keys(&config, "kill-server"), ["P then d"]);
        assert!(keys(&config, "detach-client").is_empty());
        config.read("unbind -a");
        assert!(keys(&config, "next-window").is_empty() && keys(&config, "kill-server").is_empty());
        assert_eq!(keys(&config, "select-pane -L"), ["Alt+←"]);
    }

    #[test]
    fn keys_are_written_in_words() {
        for (raw, text) in [("C-b", "Ctrl+B"), ("^a", "Ctrl+A"), ("M-S-Up", "Alt+Shift+↑"), ("D", "D"), ("C-", "C-"), ("`", "`"), ("ё", "ё"), ("", "")] {
            assert_eq!(pretty(raw), text);
        }
    }

    #[test]
    fn every_entry_has_a_known_group_and_its_own_command() {
        let names: HashSet<&str> = ENTRIES.iter().map(|e| e.usage).collect();
        assert_eq!(names.len(), ENTRIES.len());
        assert!(ENTRIES.iter().all(|e| GROUPS.contains(&e.group) && !e.about.is_empty()));
    }
}
