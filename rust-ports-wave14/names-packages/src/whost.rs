//! WHost: named groups of host mappings that are switched on and off in the Windows hosts file.
//!
//! All mappings live between two marker lines; everything outside them is left as it is, byte
//! for byte. The file is backed up before each change.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::ErrorKind,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::{process::Command, sync::Mutex, time::timeout};

const START: &[u8] = b"# === wHost managed start ===";
const END: &[u8] = b"# === wHost managed end ===";
const STORE: &str = "profiles";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    ip: String,
    hostname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

impl Entry {
    fn line(&self) -> String {
        let comment = self.comment.as_ref().map(|c| format!(" # {c}")).unwrap_or_default();
        format!("{}\t{}{comment}", self.ip, self.hostname)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Profile {
    id: String,
    name: String,
    enabled: bool,
    entries: Vec<Entry>,
}

impl Profile {
    fn text(&self) -> String {
        self.entries.iter().map(Entry::line).collect::<Vec<_>>().join("\n")
    }
}

/// One mapping per line: an address, one or more names and an optional comment.
fn parse(input: &str) -> Result<Vec<Entry>, String> {
    let mut entries = vec![];
    for (index, line) in input.lines().enumerate() {
        let (body, comment) = line.split_once('#').map_or((line, ""), |(body, comment)| (body, comment));
        let mut words = body.split_whitespace();
        let Some(ip) = words.next() else { continue };
        let at = index + 1;
        if ip.parse::<IpAddr>().is_err() {
            return Err(format!("Line {at}: “{}” is not an IP address", ui::clean_line(ip, 60)));
        }
        let names: Vec<&str> = words.collect();
        if names.is_empty() {
            return Err(format!("Line {at}: add a host name after the address"));
        }
        let good = |name: &&str| name.len() <= 253 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        if let Some(bad) = names.iter().find(|name| !good(name)) {
            return Err(format!("Line {at}: “{}” is not a host name", ui::clean_line(bad, 60)));
        }
        let comment = Some(ui::clean_line(comment, 500)).filter(|c| !c.is_empty());
        entries.push(Entry { ip: ip.to_owned(), hostname: names.join(" "), comment });
    }
    if entries.is_empty() {
        return Err("Add at least one line with an IP address and a host name".into());
    }
    Ok(entries)
}

fn block(profiles: &[Profile], newline: &str) -> Vec<u8> {
    let mut lines = vec![String::from_utf8_lossy(START).into_owned()];
    for profile in profiles {
        lines.push(format!("# [wHost] {}", ui::clean_line(&profile.name, 300)));
        let off = if profile.enabled { "" } else { "# " };
        lines.extend(profile.entries.iter().map(|entry| format!("{off}{}", entry.line())));
    }
    lines.push(String::from_utf8_lossy(END).into_owned());
    lines.join(newline).into_bytes()
}

fn places(content: &[u8], marker: &[u8]) -> Vec<usize> {
    content.windows(marker.len()).enumerate().filter(|(_, part)| *part == marker).map(|(at, _)| at).collect()
}

/// The hosts file with a new managed section. Bytes are used because the file may be in any
/// encoding.
fn splice(content: &[u8], profiles: &[Profile]) -> Result<Vec<u8>, String> {
    let newline = if content.contains(&b'\n') && !content.windows(2).any(|w| w == b"\r\n") { "\n" } else { "\r\n" };
    let block = block(profiles, newline);
    let mut out = vec![];
    match (places(content, START).as_slice(), places(content, END).as_slice()) {
        ([], []) => {
            let end = content.iter().rposition(|b| !matches!(b, b'\r' | b'\n')).map_or(0, |at| at + 1);
            out.extend_from_slice(&content[..end]);
            if end > 0 {
                out.extend_from_slice(newline.repeat(2).as_bytes());
            }
            out.extend_from_slice(&block);
            out.extend_from_slice(newline.as_bytes());
        }
        ([start], [end]) if start < end => {
            out.extend_from_slice(&content[..*start]);
            out.extend_from_slice(&block);
            out.extend_from_slice(&content[end + END.len()..]);
        }
        _ => {
            return Err("The wHost section of the hosts file is damaged. Open the file and delete the “wHost managed” lines, then try again.".into());
        }
    }
    Ok(out)
}

#[cfg(not(feature = "fixture-network"))]
fn system(rest: &str) -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|p| p.is_absolute());
    Ok(root.ok_or("Windows did not say where its system folder is")?.join("System32").join(rest))
}

