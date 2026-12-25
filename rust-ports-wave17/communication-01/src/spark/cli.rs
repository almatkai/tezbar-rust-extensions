//! Starts the `spark` program that comes with Spark Desktop and reads its JSON.
use crate::kit::{self, text, Fault};
use serde_json::Value;
use std::{collections::HashMap, path::{Path, PathBuf}, process::Stdio, time::Duration};
use tezbar_port_kit::{tool, ui};
use tokio::{io::{AsyncRead, AsyncReadExt}, process::Command};

/// The title of what Spark itself refused, such as an address it does not know.
pub const PROBLEM: &str = "Spark Reported a Problem";
const DOWNLOAD: &str = "https://sparkmailapp.com/download";
/// Opens Spark at Settings → AI Agents.
const AGENTS: &str = "com.readdle.spark.utm.email.desktop://sparkmailapp.com/dpl/ai-agents";
const OUTPUT: u64 = 10 * 1024 * 1024;
/// Windows allows about 32,000 characters for a whole command line.
const LINE: usize = if cfg!(windows) { 30_000 } else { 200_000 };

fn missing() -> Fault {
    Fault::setup(
        "Spark CLI Not Found",
        "Open Spark, go to Settings → AI Agents and run “Spark CLI Setup”. If the program is in an unusual place, enter its path in the extension settings.",
    )
    .link("Open Spark Settings", AGENTS)
    .link("Get Spark", DOWNLOAD)
}

fn outdated() -> Fault {
    Fault::titled("Update Spark", "This version of Spark is too old for this extension. Update Spark Desktop, then try again.").link("Get Spark", DOWNLOAD)
}

/// What the program said, as something to act on.
pub fn explain(raw: &str) -> Fault {
    let message = ui::clean_line(raw.trim().trim_start_matches("Error:"), 600);
    let low = message.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| low.contains(part));
    if has(&["took too long to respond"]) {
        return Fault::titled("Spark Did Not Answer", "Spark took too long. Try again in a moment.");
    }
    if has(&["can't access your spark desktop", "cannot connect to spark desktop", "connection to spark desktop failed", "not responding"]) {
        return Fault::titled("Spark Is Not Reachable", "Open Spark, and check that “Spark CLI” is turned on in Settings → AI Agents.").link("Open Spark Settings", AGENTS);
    }
    if has(&["to change access levels, open spark desktop", "does not have triage access", "does not have send access", "access is disabled", "not enabled for cli access"]) {
        return Fault::titled("Not Allowed in Spark", format!("{message} The access level is set in Spark, in Settings → AI Agents.")).link("Open Spark Settings", AGENTS);
    }
    Fault::titled(PROBLEM, if message.is_empty() { "It gave no reason.".into() } else { message })
}

/// Reads what the program printed. `clean` is whether it ended without an error code.
pub fn read(clean: bool, output: &str, errors: &str) -> Result<Value, Fault> {
    let output = output.trim();
    let answer = output.starts_with('{').then(|| serde_json::from_str::<Value>(output).ok()).flatten();
    let Some(answer) = answer else {
        let both = format!("{errors}\n{output}").to_lowercase();
        let unknown = both.contains("unknown option '--json'") || both.contains("unexpected argument '--json'");
        return Err(if unknown || (clean && !output.is_empty()) { outdated() } else { explain(if errors.trim().is_empty() { output } else { errors }) });
    };
    if let Some(message) = answer["error"]["message"].as_str() {
        // An action that worked for some messages only still says what happened to each.
        return if answer["result"].is_object() { Ok(answer["result"].clone()) } else { Err(explain(message)) };
    }
    if clean { Ok(answer) } else { Err(explain(errors)) }
}

/// `%NAME%` as Windows reads it. Unknown names stay.
fn expand(value: &str, known: &HashMap<String, String>) -> String {
    let mut parts = value.split('%');
    let mut out = parts.next().unwrap_or_default().to_owned();
    let mut inside = true;
    let rest: Vec<&str> = parts.collect();
    for (index, part) in rest.iter().enumerate() {
        let closed = index + 1 < rest.len();
        match known.get(&part.to_lowercase()).filter(|_| inside && closed) {
            Some(found) => {
                out += found;
                inside = false;
            }
            None => {
                if inside {
                    out.push('%');
                }
                out += part;
                inside = true;
            }
        }
    }
    out
}

