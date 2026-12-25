//! Programs the user installed: finding them, and running them with a list of arguments.
use crate::task::Fault;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_port_kit::ui;
use tokio::{io::AsyncWriteExt, process::Command, time};

/// Where package managers put programs that the search path of Tezbar may lack. Test builds look
/// only at the search path, so that nothing real can start.
fn usual_folders() -> &'static [&'static str] {
    if cfg!(feature = "fixture-network") {
        &[]
    } else if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"]
    } else {
        &[r"C:\cygwin64\bin", r"C:\msys64\usr\bin", r"C:\Program Files (x86)\sox-14-4-2"]
    }
}

/// The program called `name` in the search path or in the usual folders.
pub fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::env::split_paths(&path).chain(usual_folders().iter().map(PathBuf::from));
    let names = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_owned()] };
    folders.filter(|folder| folder.is_absolute()).flat_map(|folder| names.iter().map(move |name| folder.join(name)).collect::<Vec<_>>()).find(|path| path.is_file())
}

pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    // Tezbar starts without the language of the terminal, and many programs then expect ASCII.
    #[cfg(not(windows))]
    if !["LANG", "LC_ALL", "LC_CTYPE"].iter().any(|name| std::env::var_os(name).is_some()) {
        command.env("LC_CTYPE", "UTF-8");
    }
    command
}

/// What a program answered.
#[derive(Debug)]
pub struct Said {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl Said {
    /// The reason in the output of a program that failed.
    pub fn reason(&self) -> String {
        let from = if self.err.trim().is_empty() { &self.out } else { &self.err };
        let lines: Vec<&str> = from.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        ui::clean_line(&lines[lines.len().saturating_sub(3)..].join(" "), 400)
    }
}

/// Runs a program to its end. `input` is what it reads from standard input.
pub async fn run(name: &str, mut command: Command, input: Option<&str>, seconds: u64) -> Result<Said, Fault> {
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().map_err(|_| Fault::from(format!("Tezbar could not start {name}")))?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // The program may end without reading; that is not a failure.
        let _ = time::timeout(Duration::from_secs(5), stdin.write_all(input.as_bytes())).await;
    }
    let output = time::timeout(Duration::from_secs(seconds), child.wait_with_output()).await;
    let output = output.map_err(|_| Fault::from(format!("{name} did not finish within {seconds} seconds")))?;
    let output = output.map_err(|_| Fault::from(format!("Tezbar lost the connection to {name}")))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok(Said { ok: output.status.success(), out: text(&output.stdout), err: text(&output.stderr) })
}

/// The home folder that Tezbar passes on. On Windows, `dirs` would ignore that variable.
pub fn home() -> PathBuf {
    let given = std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|path| cfg!(windows) && path.is_dir());
    given.or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir)
}

/// A path as it is typed in a terminal, with `~` for the home folder.
pub fn expand_home(raw: &str) -> String {
    match raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
        Some(rest) => format!("{}{rest}", home().to_string_lossy()),
        None => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_the_output_is_the_reason() {
        let said = |out: &str, err: &str| Said { ok: false, out: out.into(), err: err.into() }.reason();
        assert_eq!(said("x", "one\n\ntwo\nthree\n four \n"), "two three four");
        assert_eq!((said("только это", " \n"), said("", "")), ("только это".into(), String::new()));
    }

    #[test]
    fn unknown_programs_are_not_found() {
        assert_eq!(find("no-such-program-here"), None);
        assert!(expand_home("~/a").ends_with("/a") && !expand_home("~/a").starts_with('~'));
        assert_eq!((expand_home("~b/c"), expand_home("/x~")), ("~b/c".into(), "/x~".into()));
    }
}