#[cfg(not(feature = "fixture-network"))]
fn hosts_path() -> Result<PathBuf, String> {
    system(r"drivers\etc\hosts")
}

/// Tests only: a file that the test names. The real one is out of reach in these builds.
#[cfg(feature = "fixture-network")]
fn hosts_path() -> Result<PathBuf, String> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_HOSTS").map(PathBuf::from).ok_or_else(|| "No test hosts file".into())
}

fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(not(feature = "fixture-network"))]
async fn flush() -> Result<(), String> {
    let run = command(system("ipconfig.exe")?).arg("/flushdns").status();
    match timeout(Duration::from_secs(15), run).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ => Err("Windows could not empty its DNS cache".into()),
    }
}

/// Tests only: leaves a mark beside the test hosts file, or fails where a folder is in the way.
#[cfg(feature = "fixture-network")]
async fn flush() -> Result<(), String> {
    let mark = hosts_path()?.with_extension("flushed");
    std::fs::write(mark, "yes").map_err(|_| "Windows could not empty its DNS cache".into())
}

/// PowerShell that copies `staged` over `target`, but only if its content is what was approved.
/// Any program of the user could change the staged file while Windows asks for permission.
fn copy_script(staged: &Path, target: &Path, content: &[u8]) -> String {
    // PowerShell ends a string at any of these quotes, unless it is doubled.
    let special = |c: char| matches!(c, '\'' | '\u{2018}'..='\u{201b}');
    let quoted = |path: &Path| -> String {
        path.to_string_lossy().chars().flat_map(|c| std::iter::repeat_n(c, if special(c) { 2 } else { 1 })).collect()
    };
    let digest = format!("{:X}", Sha256::digest(content));
    format!(
        "$ErrorActionPreference='Stop'\n$b=[IO.File]::ReadAllBytes('{}')\n$h=[BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($b)).Replace('-','')\nif($h -cne '{digest}'){{exit 3}}\n[IO.File]::WriteAllBytes('{}',$b)\nexit 0",
        quoted(staged),
        quoted(target),
    )
}

fn encoded(script: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>())
}

/// Runs the script as administrator. Windows shows its own question first.
#[cfg(not(feature = "fixture-network"))]
fn elevated(script: &str) -> Result<Command, String> {
    let shell = system(r"WindowsPowerShell\v1.0\powershell.exe")?;
    let mut run = command(&shell);
    run.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("$ErrorActionPreference='Stop'; $p = Start-Process -FilePath $env:WHOST_SHELL -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand',$env:WHOST_SCRIPT; exit $p.ExitCode")
        .env("WHOST_SHELL", &shell)
        .env("WHOST_SCRIPT", encoded(script));
    Ok(run)
}

/// Tests only: the same script without administrator rights, so a protected file stays as it is.
#[cfg(any(test, feature = "fixture-network"))]
fn unelevated(script: &str) -> Command {
    let mut run = command("powershell.exe");
    run.args(["-NoProfile", "-NonInteractive", "-EncodedCommand"]).arg(encoded(script));
    run
}

#[cfg(feature = "fixture-network")]
fn elevated(script: &str) -> Result<Command, String> {
    Ok(unelevated(script))
}

async fn write_elevated(data: &Path, target: &Path, content: &[u8]) -> Result<(), String> {
    let staged = data.join("hosts.next");
    std::fs::write(&staged, content).map_err(|_| "The new hosts file could not be prepared")?;
    let finished = timeout(Duration::from_secs(150), elevated(&copy_script(&staged, target, content))?.status()).await;
    let _ = std::fs::remove_file(&staged);
    // What counts is the file, not what the helper said.
    if std::fs::read(target).is_ok_and(|now| now == content) {
        return Ok(());
    }
    Err(match finished {
        Err(_) => "Windows did not get permission in time.".into(),
        _ => "The permission was declined, or the hosts file is protected.".into(),
    })
}