/// The `Path` line in the output of `reg query`.
fn registry_path(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        let rest = line.trim_start();
        let rest = rest.get(..4).filter(|name| name.eq_ignore_ascii_case("path")).and_then(|_| rest.get(4..))?.trim_start();
        let rest = rest.strip_prefix("REG_EXPAND_SZ").or_else(|| rest.strip_prefix("REG_SZ"))?;
        Some(rest.trim())
    })
}

fn first_with(paths: &str, name: &str) -> Option<PathBuf> {
    let folders = paths.split(';').map(|folder| folder.trim().trim_matches('"')).filter(|folder| !folder.is_empty());
    folders.map(|folder| Path::new(folder).join(name)).find(|file| file.is_absolute() && file.is_file())
}

/// Spark's setup on Windows only extends the PATH of the user, which a program started earlier does
/// not see. So the registry is read first.
async fn on_windows() -> Option<PathBuf> {
    let mut query = Command::new("reg.exe");
    query.args(["query", r"HKCU\Environment", "/v", "Path"]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    query.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(5), query.output()).await.ok().and_then(Result::ok);
    let output = output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    let known = std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?.to_lowercase(), value.into_string().ok()?))).collect();
    let own = registry_path(&output).map(|path| expand(path, &known)).unwrap_or_default();
    let process = std::env::var("PATH").unwrap_or_default();
    tokio::task::spawn_blocking(move || first_with(&own, "spark.exe").or_else(|| first_with(&process, "spark.exe"))).await.ok().flatten()
}

async fn program(preferences: &Value) -> Option<PathBuf> {
    let own = text(preferences, "sparkPath").trim();
    let path = if !own.is_empty() {
        PathBuf::from(own)
    } else if cfg!(windows) && !cfg!(feature = "fixture-network") {
        on_windows().await?
    } else {
        tool::system("/usr/local/bin/spark")
    };
    let found = path.is_absolute() && tokio::fs::metadata(&path).await.is_ok_and(|file| file.is_file());
    found.then_some(path)
}

async fn all(pipe: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut bytes = vec![];
    if let Some(pipe) = pipe {
        // What was read before a failure is still worth a look.
        let _ = pipe.take(OUTPUT + 1).read_to_end(&mut bytes).await;
    }
    bytes
}

/// Runs `spark <args> --json`. Values from outside belong into `--name=value`, see `option`.
pub async fn run(preferences: &Value, args: &[String], seconds: u64) -> Result<Value, Fault> {
    let program = program(preferences).await.ok_or_else(missing)?;
    if args.iter().map(String::len).sum::<usize>() > LINE {
        return Err(Fault::titled("Too Long", "This text is too long to hand to Spark. Shorten it, or write it in Spark."));
    }
    let mut command = Command::new(program);
    command.args(args).arg("--json").env("SPARK_CALLER_APP", "tezbar-extension");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| Fault::setup("Spark CLI Did Not Start", "The program could not be started. Check its path in the extension settings."))?;
    let (output, errors) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let (output, errors) = tokio::join!(all(output), all(errors));
        if output.len() as u64 > OUTPUT {
            return Err(Fault::titled("Too Much Data", "Spark sent more data than this extension can show."));
        }
        let clean = child.wait().await.is_ok_and(|status| status.success());
        read(clean, &String::from_utf8_lossy(&output), &String::from_utf8_lossy(&errors))
    };
    match tokio::time::timeout(Duration::from_secs(seconds), work).await {
        Ok(result) => result,
        Err(_) => Err(Fault::titled("Spark Did Not Answer", "Spark took too long. Before you repeat a change, look in Spark whether it happened.")),
    }
}

/// An option with a value. In one piece, because a value may start with a dash.
pub fn option(name: &str, value: &str) -> String {
    format!("--{name}={value}")
}

/// A value without a name in front, such as a search topic. A dash at its start would make it an option.
pub fn plain(value: &str) -> String {
    value.trim().trim_start_matches('-').trim_start().to_owned()
}

