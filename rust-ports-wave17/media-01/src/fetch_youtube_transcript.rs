//! Fetch YouTube Transcript: lets yt-dlp load the subtitles of a video and turns them into text.
use crate::{
    shared::{self, blocking},
    youtube_thumbnail::{video_id, watch_page},
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::process::Command;

const LARGEST: u64 = 40 * 1024 * 1024;

fn find(preference: &str) -> Result<PathBuf, String> {
    if !preference.is_empty() {
        let path = shared::expand_home(preference);
        return if path.is_absolute() && path.is_file() {
            Ok(path)
        } else {
            Err("There is no yt-dlp at the path in the extension settings.".into())
        };
    }
    let file = format!("yt-dlp{}", std::env::consts::EXE_SUFFIX);
    let below = |variable: &str, rest: &str| std::env::var_os(variable).map(|root| Path::new(&root).join(rest));
    let usual: Vec<Option<PathBuf>> = if cfg!(windows) {
        vec![
            below("LOCALAPPDATA", "Microsoft/WinGet/Links"),
            below("PROGRAMDATA", "chocolatey/bin"),
            below("USERPROFILE", "scoop/shims"),
        ]
    } else {
        ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(|folder| Some(folder.into())).to_vec()
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::var_os("YT_DLP_PATH")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::split_paths(&path).chain(usual.into_iter().flatten()).map(|folder| folder.join(&file)))
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
        .ok_or_else(|| "yt-dlp was not found. Install it (https://github.com/yt-dlp/yt-dlp) or set its path in the extension settings.".into())
}

/// The spoken text of a WebVTT file. Automatic subtitles repeat each line while the next one
/// appears, so a line that was just said is left out.
fn plain(vtt: &str) -> String {
    let mut lines: Vec<String> = vec![];
    let vtt = vtt.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    for block in vtt.split("\n\n") {
        // Text is only what follows the times; headers, notes and styles have none.
        let mut inside = block.lines().skip_while(|line| !line.contains("-->"));
        inside.next();
        for line in inside {
            let line = ui::clean_line(&untagged(line), 4000);
            if !line.is_empty() && lines.last() != Some(&line) {
                lines.push(line);
            }
        }
    }
    lines.join(" ")
}

fn untagged(line: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in line.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    for (code, text) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        out = out.replace(code, text);
    }
    out
}

/// What yt-dlp says went wrong, on one line.
fn complaint(errors: &str) -> String {
    let line = errors.lines().rev().find(|line| line.starts_with("ERROR:")).or_else(|| errors.lines().rev().find(|line| !line.trim().is_empty()));
    ui::clean_line(line.unwrap_or_default().trim_start_matches("ERROR:"), 300)
}

struct Transcript {
    title: String,
    text: String,
}

