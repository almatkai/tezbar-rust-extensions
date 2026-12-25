//! Finds and runs command line programs. Arguments are always passed as a list.
//! Adapted from `rust-ports-wave17/other-01/src/tools.rs`.
use std::{ffi::OsString, path::{Path, PathBuf}, process::Stdio, time::Duration};
use tezbar_port_kit::ui;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// The most a program may print.
const LIMIT: usize = 4 * 1024 * 1024;

pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The last line a person can use, without colours and control characters.
    pub fn reason(&self, fallback: &str) -> String {
        let texts = [plain(&self.stderr), plain(&self.stdout)];
        let line = texts.iter().find_map(|text| text.lines().rev().map(str::trim).find(|line| !line.is_empty()));
        ui::bounded(&ui::clean_line(line.unwrap_or(fallback), 2000), 240)
    }
}

/// Text without terminal colours.
pub fn plain(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find("\u{1b}[") {
        out.push_str(&rest[..at]);
        rest = rest[at + 2..].trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ';' | '?'));
        rest = rest.strip_prefix(|c: char| c.is_ascii_alphabetic()).unwrap_or(rest);
    }
    out + rest
}

pub fn home() -> Option<PathBuf> {
    // Tests work in a folder of their own.
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_PORT_FIXTURE_HOME").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    dirs::home_dir()
}

/// A path as people type it: `~/x` and `$HOME/x` are in the home folder.
pub fn expanded(path: &str) -> PathBuf {
    let path = path.trim();
    let rest = path.strip_prefix('~').or_else(|| path.strip_prefix("$HOME"));
    match (rest.filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])), home()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(path),
    }
}

/// The folders to search: the PATH of the app, then the usual places, because an app that was
/// not started from a terminal has a short PATH on macOS.
pub fn folders() -> Vec<PathBuf> {
    #[cfg(feature = "fixture-network")]
    // Tests must never start a program of this computer that they did not name.
    return std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").map(PathBuf::from).into_iter().collect();
    #[cfg(not(feature = "fixture-network"))]
    {
        let mut all: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).collect();
        if cfg!(unix) {
            all.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        }
        if let Some(home) = home() {
            all.extend([".local/bin", ".volta/bin", ".asdf/shims", ".local/share/mise/shims"].map(|folder| home.join(folder)));
        }
        let mut seen = std::collections::HashSet::new();
        // A relative folder would mean a program next to whatever the app works on.
        all.retain(|folder| folder.is_absolute() && seen.insert(folder.clone()));
        all
    }
}

pub fn runnable(path: &Path) -> bool {
    let Ok(about) = path.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        about.is_file() && about.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    about.is_file()
}

pub fn find(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    folders.iter().flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}")))).find(|path| runnable(path))
}

async fn read(stream: Option<impl AsyncRead + Unpin>) -> (Vec<u8>, bool) {
    let mut out = vec![];
    let Some(stream) = stream else { return (out, true) };
    let whole = stream.take(LIMIT as u64 + 1).read_to_end(&mut out).await.is_ok() && out.len() <= LIMIT;
    (out, whole)
}

/// What a program gets besides its arguments.
#[derive(Default)]
pub struct Setup {
    pub env: Vec<(String, OsString)>,
    pub input: Vec<u8>,
    /// Folders for the search of programs that come before the usual ones.
    pub folders: Vec<PathBuf>,
}

/// Runs a program to its end. `Err` means that it could not be started, did not finish in time
/// or printed too much; a program that reports a failure is an `Output`.
pub async fn run(program: &Path, args: &[&str], setup: Setup, limit: Duration) -> Result<Output, String> {
    let name = program.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let mut command = tokio::process::Command::new(program);
    command.args(args).envs(setup.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // Programs start others, such as kubectx its kubectl, so they get the same folders.
    if let Ok(path) = std::env::join_paths(setup.folders.into_iter().chain(folders())) {
        #[cfg(not(feature = "fixture-network"))]
        command.env("PATH", path);
        #[cfg(feature = "fixture-network")]
        drop(path);
    }
    if let Some(home) = home().filter(|home| home.is_dir()) {
        command.current_dir(home);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::InvalidInput => format!("{name} cannot be given this text safely"),
        _ => format!("{name} could not be started"),
    })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let feed = async move {
        if let Some(mut stdin) = stdin {
            // A program that does not read its input is no failure.
            let _ = stdin.write_all(&setup.input).await;
            let _ = stdin.shutdown().await;
        }
    };
    let work = async {
        let ((), (out, all), (err, _)) = tokio::join!(feed, read(stdout), read(stderr));
        if !all {
            return Err(format!("{name} printed too much"));
        }
        let status = child.wait().await.map_err(|_| format!("{name} stopped unexpectedly"))?;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Ok(Output { ok: status.success(), stdout: text(&out), stderr: text(&err) })
    };
    let result = tokio::time::timeout(limit, work).await;
    result.unwrap_or_else(|_| Err(format!("{name} did not finish within {} seconds", limit.as_secs())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_is_the_last_readable_line() {
        let output = |stderr: &str, stdout: &str| Output { ok: false, stdout: stdout.into(), stderr: stderr.into() };
        assert_eq!(output("a\n\u{1b}[31;1mбеда\u{1b}[0m\n\n", "x").reason("none"), "беда");
        assert_eq!(output(" \n", "x\n").reason("none"), "x");
        assert_eq!(output("", "").reason("none"), "none");
        assert_eq!(plain("\u{1b}["), "");
    }

    #[test]
    fn programs_are_found_by_name_only_in_the_given_folders() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(if cfg!(windows) { "tool.cmd" } else { "tool" });
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(find("tool", &[folder.path().into()]), None);
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(find("tool", &[folder.path().into()]), Some(file));
        assert_eq!(find("other", &[folder.path().into()]), None);
    }
}
