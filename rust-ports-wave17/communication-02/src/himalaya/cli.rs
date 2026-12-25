//! Starts the `himalaya` program and reads what it prints. Version 2 renamed options and changed its
//! JSON, so both depend on the installed version.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, process::Stdio, time::Duration};
use tezbar_port_kit::ui;
use tokio::{io::{AsyncRead, AsyncReadExt}, process::Command};

const SITE: &str = "https://github.com/pimalaya/himalaya#installation";
/// A message with large attachments would fill the memory.
const OUTPUT: u64 = 8 * 1024 * 1024;
const PER_FOLDER: &str = "100";

pub struct Himalaya {
    program: PathBuf,
    major: u32,
    pub account: String,
}

/// `major` in `himalaya v1.1.0 +imap ...`. Without a number it is the old one.
fn major(output: &str) -> u32 {
    let low = output.to_lowercase();
    let after = low.split_once("himalaya ").map_or("", |(_, after)| after.trim_start().trim_start_matches('v'));
    after.split_once('.').and_then(|(number, _)| number.parse().ok()).unwrap_or(1)
}

/// The reason in the program's error report, without the place in its source code.
fn reason(raw: &str) -> String {
    let lines = raw.lines().map(str::trim).take_while(|line| !["Location:", "Note:", "Backtrace", "Usage:"].iter().any(|end| line.starts_with(end)));
    let words: Vec<&str> = lines.filter(|line| !line.is_empty() && *line != "Error:").collect();
    ui::clean_line(&words.join(" "), 400)
}

fn problem(raw: &str) -> Fault {
    let message = reason(raw);
    let low = message.to_lowercase();
    let settings = low.contains("account") || low.contains("config");
    Fault { settings, ..Fault::titled("Himalaya Reported a Problem", if message.is_empty() { "It gave no reason.".into() } else { message }) }
}

/// The value of an option in one piece: it may start with a dash.
fn option(name: &str, value: &str) -> String {
    format!("--{name}={value}")
}

fn usual_places() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    let home = |rest: &str| dirs::home_dir().map(|home| home.join(rest));
    if cfg!(windows) {
        folders.extend([home(".cargo/bin"), home("scoop/shims"), dirs::data_local_dir().map(|data| data.join("Microsoft/WinGet/Links"))].into_iter().flatten());
    } else {
        // A program started from the Dock does not get the PATH of the shell.
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        folders.extend([home(".cargo/bin"), home(".local/bin"), home(".nix-profile/bin")].into_iter().flatten());
    }
    folders
}

/// The program from the settings: a full path, a path in the home folder, or a name to look up.
fn find(given: &str) -> Option<PathBuf> {
    let given = given.trim().trim_matches('"');
    let given = if given.is_empty() { "himalaya" } else { given };
    let runnable = |path: PathBuf| {
        // Script files on Windows would read special characters in the arguments as commands.
        let script = cfg!(windows) && path.extension().is_some_and(|end| !end.eq_ignore_ascii_case("exe"));
        (path.is_absolute() && !script && path.is_file()).then_some(path)
    };
    if given.contains(['/', '\\']) {
        return runnable(match given.strip_prefix("~/").or_else(|| given.strip_prefix("~\\")) {
            Some(rest) => dirs::home_dir()?.join(rest),
            None => given.into(),
        });
    }
    if cfg!(feature = "fixture-network") {
        return runnable(tezbar_port_kit::tool::system(given));
    }
    let name = if cfg!(windows) && Path::new(given).extension().is_none() { format!("{given}.exe") } else { given.to_owned() };
    usual_places().into_iter().find_map(|folder| runnable(folder.join(&name)))
}

async fn all(pipe: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut bytes = vec![];
    if let Some(pipe) = pipe {
        // What was read before a failure is still worth a look.
        let _ = pipe.take(OUTPUT + 1).read_to_end(&mut bytes).await;
    }
    bytes
}

async fn start(program: &Path, args: &[String], time: Duration) -> Result<String, Fault> {
    let mut command = Command::new(program);
    command.args(args).env("NO_COLOR", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| Fault::setup("Himalaya Did Not Start", "The program could not be started. Check its path in the extension settings."))?;
    let (output, errors) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let (output, errors) = tokio::join!(all(output), all(errors));
        if output.len() as u64 > OUTPUT {
            return Err(Fault::titled("Too Much Data", "This is larger than the extension can show. Open it in your mail program."));
        }
        let output = String::from_utf8_lossy(&output).into_owned();
        if child.wait().await.is_ok_and(|status| status.success()) {
            return Ok(output);
        }
        let errors = String::from_utf8_lossy(&errors);
        Err(problem(if errors.trim().is_empty() { &output } else { &errors }))
    };
    match tokio::time::timeout(time, work).await {
        Ok(result) => result,
        Err(_) => Err(Fault { unsure: true, ..Fault::titled("Himalaya Did Not Answer", "The mail server or the program took too long. Try again later.") }),
    }
}