async fn load(program: &Path, id: &str, language: &str) -> Result<Transcript, String> {
    let folder = blocking(|| tempfile::Builder::new().prefix("tezbar-transcript-").tempdir().map_err(|e| format!("Could not create a temporary folder: {e}"))).await?;
    let mut command = Command::new(program);
    command
        .args(["--print", "title", "--no-simulate", "--skip-download", "--no-playlist", "--no-progress", "--encoding", "utf-8"])
        .args(["--write-subs", "--write-auto-subs", "--sub-format", "vtt", "--sub-langs", language, "--output"])
        .arg(folder.path().join("transcript"))
        .arg("--")
        .arg(watch_page(id))
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(240), command.output())
        .await
        .map_err(|_| "yt-dlp took too long. Try again later.")?
        .map_err(|_| "yt-dlp could not be started. Check its path in the extension settings.")?;
    if !output.status.success() {
        let said = complaint(&String::from_utf8_lossy(&output.stderr));
        return Err(if said.is_empty() { "yt-dlp stopped without saying why".into() } else { format!("yt-dlp: {said}") });
    }
    let printed = String::from_utf8_lossy(&output.stdout);
    let title = printed.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or(id).to_owned();
    let vtt = blocking(move || {
        let failed = |error: std::io::Error| format!("Could not read the subtitles: {error}");
        for entry in std::fs::read_dir(folder.path()).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            if path.extension().is_some_and(|extension| extension == "vtt") {
                if std::fs::metadata(&path).map_err(failed)?.len() > LARGEST {
                    return Err("The subtitles of this video are too large".into());
                }
                return Ok(Some(String::from_utf8_lossy(&std::fs::read(&path).map_err(failed)?).into_owned()));
            }
        }
        Ok(None)
    })
    .await?;
    let text = plain(&vtt.ok_or_else(|| format!("This video has no transcript in the chosen language ({language})"))?);
    if text.is_empty() {
        return Err("The transcript of this video is empty".into());
    }
    Ok(Transcript { title, text })
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let arguments = &payload["argumentValues"];
    let id = video_id(ui::text(arguments, "videoUrl")).ok_or("That is not the link of a YouTube video")?;
    let given = ui::text(arguments, "action");
    let action = if given.is_empty() { shared::preference(payload, "defaultAction") } else { given.to_owned() };
    let language = Some(shared::preference(payload, "defaultLanguage")).filter(|l| !l.is_empty()).unwrap_or_else(|| "en".into());
    if !language.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("The language in the extension settings is not valid.".into());
    }
    let wanted = shared::preference(payload, "ytDlpPath");
    let program = blocking(move || find(&wanted)).await?;
    let transcript = load(&program, &id, &language).await?;
    if action == "copy" {
        ui::checked(sdk::copy(ctx, &transcript.text).await?, "Tezbar could not write to the clipboard")?;
        return Ok(sdk::no_view("Transcript copied"));
    }
    let name = format!("{}_transcript", ui::bounded(&transcript.title, 105));
    let chosen = shared::preference(payload, "defaultDownloadFolder");
    // A folder on a drive that is not connected must not lose the transcript.
    let missing = !matches!(chosen.as_str(), "" | "~/Downloads") && !shared::expand_home(&chosen).is_dir();
    let folder = if missing { "" } else { chosen.as_str() };
    let path = shared::save(folder, &name, "txt", transcript.text.into_bytes()).await?;
    let place = if missing { "Your folder is not available, so the transcript is here: " } else { "Transcript saved: " };
    Ok(sdk::no_view(&format!("{place}{}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_become_text_without_repeats() {
        let vtt = "\u{feff}WEBVTT\r\nKind: captions\r\nLanguage: en\r\n\r\nSTYLE\r\n::cue { color: red }\r\n\r\n00:00:00.000 --> 00:00:02.000 align:start\r\n \r\nhello<00:00:00.500><c> world</c>\r\n\r\n\
                   00:00:02.000 --> 00:00:02.010\r\nhello world\r\n \r\n\r\n12\r\n00:00:02.010 --> 00:00:04.000\r\nhello world\r\nПривет &amp; 🎵 &lt;3\r\n\r\n00:00:05.000 --> 00:00:06.000\r\nyes\r\n\r\n00:00:07.000 --> 00:00:08.000\r\nhello world\r\n";
        // What is said again later is speech and stays.
        assert_eq!(plain(vtt), "hello world Привет & 🎵 <3 yes hello world");
        assert_eq!(plain("WEBVTT\n\nNOTE nothing here\n"), "");
        assert_eq!(plain(""), "");
    }

    #[test]
    fn the_reason_of_a_failure_is_short() {
        assert_eq!(complaint("WARNING: x\nERROR: [youtube] abc: Private video\n"), "[youtube] abc: Private video");
        assert_eq!(complaint("no network\n\n"), "no network");
        assert_eq!(complaint(""), "");
        assert!(complaint(&"я".repeat(5000)).len() <= 300);
    }

    #[test]
    fn a_wrong_path_is_not_replaced_by_another_program() {
        assert!(find("/no/such/yt-dlp").unwrap_err().contains("settings"));
        assert!(find("yt-dlp").unwrap_err().contains("settings"));
    }
}
