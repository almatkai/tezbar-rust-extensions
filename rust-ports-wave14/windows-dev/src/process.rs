//! Command-line programs: argument lists only, a time limit, bounded output, and nothing left
//! running when the caller goes away.
use crate::places;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Ends a program and everything it started, unless it already finished by itself.
#[cfg(windows)]
struct Tree {
    armed: bool,
    job: Option<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: the new job handle is owned here, and the child's handle is open while it is used.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            (!raw.is_null()).then(|| OwnedHandle::from_raw_handle(raw)).filter(|job| {
                child.raw_handle().is_some_and(|process| AssignProcessToJobObject(job.as_raw_handle(), process) != 0)
            })
        };
        Self { armed: true, job }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        if let Some(job) = self.job.as_ref().filter(|_| self.armed) {
            // SAFETY: the job is owned by `self` and still open.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(job.as_raw_handle(), 1) };
        }
    }
}

#[cfg(unix)]
struct Tree {
    armed: bool,
    group: Option<u32>,
}

#[cfg(unix)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        Self { armed: true, group: child.id() }
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(group) = self.group.filter(|_| self.armed) {
            let mut killer = std::process::Command::new("/bin/kill");
            killer.args(["-KILL", "--", &format!("-{group}")]);
            let _ = killer.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

fn locked<T>(slot: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The last part of what a running program has printed.
#[derive(Clone, Default)]
pub struct Tail(Arc<Mutex<Vec<u8>>>);

impl Tail {
    const KEEP: usize = 24 * 1024;

    fn push(&self, bytes: &[u8]) {
        let mut kept = locked(&self.0);
        kept.extend_from_slice(bytes);
        if kept.len() > 2 * Self::KEEP {
            let extra = kept.len() - Self::KEEP;
            kept.drain(..extra);
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn text(&self) -> String {
        let kept = locked(&self.0);
        let start = kept.len().saturating_sub(Self::KEEP);
        plain(&String::from_utf8_lossy(&kept[start..]))
    }
}

pub struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn text(&self) -> String {
        plain(&decode(&self.stdout))
    }

    /// What the program said about a failure, on one line and without secrets.
    pub fn reason(&self) -> String {
        let said = [&self.stderr, &self.stdout].map(|bytes| plain(&decode(bytes)));
        let said = said.iter().map(|t| t.trim()).find(|t| !t.is_empty()).unwrap_or("it gave no reason");
        tezbar_port_kit::ui::clean_line(&without_credentials(said), 400)
    }
}

/// One start of a program.
pub struct Call {
    command: Command,
    name: String,
    input: Vec<u8>,
    limit: Duration,
    keep: usize,
    tail: Tail,
}

impl Call {
    pub fn new<S: AsRef<OsStr>>(program: &Path, args: impl IntoIterator<Item = S>) -> Self {
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(places::environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        #[cfg(unix)]
        command.process_group(0);
        let name = program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Self { command, name, input: vec![], limit: Duration::from_secs(20), keep: 2 * 1024 * 1024, tail: Tail::default() }
    }

    pub fn seconds(mut self, limit: u64) -> Self {
        self.limit = Duration::from_secs(limit);
        self
    }

    pub fn variable(mut self, name: &str, value: &str) -> Self {
        self.command.env(name, value);
        self
    }

    /// Keeps this much of the output; the rest is read and dropped.
    pub fn keep(mut self, bytes: usize) -> Self {
        self.keep = bytes;
        self
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn input(mut self, text: &str) -> Self {
        self.input = text.as_bytes().to_vec();
        self
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn tail(mut self, tail: &Tail) -> Self {
        self.tail = tail.clone();
        self
    }

    pub async fn run(mut self) -> Result<Output, String> {
        let name = self.name;
        let mut child = self.command.spawn().map_err(|e| format!("{name} could not start: {e}"))?;
        let mut tree = Tree::of(&child);
        let (stdin, out, err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(mut stdin), Some(out), Some(err)) = (stdin, out, err) else {
            return Err(format!("{name} could not start"));
        };
        let (stdout, stderr) = (Mutex::new(vec![]), Mutex::new(vec![]));
        let work = async {
            let feed = async {
                let _ = stdin.write_all(&self.input).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            };
            let ended = async { tokio::join!(feed, child.wait()).1 };
            let read = async { tokio::join!(drain(out, &stdout, self.keep, &self.tail), drain(err, &stderr, self.keep, &self.tail)) };
            tokio::pin!(ended, read);
            let mut reading = true;
            let status = loop {
                tokio::select! {
                    status = &mut ended => break status,
                    _ = &mut read, if reading => reading = false,
                }
            };
            if reading {
                // A server that the program left behind, such as adb's, can hold the pipe open.
                let _ = tokio::time::timeout(Duration::from_secs(1), &mut read).await;
            }
            status
        };
        let status = tokio::time::timeout(self.limit, work)
            .await
            .map_err(|_| format!("{name} did not finish within {} seconds", self.limit.as_secs()))?
            .map_err(|e| e.to_string())?;
        tree.armed = false;
        let take = |slot: Mutex<Vec<u8>>| slot.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok(Output { success: status.success(), stdout: take(stdout), stderr: take(stderr) })
    }
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin, into: &Mutex<Vec<u8>>, keep: usize, tail: &Tail) {
    let mut buffer = vec![0u8; 16 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        tail.push(&buffer[..count]);
        let mut kept = locked(into);
        let room = keep.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
}

/// Text in UTF-8, or in UTF-16 as `wsl.exe` prints it.
pub fn decode(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
    // Spaces and line ends have a zero there in any language, and UTF-8 text never has one.
    if body.len() != bytes.len() || body.iter().skip(1).step_by(2).any(|b| *b == 0) {
        let units: Vec<u16> = body.as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}

/// Removes terminal escape sequences and other control characters.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {}
            }
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            out.push(c);
        }
    }
    out
}

/// Drops the user name and password from web addresses inside a message.
pub fn without_credentials(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str("://");
        let end = part.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(part.len());
        let (authority, rest) = part.split_at(end);
        out.push_str(authority.rsplit('@').next().unwrap_or(authority));
        out.push_str(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_codes_are_removed() {
        assert_eq!(plain("\u{1b}[32mготово\u{1b}[0m\r\n\u{1b}]0;title\u{7}ok"), "готово\nok");
        assert_eq!(plain("\u{1b}["), "");
    }

    #[test]
    fn both_encodings_are_read() {
        let wide: Vec<u8> = "NAME Ubuntu Дистрибутив\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&wide), "NAME Ubuntu Дистрибутив\r\n");
        let wide: Vec<u8> = "Служба Windows не запущена 🚀\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&wide), "Служба Windows не запущена 🚀\n");
        let wide: Vec<u8> = "Служба подсистемы остановлена\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&wide), "Служба подсистемы остановлена\n");
        assert_eq!(decode("просто 🚀".as_bytes()), "просто 🚀");
        assert_eq!((decode(b""), decode(b"x"), decode(b"ok")), (String::new(), "x".into(), "ok".into()));
    }

    #[test]
    fn passwords_do_not_reach_a_message() {
        assert_eq!(without_credentials("fatal: 'https://me:se@cret@host.com/a b' and ssh://git@h/x"), "fatal: 'https://host.com/a b' and ssh://h/x");
        assert_eq!(without_credentials("nothing @ here"), "nothing @ here");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree() {
        let temp = tempfile::tempdir().unwrap();
        let late = temp.path().join("late.txt");
        let cmd = places::system_root().join("System32").join("cmd.exe");
        // The inner shell writes the file only if it outlives the outer one.
        let mut call = Call::new(&cmd, ["/c", "cmd", "/c", "ping -n 4 127.0.0.1 >nul & echo x>late.txt"]).seconds(1);
        call.command.current_dir(temp.path());
        assert!(call.run().await.is_err_and(|reason| reason.contains("within 1 seconds")));
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!late.exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn input_and_output_pass_through() {
        let sort = places::system_root().join("System32").join("sort.exe");
        let done = Call::new(&sort, ["/r"]).input("one\r\ntwo\r\n").run().await.unwrap();
        assert!(done.success && done.text() == "two\none\n", "{:?}", done.text());
    }
}