fn parse(output: &str) -> Result<Value, Fault> {
    serde_json::from_str(output.trim()).map_err(|_| Fault::titled("Unreadable Answer", "Himalaya printed something else than expected. Its version may not fit this extension."))
}

impl Himalaya {
    pub async fn new(preferences: &Value) -> Result<Self, Fault> {
        let account = text(preferences, "defaultAccount").trim().to_owned();
        if account.is_empty() {
            return Err(Fault::setup("Choose an Account", "Enter the name of an account from your Himalaya configuration in the extension settings."));
        }
        let given = text(preferences, "binaryPath").to_owned();
        let program = tokio::task::spawn_blocking(move || find(&given)).await.ok().flatten();
        let missing = || Fault::setup("Himalaya Not Found", "Install the Himalaya command line program, or enter its full path in the extension settings.").link("Install Himalaya", SITE);
        let program = program.ok_or_else(missing)?;
        // A program that cannot tell its version is treated as the old one.
        let version = start(&program, &["--version".into()], Duration::from_secs(10)).await.unwrap_or_default();
        Ok(Self { program, major: major(&version), account })
    }

    /// `command` and its options, then the values without a name after a `--`.
    async fn run(&self, command: &[&str], options: Vec<String>, values: &[&str], time: Duration) -> Result<String, Fault> {
        let mut args: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        args.push(option("account", &self.account));
        args.extend(options);
        if !values.is_empty() {
            args.push("--".into());
            args.extend(values.iter().map(|value| (*value).to_owned()));
        }
        start(&self.program, &args, time).await
    }

    fn json(&self) -> String {
        if self.major >= 2 { "--json".into() } else { option("output", "json") }
    }

    pub async fn folders(&self, time: Duration) -> Result<Vec<Value>, Fault> {
        let command = if self.major >= 2 { ["mailbox", "list"] } else { ["folder", "list"] };
        Ok(folders(&parse(&self.run(&command, vec![self.json()], &[], time).await?)?))
    }

    pub async fn envelopes(&self, folder: &str, time: Duration) -> Result<Vec<Value>, Fault> {
        let mut options = vec![self.json(), option("page-size", PER_FOLDER)];
        if self.major >= 2 {
            options.push("--has-attachment".into());
        }
        options.push(option(if self.major >= 2 { "mailbox" } else { "folder" }, folder));
        Ok(envelopes(&parse(&self.run(&["envelope", "list"], options, &[], time).await?)?, folder))
    }

    /// The text and the HTML of a message.
    pub async fn read(&self, id: &str, folder: &str, time: Duration) -> Result<(String, String), Fault> {
        if self.major < 2 {
            let options = vec!["--no-headers".into(), option("folder", folder)];
            return Ok((self.run(&["message", "read"], options, &[id], time).await?, String::new()));
        }
        let output = self.run(&["message", "read"], vec![self.json(), option("mailbox", folder)], &[id], time).await?;
        Ok(contents(&parse(&output)?))
    }

    pub async fn delete(&self, id: &str, folder: &str, time: Duration) -> Result<(), Fault> {
        // Without a folder the program would take the message with this id from the inbox.
        let source = option(if self.major >= 2 { "mailbox" } else { "folder" }, folder);
        self.run(&["message", "delete"], vec![self.json(), source], &[id], time).await.map(|_| ())
    }

    pub async fn relocate(&self, id: &str, from: &str, to: &str, time: Duration) -> Result<(), Fault> {
        let done = if self.major >= 2 {
            self.run(&["message", "move"], vec![self.json(), option("from", from), option("to", to)], &[id], time).await
        } else {
            self.run(&["message", "move"], vec![self.json(), option("folder", from)], &[to, id], time).await
        };
        done.map(|_| ())
    }
}

