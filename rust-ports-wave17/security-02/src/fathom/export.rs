//! Files for the user: names, formats, and never a replaced file.
use super::api::{Meeting, Member};
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// The folder from the settings. It is made when it does not exist.
pub fn folder(preferences: &Value) -> Result<PathBuf, Fault> {
    let raw = text(preferences, "exportDirectory").trim();
    let path = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => dirs::home_dir().map(|home| home.join(rest.trim_start_matches(['/', '\\']))),
        _ if raw.is_empty() => dirs::download_dir(),
        _ => Some(PathBuf::from(raw)),
    };
    let path = path.filter(|path| path.is_absolute());
    path.ok_or_else(|| Fault::setup("Export Folder Not Valid", "Choose the export folder again in the extension settings."))
}

/// A part of a file name that every system accepts.
pub fn safe(raw: &str, most: usize, fallback: &str) -> String {
    let clean: String = raw.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let short: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(most).collect();
    let short = short.trim_matches(['.', ' ']);
    let stem = short.split('.').next().unwrap_or_default().trim().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if short.is_empty() || device { fallback.to_owned() } else { short.to_owned() }
}

/// Makes a new, empty file. A number is added when the name is taken.
pub fn create(folder: &Path, stem: &str, ending: &str) -> Result<(PathBuf, File), String> {
    std::fs::create_dir_all(folder).map_err(|_| "The export folder does not exist and could not be made")?;
    for number in 1..1000 {
        let path = folder.join(if number == 1 { format!("{stem}.{ending}") } else { format!("{stem} ({number}).{ending}") });
        match File::options().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("The export folder cannot be written to".into()),
        }
    }
    Err("The export folder has too many files with this name".into())
}

pub async fn write(preferences: &Value, stem: String, ending: &'static str, body: String) -> Result<PathBuf, Fault> {
    let folder = folder(preferences)?;
    let written = kit::blocking(move || {
        let (path, mut file) = create(&folder, &stem, ending)?;
        let done = file.write_all(body.as_bytes()).and_then(|()| file.sync_all());
        if done.is_err() {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err("The file could not be written completely, so it was removed".to_owned());
        }
        Ok(path)
    });
    written.await.map_err(|why| Fault::titled("Export Failed", why))
}

