//! Runs the DevPod program of the user.
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

/// As much of an output as is kept. Of a log the end is the interesting part.
const KEPT: usize = 1024 * 1024;

pub struct Output {
    pub ok: bool,
    pub text: String,
    /// What it wrote about its work or a failure.
    pub notes: String,
}

/// The program behind the setting: a full path, or a name that is looked for where programs are.
pub fn find(setting: &str) -> Option<PathBuf> {
    let setting = setting.trim().trim_matches('"');
    let path = match setting.strip_prefix("~/").or_else(|| setting.strip_prefix("~\\")) {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(setting),
    };
    if path.is_absolute() {
        return path.is_file().then_some(path);
    }
    if setting.is_empty() || path.components().count() != 1 {
        return None;
    }
    let names = if cfg!(windows) { vec![setting.to_owned(), format!("{setting}.exe")] } else { vec![setting.to_owned()] };
    folders().iter().flat_map(|folder| names.iter().map(move |name| folder.join(name))).find(|path| path.is_file())
}

/// The PATH of the app and the usual places: an app that was not started from a terminal has a
/// short PATH on macOS, and DevPod itself needs to find docker and ssh.
fn folders() -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).collect();
    // Tests must never find the programs of this computer.
    if cfg!(all(unix, not(feature = "fixture-network"))) {
        all.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        all.extend(dirs::home_dir().map(|home| home.join(".local/bin")));
    }
    all.retain(|folder| folder.is_absolute());
    all
}

/// Collects what a program writes. It is read to the end, because a full pipe would stop the program.
fn collect(stream: Option<impl AsyncRead + Unpin + Send + 'static>) -> (Arc<Mutex<Vec<u8>>>, tokio::task::JoinHandle<()>) {
    let kept = Arc::new(Mutex::new(vec![]));
    let into = kept.clone();
    let job = tokio::spawn(async move {
        let Some(mut stream) = stream else { return };
        let mut buffer = vec![0; 16 * 1024];
        while let Ok(count @ 1..) = stream.read(&mut buffer).await {
            let mut kept = into.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            kept.extend_from_slice(&buffer[..count]);
            if kept.len() > 2 * KEPT {
                let extra = kept.len() - KEPT;
                kept.drain(..extra);
            }
        }
    });
    (kept, job)
}

fn readable(bytes: &Mutex<Vec<u8>>) -> String {
    let bytes = bytes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    without_colors(&String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(KEPT)..]))
}

pub async fn run(program: &Path, args: &[&str], seconds: u64) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Ok(path) = std::env::join_paths(folders()) {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|_| "The DevPod program could not be started. Check its path in the settings.")?;
    let (text, first) = collect(child.stdout.take());
    let (notes, second) = collect(child.stderr.take());
    let status = tokio::time::timeout(Duration::from_secs(seconds), child.wait()).await;
    // A program that DevPod started can hold the pipes open after its own end.
    let _ = tokio::time::timeout(Duration::from_millis(500), async { tokio::join!(first, second) }).await;
    match status {
        Ok(Ok(status)) => Ok(Output { ok: status.success(), text: readable(&text), notes: readable(&notes) }),
        Ok(Err(_)) => Err("The DevPod program ended in an unexpected way".into()),
        Err(_) => Err(format!("DevPod did not finish within {seconds} seconds and was stopped")),
    }
}

/// A text without the codes that colour it or move the cursor in a terminal.
pub fn without_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next_if_eq(&'[').is_some() {
            // The code ends with its first letter.
            while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_removed() {
        assert_eq!(without_colors("\u{1b}[1;32mМир\u{1b}[0m [ok] \u{1b}[2Kx"), "Мир [ok] x");
        assert_eq!(without_colors("a\u{1b}["), "a");
        assert_eq!(without_colors("\u{1b}"), "");
    }

    #[test]
    fn only_programs_that_exist_are_used() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("dev pod");
        assert_eq!(find(&path.to_string_lossy()), None);
        std::fs::write(&path, "x").unwrap();
        assert_eq!(find(&format!(" {} ", path.display())), Some(path));
        assert!([" ", "../devpod", "a/b", "no-such-program-here"].iter().all(|setting| find(setting).is_none()));
        assert_eq!(find(&folder.path().to_string_lossy()), None);
    }
}