/// Spark holds what sends mail or invitations until a countdown ends or the user agrees in Spark.
/// Then the answer has nothing but a message.
pub fn held(answer: &Value) -> Option<String> {
    let only = answer.as_object().is_some_and(|fields| fields.len() == 1);
    answer["message"].as_str().filter(|_| only).map(|message| ui::clean_line(message, 400))
}

/// Whether an action worked for every message or contact.
pub fn outcome(answer: &Value, list: &str) -> Result<(), Fault> {
    let failed: Vec<&Value> = kit::array(&answer[list])
        .iter()
        .filter(|entry| !["done", "sent", "scheduled", "rescheduled", "sent_now"].contains(&text(entry, "status")))
        .collect();
    let Some(first) = failed.first() else {
        return if kit::array(&answer[list]).is_empty() { Err(Fault::titled("Not Done", "Spark did not say what happened. Look in Spark before you try again.")) } else { Ok(()) };
    };
    let reason = ui::clean_line(text(first, "reason"), 400);
    if text(first, "status") == "refused" {
        let message = if reason.is_empty() { "The access level of this account does not allow it.".into() } else { reason };
        return Err(Fault::titled("Not Allowed in Spark", format!("{message} Change it in Spark, in Settings → AI Agents.")));
    }
    Err(Fault::titled("Not Done", if reason.is_empty() { "Spark could not do this.".into() } else { reason }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_and_failures_are_told_apart() {
        assert_eq!(read(true, " {\"a\": 1}\n", "").unwrap()["a"], 1);
        assert_eq!(read(false, r#"{"error":{"message":"x"},"result":{"messages":[]}}"#, "").unwrap(), json!({"messages": []}));
        let title = |clean, output: &str, errors: &str| read(clean, output, errors).unwrap_err().title;
        assert_eq!(title(false, r#"{"error":{"message":"Can't access your Spark Desktop"}}"#, ""), "Spark Is Not Reachable");
        assert_eq!(title(false, "", "Error: Account a@b.example does not have send access"), "Not Allowed in Spark");
        assert_eq!(title(false, "", "error: unknown option '--json'"), "Update Spark");
        assert_eq!(title(true, "Inbox: 3 emails", ""), "Update Spark");
        assert_eq!(title(false, "", ""), "Spark Reported a Problem");
        assert_eq!(title(false, r#"{"error":{"message":"Spark took too long to respond"}}"#, ""), "Spark Did Not Answer");
    }

    #[test]
    fn the_windows_path_is_read() {
        let output = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %Local%\\Spark;C:\\x\r\n\r\n";
        assert_eq!(registry_path(output), Some("%Local%\\Spark;C:\\x"));
        assert_eq!(registry_path("    Путь    REG_SZ    x"), None);
        let known = HashMap::from([("local".to_owned(), "D:\\a".to_owned())]);
        for (value, expected) in [("%LOCAL%\\b;%local%", "D:\\a\\b;D:\\a"), ("100%", "100%"), ("%none%\\x", "%none%\\x"), ("", "")] {
            assert_eq!(expand(value, &known), expected);
        }
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("spark.exe"), "").unwrap();
        let here = folder.path().to_string_lossy().into_owned();
        assert_eq!(first_with(&format!("relative;\"{here}\""), "spark.exe"), Some(folder.path().join("spark.exe")));
        assert_eq!(first_with("; ;", "spark.exe"), None);
    }

    #[test]
    fn values_cannot_become_options() {
        assert_eq!(option("body", "- item"), "--body=- item");
        assert_eq!((plain(" --help me "), plain("—")), ("help me".into(), "—".into()));
    }

    #[test]
    fn outcomes_count_every_message() {
        assert!(outcome(&json!({"messages": [{"id": "1", "status": "done"}]}), "messages").is_ok());
        assert_eq!(outcome(&json!({"messages": [{"status": "done"}, {"status": "failed", "reason": "gone"}]}), "messages").unwrap_err().message, "gone");
        assert_eq!(outcome(&json!({"messages": [{"status": "refused"}]}), "messages").unwrap_err().title, "Not Allowed in Spark");
        assert!(outcome(&json!({}), "messages").is_err());
        assert_eq!(held(&json!({"message": "Waiting"})).as_deref(), Some("Waiting"));
        assert_eq!(held(&json!({"message": "x", "action": "y"})), None);
    }
}