/// Puts the profiles into the hosts file. `Ok(false)` means that only the DNS cache is not empty.
async fn apply(data: &Path, profiles: &[Profile]) -> Result<bool, String> {
    let path = hosts_path()?;
    let current = match std::fs::read(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => vec![],
        // An unreadable file must never be replaced by a nearly empty one.
        Err(_) => return Err("The hosts file cannot be read.".into()),
    };
    let next = splice(&current, profiles)?;
    if next == current {
        return Ok(true);
    }
    std::fs::write(data.join("hosts.previous"), &current).map_err(|_| "The hosts file could not be backed up.")?;
    match std::fs::write(&path, &next) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::PermissionDenied => write_elevated(data, &path, &next).await?,
        Err(error) => return Err(format!("The hosts file could not be written: {error}")),
    }
    Ok(flush().await.is_ok())
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<Profile>, Fault> {
    let unreadable = "The saved profiles on this computer cannot be read.";
    let mut store = sdk::read_store(ctx, STORE).await.map_err(|_| unreadable)?;
    match store["profiles"].take() {
        Value::Null => Ok(vec![]),
        saved => serde_json::from_value(saved).map_err(|_| unreadable.into()),
    }
}

async fn save(ctx: &ExtensionContext, profiles: &[Profile]) -> Result<(), Fault> {
    let profiles = json!(profiles);
    let saved = sdk::update_store(ctx, STORE, move |store| {
        store["profiles"] = profiles;
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| Fault::titled("Not Saved", "The profiles could not be saved on this computer."))
}

/// Saves the profiles and then writes the hosts file. If that fails, the profiles go back, so
/// that the list never shows something that is not in effect. Answers with a note, if any.
async fn commit(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Profile>) -> Result<(), Fault> + Send) -> Result<&'static str, Fault> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());
    let _guard = ONE_AT_A_TIME.lock().await;
    let previous = load(ctx).await?;
    let mut next = previous.clone();
    edit(&mut next)?;
    save(ctx, &next).await?;
    match apply(&ctx.paths.data_dir, &next).await {
        Ok(true) => Ok(""),
        Ok(false) => Ok(" The DNS cache was not emptied."),
        Err(reason) => {
            save(ctx, &previous).await.map_err(|_| {
                let message = format!("{reason} The profiles show a change that is not in the hosts file. Save the profile again.");
                Fault::titled("Profile and Hosts File Differ", message)
            })?;
            Err(Fault::titled("Hosts File Not Changed", format!("{reason} Your profiles stay as they were.")))
        }
    }
}

fn find<'a>(profiles: &'a mut [Profile], id: &str) -> Result<&'a mut Profile, Fault> {
    profiles.iter_mut().find(|p| p.id == id).ok_or_else(|| "That profile no longer exists".into())
}