pub async fn show(ctx: &ExtensionContext, path: &str) -> Result<(), String> {
    ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be shown").map(|_| ())
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// `fathom-summary-2026-03-01-12345678`
pub fn meeting_stem(meeting: &Meeting, kind: &str) -> String {
    let date = meeting.date().map_or_else(today, |at| at.format("%Y-%m-%d").to_string());
    let id: String = meeting.id.chars().take(8).collect();
    format!("fathom-{kind}-{date}-{id}")
}

/// `Weekly - 2026-03-01`
pub fn recording_stem(meeting: &Meeting) -> String {
    let title = safe(&meeting.title, 100, "Fathom recording");
    meeting.date().map_or(title.clone(), |at| format!("{title} - {}", at.format("%Y-%m-%d")))
}

/// A value inside a vCard.
fn escaped(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '\\' | ',' | ';' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// One contact, vCard 3.0. Long lines are folded after at most 75 bytes.
pub fn card(member: &Member, team: &str) -> String {
    let mut lines = vec!["BEGIN:VCARD".to_owned(), "VERSION:3.0".into(), format!("FN:{}", escaped(&member.name)), format!("N:{};;;;", escaped(&member.name))];
    lines.push(format!("EMAIL;TYPE=INTERNET:{}", escaped(&member.email)));
    let team = if team.is_empty() { &member.team } else { team };
    if !team.is_empty() {
        lines.push(format!("ORG:{}", escaped(team)));
    }
    if let Some(since) = member.since() {
        lines.push(format!("NOTE:{}", escaped(&format!("Fathom member since {since}"))));
    }
    lines.push("END:VCARD".into());
    let mut out = String::new();
    for line in lines {
        let mut width = 0;
        for c in line.chars() {
            if width + c.len_utf8() > 75 {
                out.push_str("\r\n ");
                width = 1;
            }
            width += c.len_utf8();
            out.push(c);
        }
        out.push_str("\r\n");
    }
    out
}

/// A quoted cell. A spreadsheet must not take what it holds for a formula.
fn cell(value: &str) -> String {
    let formula = value.starts_with(['\t', '\r']) || value.trim_start().starts_with(['=', '+', '-', '@']);
    format!("\"{}{}\"", if formula { "'" } else { "" }, value.replace('"', "\"\""))
}

pub fn table(members: &[Member]) -> String {
    let mut out = "Name,Email,Email Domain,Created At".to_owned();
    for it in members {
        out.push('\n');
        out.push_str(&[&*it.name, &*it.email, it.domain(), &*it.created].map(cell).join(","));
    }
    out
}

pub fn facts(member: &Member) -> Value {
    json!({"name": member.name, "email": member.email, "emailDomain": member.domain(), "createdAt": member.created, "team": member.team})
}

pub fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// `Sales_members_2026-03-01`
pub fn team_stem(team: &str, what: &str, dated: bool) -> String {
    let team = safe(team, 80, "Team").replace(' ', "_");
    if dated { format!("{team}_{what}_{}", today()) } else { format!("{team}_{what}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fathom::api::tests::sample;

    #[test]
    fn names_are_safe_and_never_replace() {
        assert_eq!(safe("Мост: часть 1/2?", 60, "x"), "Мост часть 1 2");
        for bad in ["", "...", "con", "NUL.txt", "LPT1", "???"] {
            assert_eq!(safe(bad, 60, "x"), "x", "{bad}");
        }
        let it = sample(1234567890, "../a", "2026-03-01T12:00:00Z");
        assert_eq!(meeting_stem(&it, "summary"), "fathom-summary-2026-03-01-12345678");
        assert_eq!(recording_stem(&it), "a - 2026-03-01");
        let here = tempfile::tempdir().unwrap();
        let folder = here.path().join("new/folder");
        for name in ["a.md", "a (2).md", "a (3).md"] {
            assert_eq!(create(&folder, "a", "md").unwrap().0, folder.join(name));
        }
    }

    #[test]
    fn folders_come_from_the_settings() {
        let of = |value: &str| folder(&json!({"exportDirectory": value}));
        assert_eq!(of("~/Notes").unwrap(), dirs::home_dir().unwrap().join("Notes"));
        assert!(of("relative/path").unwrap_err().settings);
        assert!(of("~other/x").unwrap_err().settings);
    }

    #[test]
    fn contacts_and_tables_hold_any_text() {
        let it = Member { name: "=Анна, \"A\"; B".into(), email: "a@x.example".into(), created: "2026-03-01T12:00:00Z".into(), team: "Own".into() };
        assert_eq!(table(std::slice::from_ref(&it)), "Name,Email,Email Domain,Created At\n\"'=Анна, \"\"A\"\"; B\",\"a@x.example\",\"x.example\",\"2026-03-01T12:00:00Z\"");
        let made = card(&it, "Sales");
        assert!(made.contains("FN:=Анна\\, \"A\"\\; B\r\n") && made.contains("ORG:Sales\r\n") && made.ends_with("END:VCARD\r\n"), "{made}");
        assert!(made.contains("NOTE:Fathom member since Mar 1\\, 2026\r\n"));
        let long = card(&Member { name: "Я".repeat(200), ..it }, "");
        assert!(long.lines().all(|line| line.len() <= 75) && long.replace("\r\n ", "").contains(&"Я".repeat(200)) && long.contains("ORG:Own"));
        assert_eq!(cell("  -1"), "\"'  -1\"");
        assert_eq!(team_stem("R & D/x", "contacts", false), "R_&_D_x_contacts");
    }
}
