//! The `convt` program: where it is, what it can make, and one conversion run.
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::{Child, Command},
    sync::watch,
};

/// A long video reports its progress far more often than this.
const SILENCE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct Format {
    pub id: String,
    pub name: String,
    pub category: String,
    pub extensions: Vec<String>,
}

/// Folders a program started from the desktop does not get in its PATH.
fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if cfg!(unix) {
        folders.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/Applications/LibreOffice.app/Contents/MacOS"]
                .map(PathBuf::from),
        );
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

pub fn expand_home(raw: &str) -> PathBuf {
    let rest = raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    match (rest, dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(raw),
    }
}

/// `configured` is the path from the settings; empty means "look for it".
pub fn find(configured: &str) -> Result<PathBuf, String> {
    let configured = configured.trim().trim_matches('"');
    if !configured.is_empty() {
        let path = expand_home(configured);
        if !path.is_absolute() {
            return Err("The Convt CLI path in the settings has to be a full path to the program.".into());
        }
        return if path.is_file() { Ok(path) } else { Err(format!("There is no program at {}.", path.display())) };
    }
    let mut places: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
        places.extend(folder("LOCALAPPDATA").map(|path| path.join("Programs").join("convt")));
        places.extend(folder("ProgramFiles").map(|path| path.join("convt")));
    } else {
        places.push("/Applications/convt.app/Contents/MacOS".into());
        places.extend(dirs::home_dir().map(|home| home.join("Applications/convt.app/Contents/MacOS")));
    }
    places.extend(search_path());
    let name = if cfg!(windows) { "convt.exe" } else { "convt" };
    let found = places.into_iter().map(|folder| folder.join(name)).find(|path| path.is_file());
    found.ok_or_else(|| "Convt is not installed, or it could not be found.".into())
}

/// Holds a process together with everything it starts, and ends all of it when dropped.
struct Tree {
    #[cfg(windows)]
    job: isize,
    #[cfg(unix)]
    group: Option<i32>,
}

#[cfg(windows)]
impl Tree {
    fn of(child: &Child) -> Result<Self, String> {
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        let failed = |_| "Windows could not start Convt safely".to_owned();
        let process = child.raw_handle().ok_or("Convt ended at once")?;
        // SAFETY: the job handle is owned by the returned value; `limits` outlives the call.
        unsafe {
            let job = CreateJobObjectW(None, None).map_err(failed)?;
            let tree = Tree { job: job.0 as isize };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of_val(&limits) as u32;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size).map_err(failed)?;
            AssignProcessToJobObject(job, HANDLE(process)).map_err(failed)?;
            Ok(tree)
        }
    }

    fn interrupt(&self) {
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::TerminateJobObject};
        // SAFETY: the handle stays open until `self` is dropped.
        let _ = unsafe { TerminateJobObject(HANDLE(self.job as *mut _), 130) };
    }

    fn release(&mut self) {}
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: this value owns the handle. Closing it ends what still runs in the job.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(self.job as *mut _)) };
    }
}

#[cfg(unix)]
impl Tree {
    fn of(child: &Child) -> Result<Self, String> {
        Ok(Tree { group: child.id().and_then(|id| i32::try_from(id).ok()) })
    }

    fn signal(&self, signal: i32) {
        if let Some(group) = self.group {
            // SAFETY: a plain system call; the group was made for this child alone.
            unsafe { libc::killpg(group, signal) };
        }
    }

    fn interrupt(&self) {
        self.signal(libc::SIGINT);
    }