/// Seconds since 1970 of `2026-04-04 18:51+00:00` (version 1) or an RFC 3339 time (version 2).
fn seconds(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let at = chrono::DateTime::parse_from_rfc3339(raw).or_else(|_| chrono::DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M%z"));
    at.ok().map(|at| at.timestamp())
}

/// Name and address of the first person. Version 1 has one person, version 2 a list.
fn person(raw: &Value) -> Value {
    let raw = raw.as_array().map_or(raw, |list| list.first().unwrap_or(&Value::Null));
    let address = raw["addr"].as_str().or(raw["email"].as_str()).unwrap_or_default();
    json!(ui::clean_line(raw["name"].as_str().filter(|name| !name.trim().is_empty()).unwrap_or(address), 300))
}

fn envelopes(answer: &Value, folder: &str) -> Vec<Value> {
    let list = if answer.is_array() { answer } else { &answer["envelopes"] };
    let envelope = |raw: &Value| {
        let id = kit::id(&raw["id"]);
        let flags = kit::array(&raw["flags"]).iter().filter_map(|flag| flag.as_str().or(flag["iana"].as_str()).or(flag["raw"].as_str()));
        let flags: Vec<String> = flags.map(|flag| flag.trim_start_matches(['\\', '$']).to_lowercase()).filter(|flag| ["seen", "answered", "flagged", "draft"].contains(&flag.as_str())).collect();
        (!id.is_empty()).then(|| {
            json!({
                "id": id, "folder": folder, "flags": flags, "subject": ui::clean_line(text(raw, "subject"), 500),
                "from": person(&raw["from"]), "to": person(&raw["to"]), "at": seconds(text(raw, "date")),
                "attachment": raw["has_attachment"] == true || raw["has-attachment"] == true,
            })
        })
    };
    kit::array(list).iter().filter_map(envelope).collect()
}

fn folders(answer: &Value) -> Vec<Value> {
    let list = if answer.is_array() { answer } else { &answer["mailboxes"] };
    let folder = |raw: &Value| {
        let name = text(raw, "name");
        let role = raw["desc"].as_str().or(raw["role"].as_str()).unwrap_or_default();
        // The name goes back to the program as it is.
        (!name.is_empty() && name.len() <= 500 && !name.contains(char::is_control)).then(|| json!({"name": name, "about": ui::clean_line(role, 200)}))
    };
    kit::array(list).iter().filter_map(folder).take(super::MOST_FOLDERS).collect()
}

/// In version 2 `text_body` and `html_body` are the numbers of parts.
fn contents(message: &Value) -> (String, String) {
    let joined = |list: &str, kind: &str| {
        let part = |number: &Value| message["parts"].get(usize::try_from(number.as_u64()?).ok()?)?["body"][kind].as_str();
        kit::array(&message[list]).iter().filter_map(part).collect::<Vec<_>>().join("\n\n")
    };
    let words = joined("text_body", "Text");
    if words.trim().is_empty() { (String::new(), joined("html_body", "Html")) } else { (words, String::new()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_errors_are_understood() {
        for (output, expected) in [("himalaya v1.1.0 +imap", 1), ("Himalaya 2.0.0-beta", 2), ("himalaya", 1), ("", 1), ("himalaya vx.y", 1)] {
            assert_eq!(major(output), expected, "{output}");
        }
        let raw = "Error: \n   0: cannot find account work\n   1: no such table\n\nLocation:\n   /build/src/x.rs:1\n\nNote: Run with --debug";
        assert_eq!(reason(raw), "0: cannot find account work 1: no such table");
        assert!(problem(raw).settings && !problem("timeout").settings);
        assert_eq!(problem("").message, "It gave no reason.");
    }

    #[test]
    fn both_versions_give_the_same_envelopes() {
        let old = json!([{"id": "7", "flags": ["Seen", "Recent"], "subject": "Hi", "from": {"name": null, "addr": "a@b.example"}, "to": {"name": "Me", "addr": "m@b.example"}, "date": "2026-06-10 12:00+00:00", "has_attachment": true}]);
        let new = json!({"envelopes": [{"id": "7", "flags": [{"raw": "\\Seen", "iana": "seen"}, {"raw": "x"}], "subject": "Hi", "from": [{"email": "a@b.example"}], "to": [{"name": "Me"}], "date": "2026-06-10T14:00:00+02:00", "has-attachment": true}]});
        let (old, new) = (envelopes(&old, "INBOX"), envelopes(&new, "INBOX"));
        assert_eq!(old, new);
        assert_eq!((&old[0]["from"], &old[0]["at"], &old[0]["flags"]), (&json!("a@b.example"), &json!(1781092800), &json!(["seen"])));
        assert_eq!(envelopes(&json!([5, {}, {"id": 9, "from": [], "date": "soon"}]), "A").len(), 1);
        assert_eq!(folders(&json!([{"name": "A", "desc": "\\Sent"}, {"name": "a\nb"}, 1])), [json!({"name": "A", "about": "\\Sent"})]);
        assert_eq!(folders(&json!({"mailboxes": [{"name": "Trash", "role": "trash"}]}))[0]["about"], "trash");
    }

    #[test]
    fn message_parts_are_chosen() {
        let parts = json!([{"body": {"Text": "one"}}, {"body": {"Html": "<p>x</p>"}}, {"body": "Multipart"}]);
        assert_eq!(contents(&json!({"text_body": [0, 2, 99, -1], "html_body": [1], "parts": parts})).0, "one");
        assert_eq!(contents(&json!({"text_body": [], "html_body": [1], "parts": parts})).1, "<p>x</p>");
        assert_eq!(contents(&json!([])), (String::new(), String::new()));
    }
}