fn preview(profile: &Profile) -> String {
    let mut out = format!(
        "# {}\n\n{} mappings, {}\n\n| IP | Host Name | Comment |\n|---|---|---|\n",
        ui::escape_markdown(&profile.name),
        profile.entries.len(),
        if profile.enabled { "enabled" } else { "disabled" },
    );
    for entry in profile.entries.iter().take(300) {
        let cells = [&entry.ip, &entry.hostname, entry.comment.as_ref().unwrap_or(&String::new())].map(|c| ui::escape_markdown(c));
        out.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    out
}

struct Whost;

fn general(view: &mut View) -> Vec<String> {
    vec![
        view.action("New Profile", "push", json!({"kind": "edit"})),
        view.action("Flush DNS", "flush", Value::Null),
        view.action("Open Hosts File", "file", Value::Null),
    ]
}

impl App for Whost {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "list" {
            screen["profiles"] = json!(load(ctx).await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "edit" {
            let id = text(screen, "id");
            let save = view.submit("Save", "save", id);
            let hint = "One mapping per line: IP address, host name, and an optional comment after #.";
            let children = vec![
                kit::field("TextField", "name", "Profile Name", screen, text(screen, "name"), json!({"placeholder": "Development"})),
                kit::field("TextArea", "entries", "Host Mappings", screen, text(screen, "entries"), json!({"placeholder": "127.0.0.1 api.local # local API"})),
                kit::describe("", hint),
            ];
            return Page::new(if id.is_empty() { "New Profile" } else { "Edit Profile" }, kit::form(children, vec![save]));
        }
        let profiles: Vec<Profile> = Vec::deserialize(&screen["profiles"]).unwrap_or_default();
        let mut rows: Vec<Value> = profiles.iter().map(|profile| row(profile, view)).collect();
        if rows.is_empty() {
            let ids = general(view);
            rows.push(ui::empty("List.EmptyView", "No Profiles Yet", "Create a profile to manage the Windows hosts file.", &ids));
        }
        let props = json!({"searchBarPlaceholder": "Search profiles", "isShowingDetail": !profiles.is_empty()});
        Page::new("WHost", ui::node("List", props, rows))
    }

    async fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> Result<After, Fault> {
        let id = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "toggle" => {
                let wanted = data["on"] == true;
                let mut name = String::new();
                let note = commit(ctx, |profiles| {
                    let profile = find(profiles, text(&data, "id"))?;
                    profile.enabled = wanted;
                    name.clone_from(&profile.name);
                    Ok(())
                })
                .await?;
                self.load(ctx, payload, screen).await?;
                Ok(After::Said(if wanted { "Enabled" } else { "Disabled" }.into(), format!("{name}.{note}")))
            }
            "save" => {
                kit::typed(screen, payload);
                let name = ui::clean_line(text(&payload["formValues"], "name"), 100);
                if name.is_empty() {
                    return Err(kit::invalid(screen, "name", "Enter a profile name"));
                }
                let entries = parse(text(&payload["formValues"], "entries")).map_err(|m| kit::invalid(screen, "entries", m))?;
                let shown = name.clone();
                let new = id.is_empty();
                let note = commit(ctx, move |profiles| {
                    if new {
                        let mut random = [0; 12];
                        getrandom::fill(&mut random).map_err(|_| "Windows gave no random number")?;
                        let id = random.map(|b| format!("{b:02x}")).concat();
                        profiles.push(Profile { id, name, enabled: true, entries });
                    } else {
                        let profile = find(profiles, &id)?;
                        (profile.name, profile.entries) = (name, entries);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Done(if new { "Profile Created" } else { "Profile Updated" }.into(), format!("{shown}.{note}")))
            }
            "delete" => {
                let name = load(ctx).await?.into_iter().find(|p| p.id == id).ok_or("That profile no longer exists")?.name;
                let question = "Its mappings are removed from the hosts file. This cannot be undone.";
                if !kit::confirm(ctx, &format!("Delete the profile “{name}”?"), question, "Delete").await? {
                    return Ok(After::Stay);
                }
                let note = commit(ctx, |profiles| {
                    profiles.retain(|p| p.id != id);
                    Ok(())
                })
                .await?;
                self.load(ctx, payload, screen).await?;
                Ok(After::Said("Deleted".into(), format!("{name}.{note}")))
            }
            "flush" => {
                flush().await?;
                Ok(After::Reply(ui::hud("The DNS cache is empty")))
            }
            "file" => {
                let path = hosts_path()?;
                // The file has no extension, so Windows would ask which program to use.
                let ask = json!({"path": path.to_string_lossy(), "appPath": "notepad.exe"});
                ui::checked(ctx.host("host.shell.openWithApp", ask).await?, "Tezbar could not open the hosts file")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn row(profile: &Profile, view: &mut View) -> Value {
    let snippet = profile.text();
    let toggle = if profile.enabled { "Disable Profile" } else { "Enable Profile" };
    let edit = json!({"kind": "edit", "id": profile.id, "name": profile.name, "entries": snippet});
    let mut actions = vec![
        view.action(toggle, "toggle", json!({"id": profile.id, "on": !profile.enabled})),
        view.action("Edit Profile", "push", edit),
        kit::copy(view, "Copy Hosts Snippet", &snippet, "Copied the mappings"),
        kit::danger(view, "Delete Profile", "delete", json!(profile.id)),
    ];
    actions.extend(general(view));
    let mut row = Row {
        id: &profile.id,
        title: &profile.name,
        icon: if profile.enabled { kit::icon("CheckCircle", "green") } else { kit::icon("Circle", "grey") },
        accessories: vec![
            kit::note(if profile.enabled { "Enabled" } else { "Disabled" }),
            kit::note(profile.entries.len().to_string()),
        ],
        actions,
        ..Default::default()
    }
    .build();
    kit::aside(&mut row, &preview(profile), &[]);
    row
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Whost, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, enabled: bool) -> Profile {
        Profile { id: name.into(), name: name.into(), enabled, entries: parse("127.0.0.1 a.local b.local # моё\n::1 c").unwrap() }
    }

    #[test]
    fn mappings_are_checked_line_by_line() {
        let entries = parse("\n# only a comment\n 10.0.0.1\tapi.local  www.local#x # y\r\n").unwrap();
        assert_eq!(entries, [Entry { ip: "10.0.0.1".into(), hostname: "api.local www.local".into(), comment: Some("x # y".into()) }]);
        for (input, message) in [
            ("", "at least one"),
            ("# x", "at least one"),
            ("1.1.1.1 a\n999.1.1.1 b", "Line 2"),
            ("1.1.1.1", "add a host name"),
            ("1.1.1.1 имя", "not a host name"),
            ("😀 a", "not an IP"),
        ] {
            assert!(parse(input).unwrap_err().contains(message), "{input}");
        }
    }

    #[test]
    fn everything_outside_the_section_is_kept() {
        // Not valid UTF-8 on purpose: old files use the local code page.
        let own = b"# \xcf\xf0\xe8\r\n1.2.3.4 mine\r\n";
        let first = splice(own, &[profile("Dev", true)]).unwrap();
        assert!(first.starts_with(b"# \xcf\xf0\xe8\r\n1.2.3.4 mine\r\n\r\n# === wHost managed start ==="));
        let shown = String::from_utf8_lossy(&first).into_owned();
        assert!(shown.contains("\r\n# [wHost] Dev\r\n127.0.0.1\ta.local b.local # моё\r\n::1\tc\r\n# ==="), "{shown}");
        let mut edited = first.clone();
        edited.extend_from_slice(b"5.6.7.8 below\r\n");
        let second = splice(&edited, &[profile("Dev", false)]).unwrap();
        let shown = String::from_utf8_lossy(&second).into_owned();
        assert!(shown.contains("\r\n# 127.0.0.1\ta.local") && shown.ends_with("end ===\r\n5.6.7.8 below\r\n"), "{shown}");
        assert_eq!(splice(&second, &[profile("Dev", false)]).unwrap(), second);
    }

    #[test]
    fn a_damaged_section_is_not_touched() {
        let start = String::from_utf8_lossy(START);
        let end = String::from_utf8_lossy(END);
        for content in [format!("{start}\nx"), format!("{end}\n{start}"), format!("{start}\n{end}\n{start}\n{end}")] {
            assert!(splice(content.as_bytes(), &[]).unwrap_err().contains("damaged"));
        }
        assert_eq!(splice(b"", &[]).unwrap(), format!("{start}\r\n{end}\r\n").into_bytes());
        assert!(splice(b"a\n", &[]).unwrap().ends_with(b"end ===\n"));
    }

    #[test]
    fn a_name_cannot_add_lines() {
        let mut bad = profile("Dev", true);
        bad.name = "x\n6.6.6.6 bank.example".into();
        let block = String::from_utf8(block(&[bad], "\n")).unwrap();
        assert!(block.contains("# [wHost] x 6.6.6.6 bank.example\n"), "{block}");
    }

    #[tokio::test]
    async fn the_helper_copies_only_the_approved_content() {
        let folder = tempfile::Builder::new().prefix("it's ").tempdir().unwrap();
        let (staged, target) = (folder.path().join("next"), folder.path().join("hosts"));
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&staged, "changed by someone").unwrap();
        let script = copy_script(&staged, &target, b"new");
        assert_eq!(unelevated(&script).status().await.unwrap().code(), Some(3));
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        std::fs::write(&staged, "new").unwrap();
        assert!(unelevated(&script).status().await.unwrap().success());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }
}