    /// The system may give the number to someone else once the child has been waited for.
    fn release(&mut self) {
        self.group = None;
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

fn start(program: &Path, arguments: &[String]) -> Result<(Child, Tree), String> {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Ok(path) = std::env::join_paths(search_path()) {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().map_err(|error| format!("Convt could not be started: {error}"))?;
    let tree = Tree::of(&child)?;
    Ok((child, tree))
}

/// The end of what a program wrote, which is where the reason for a failure is.
async fn tail(mut from: impl AsyncRead + Unpin) -> String {
    let (mut kept, mut part) = (vec![], [0; 4096]);
    while let Ok(count @ 1..) = from.read(&mut part).await {
        kept.extend_from_slice(&part[..count]);
        if kept.len() > 16_000 {
            kept.drain(..kept.len() - 8_000);
        }
    }
    String::from_utf8_lossy(&kept).trim().to_owned()
}

async fn ask(program: &Path, arguments: &[String]) -> Result<String, String> {
    let (mut child, mut tree) = start(program, arguments)?;
    let (out, errors) = (child.stdout.take(), child.stderr.take());
    let (Some(out), Some(errors)) = (out, errors) else { return Err("Convt could not be read".into()) };
    let work = async {
        let mut text = vec![];
        let mut out = out.take(4 * 1024 * 1024);
        let (_, errors) = tokio::join!(out.read_to_end(&mut text), tail(errors));
        (String::from_utf8_lossy(&text).into_owned(), errors, child.wait().await)
    };
    let (text, errors, status) =
        tokio::time::timeout(Duration::from_secs(30), work).await.map_err(|_| "Convt did not answer within 30 seconds")?;
    tree.release();
    if status.is_ok_and(|status| status.success()) {
        return Ok(text);
    }
    Err(if errors.is_empty() { "Convt failed without a reason".into() } else { errors })
}

/// What a set of files is and what all of them can become.
#[derive(Default, Deserialize, serde::Serialize)]
pub struct Inspection {
    /// "PNG image" and the like, with how many files are of that kind.
    pub kinds: BTreeMap<String, usize>,
    /// Some file has an ending that Convt does not know.
    pub unknown: bool,
    pub targets: Vec<Format>,
    pub suggested: Vec<String>,
}

pub fn extension(file: &str) -> String {
    Path::new(file).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn formats(text: &str) -> Result<Vec<Format>, String> {
    let formats: Vec<Format> =
        serde_json::from_str(text).map_err(|_| "This version of Convt answers in an unknown way. Update it and try again.")?;
    Ok(formats.into_iter().filter(|format| plain(&format.id)).collect())
}

fn plain(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Ids that are in every list, in the order of the first.
fn common(lists: &[Vec<String>]) -> Vec<String> {
    let Some((first, others)) = lists.split_first() else { return vec![] };
    first.iter().filter(|id| others.iter().all(|list| list.contains(id))).cloned().collect()
}

pub async fn inspect(program: &Path, files: &[String]) -> Result<Inspection, String> {
    let known = formats(&ask(program, &["formats".into(), "--json".into()]).await?)?;
    let mut found = Inspection::default();
    // What a file can become depends on its ending only, so one file of each kind is enough.
    let mut samples = BTreeMap::new();
    for file in files {
        let extension = extension(file);
        let format = known.iter().find(|format| format.extensions.iter().any(|e| e.eq_ignore_ascii_case(&extension)));
        let kind = match format {
            Some(format) if format.name.eq_ignore_ascii_case(&format.category) => format.name.clone(),
            Some(format) => format!("{} {}", format.name, format.category),
            None if extension.is_empty() => "no file extension".into(),
            None => format!("unknown (.{extension})"),
        };
        found.unknown |= format.is_none();
        *found.kinds.entry(kind).or_default() += 1;
        samples.insert(extension, file);
    }
    if found.unknown {
        return Ok(found);
    }
    let (mut all, mut menus) = (vec![], vec![]);
    for file in samples.into_values() {
        let mut arguments = vec!["targets".to_owned(), file.clone()];
        let ids = |text: String| text.lines().map(|line| line.trim().to_owned()).filter(|id| plain(id)).collect::<Vec<_>>();
        all.push(ids(ask(program, &arguments).await?));
        arguments.push("--menu".into());
        menus.push(ids(ask(program, &arguments).await?));
    }
    let shared = common(&all);
    found.targets = known.into_iter().filter(|format| shared.contains(&format.id)).collect();
    found.targets.sort_by_key(|format| (format.category.to_lowercase(), format.name.to_lowercase()));
    found.suggested = common(&menus).into_iter().filter(|id| shared.contains(id)).collect();
    Ok(found)
}

#[derive(Default)]
pub struct Options {
    pub folder: Option<PathBuf>,
    pub quality: Option<u32>,
    pub max_size: Option<u32>,
    pub pages: Option<String>,
    pub dpi: Option<u32>,
}

/// "2", "1-3" or "4-".
pub fn page_range(raw: &str) -> bool {
    let number = |text: &str| {
        let plain = !text.starts_with('0') && text.bytes().all(|c| c.is_ascii_digit());
        text.parse::<u32>().ok().filter(|_| plain)
    };
    match raw.split_once('-') {
        None => number(raw).is_some(),
        Some((first, "")) => number(first).is_some(),
        Some((first, last)) => number(first).zip(number(last)).is_some_and(|(first, last)| first <= last),
    }
}

pub fn arguments(target: &str, options: &Options, files: &[String]) -> Vec<String> {
    let mut all: Vec<String> = ["--json", "--jobs", "1", "--to", target].map(str::to_owned).into();
    let mut option = |name: &str, value: Option<String>| {
        if let Some(value) = value {
            all.extend([name.to_owned(), value]);
        }
    };
    option("--out-dir", options.folder.as_ref().map(|folder| folder.to_string_lossy().into_owned()));
    option("--quality", options.quality.map(|n| n.to_string()));
    option("--max-size", options.max_size.map(|n| n.to_string()));
    option("--pages", options.pages.clone());
    option("--dpi", options.dpi.map(|n| n.to_string()));
    all.push("--".into());
    all.extend_from_slice(files);
    all
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Started,
    /// Percent, if Convt knows it.
    Progress(Option<u8>),
    Done(Vec<String>),
    Failed(String),
    Cancelled,
}

/// One line of output: the number of the file and what happened to it.
fn event(line: &str) -> Option<(usize, Event)> {
    let value: Value = serde_json::from_str(line).ok()?;
    let index = usize::try_from(value["index"].as_u64()?).ok()?;
    let event = match value["event"].as_str()? {
        "started" => Event::Started,
        "progress" => Event::Progress(value["fraction"].as_f64().map(|part| (part.clamp(0.0, 1.0) * 100.0) as u8)),
        "done" => {
            let outputs = crate::shared::strings(&value["outputs"]);
            if outputs.is_empty() || outputs.iter().any(|path| !Path::new(path).is_absolute()) {
                return None;
            }
            Event::Done(outputs)
        }
        "failed" if value["kind"] == "cancelled" => Event::Cancelled,
        "failed" => Event::Failed(value["message"].as_str()?.to_owned()),
        _ => return None,
    };
    Some((index, event))
}

/// Runs one conversion. Answers with the reason for files that no event mentioned, or `None`
/// if the conversion was stopped.
pub async fn convert(
    program: &Path,
    arguments: &[String],
    mut stop: watch::Receiver<bool>,
    report: impl Fn(usize, Event),
) -> Result<Option<String>, String> {
    let (mut child, mut tree) = start(program, arguments)?;
    let (out, errors) = (child.stdout.take(), child.stderr.take());
    let (Some(out), Some(errors)) = (out, errors) else { return Err("Convt could not be read".into()) };
    let read = async {
        let (mut out, mut line) = (BufReader::new(out), vec![]);
        loop {
            line.clear();
            match tokio::time::timeout(SILENCE, out.read_until(b'\n', &mut line)).await {
                Ok(Ok(1..)) => {}
                Ok(_) => return Ok(()),
                Err(_) => return Err("Convt reported nothing for 30 minutes and was stopped"),
            }
            if let Some((index, event)) = event(&String::from_utf8_lossy(&line)) {
                report(index, event);
            }
        }
    };
    let work = async { tokio::join!(read, tail(errors)) };
    tokio::pin!(work);
    let finished = tokio::select! {
        done = &mut work => Some(done),
        _ = stop.wait_for(|stop| *stop) => None,
    };
    let Some((read, errors)) = finished else {
        tree.interrupt();
        // Convt removes its unfinished file; dropping the tree ends it if it does not stop.
        let _ = tokio::time::timeout(Duration::from_secs(3), work).await;
        return Ok(None);
    };
    read?;
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait()).await.ok().and_then(Result::ok);
    if status.is_some() {
        tree.release();
    }
    let code = status.and_then(|status| status.code());
    if code == Some(130) {
        return Ok(None);
    }
    let ending = code.map_or_else(|| "Convt ended".to_owned(), |code| format!("Convt ended with code {code}"));
    Ok(Some(if errors.is_empty() { format!("{ending} and did not mention this file") } else { errors }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ranges_are_checked() {
        for good in ["2", "1-3", "4-", "7-7"] {
            assert!(page_range(good), "{good}");
        }
        for bad in ["", "0", "-3", "3-1", "1,2", "1-2-3", "01", "+1", "я", "4294967296"] {
            assert!(!page_range(bad), "{bad}");
        }
    }

    #[test]
    fn options_come_before_the_files() {
        let options = Options { quality: Some(80), pages: Some("1-3".into()), ..Options::default() };
        let files = ["/a/-я b.pdf".to_owned()];
        assert_eq!(
            arguments("png", &options, &files),
            ["--json", "--jobs", "1", "--to", "png", "--quality", "80", "--pages", "1-3", "--", "/a/-я b.pdf"]
        );
    }

    #[test]
    fn events_are_read_and_noise_is_ignored() {
        let path = std::env::temp_dir().join("я.png").to_string_lossy().into_owned();
        for (line, expected) in [
            (r#"{"event":"started","index":0}"#.to_owned(), Some((0, Event::Started))),
            (r#"{"event":"progress","index":1,"fraction":0.499}"#.into(), Some((1, Event::Progress(Some(49))))),
            (r#"{"event":"progress","index":1,"fraction":null}"#.into(), Some((1, Event::Progress(None)))),
            (serde_json::json!({"event": "done", "index": 2, "outputs": [path]}).to_string(), Some((2, Event::Done(vec![path.clone()])))),
            (r#"{"event":"done","index":2,"outputs":["я.png"]}"#.into(), None),
            (r#"{"event":"failed","index":0,"message":"no"}"#.into(), Some((0, Event::Failed("no".into())))),
            (r#"{"event":"failed","index":0,"message":"x","kind":"cancelled"}"#.into(), Some((0, Event::Cancelled))),
            (r#"{"event":"summary","done":1}"#.into(), None),
            (r#"{"event":"started","index":-1}"#.into(), None),
            ("👋".into(), None),
        ] {
            assert_eq!(event(&line), expected, "{line}");
        }
    }

    #[test]
    fn formats_shared_by_all_files_keep_their_order() {
        let list = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(common(&[list(&["webp", "png", "jpg"]), list(&["jpg", "webp"])]), ["webp", "jpg"]);
        assert!(common(&[]).is_empty());
        assert!(formats(r#"[{"id":"png"}]"#).is_err());
    }

    #[test]
    fn only_full_paths_are_accepted_from_the_settings() {
        assert!(find("convt").unwrap_err().contains("full path"));
        assert!(find("~/nope/convt-👋").unwrap_err().contains("no program"));
        assert_eq!(expand_home("~user/x"), PathBuf::from("~user/x"));
    }
}
