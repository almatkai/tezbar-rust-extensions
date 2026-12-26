//! Split Video Scenes: cuts videos into one clip per scene with the user's own PySceneDetect.
//!
//! The program runs only while the command is open. It replaces files of the same name without a
//! question, so every video gets a folder that did not exist before or is empty.
use crate::kit::{self, text, After, App, Fault, Page, View};
use crate::process::{self, lock, Log};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::watch;

const METHODS: [(&str, &str); 3] = [("detect-content", "Content Detection"), ("detect-threshold", "Threshold Detection"), ("detect-adaptive", "Adaptive Detection")];
const PACKAGE: &str = "scenedetect[opencv]";
/// Hours after which a program is stopped.
const LIMIT: u64 = 12;

#[derive(Clone)]
enum Status {
    Running(String),
    /// What came out, and the folder to show.
    Done(String, Option<PathBuf>),
    Failed(String, Option<PathBuf>),
}

struct Work {
    status: Mutex<Status>,
    log: Arc<Mutex<Log>>,
    started: Instant,
    cancel: watch::Sender<bool>,
}

fn works() -> MutexGuard<'static, HashMap<String, Arc<Work>>> {
    static WORKS: OnceLock<Mutex<HashMap<String, Arc<Work>>>> = OnceLock::new();
    lock(WORKS.get_or_init(Mutex::default))
}

fn work_of(session: &str) -> Option<Arc<Work>> {
    works().get(session).cloned()
}

fn running(session: &str) -> bool {
    work_of(session).is_some_and(|work| matches!(*lock(&work.status), Status::Running(_)))
}

/// Starts `task` in the background. Only one runs at a time in an open command.
fn start<Fut>(ctx: &ExtensionContext, session: &str, task: impl FnOnce(Arc<Work>) -> Fut) -> Result<(), String>
where
    Fut: std::future::Future<Output = Status> + Send + 'static,
{
    if running(session) {
        return Err("Something is already running here. Wait for it, or cancel it first.".into());
    }
    let (cancel, mut stop) = watch::channel(false);
    let work = Arc::new(Work { status: Mutex::new(Status::Running("Starting".into())), log: Arc::default(), started: Instant::now(), cancel });
    let task = task(work.clone());
    let (shared, watched) = (work.clone(), ctx.clone());
    ctx.spawn(async move {
        tokio::pin!(task);
        let mut beat = tokio::time::interval(Duration::from_secs(1));
        // Leaving this loop drops the task, which ends its programs.
        let end = loop {
            tokio::select! {
                end = &mut task => break end,
                _ = stop.wait_for(|stop| *stop) => break Status::Failed("Cancelled. Clips that were already made stay where they are; the last one may be incomplete.".into(), None),
                _ = beat.tick() => { let _ = watched.invalidate(); }
            }
        };
        *lock(&shared.status) = end;
        let _ = watched.invalidate();
    })?;
    works().insert(session.into(), work);
    Ok(())
}

/// `clip.mp4` gets the folder `clip`, or `clip 2` when that holds something already.
fn new_folder(video: &Path) -> Result<PathBuf, String> {
    let parent = video.parent().ok_or("The video has no folder")?;
    let stem = video.file_stem().ok_or("The video has no name")?;
    for number in 1..1000 {
        let mut name = stem.to_owned();
        if number > 1 {
            name.push(format!(" {number}"));
        }
        let folder = parent.join(name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_none()) {
                    return Ok(folder);
                }
            }
            Err(error) => return Err(format!("No folder could be made beside the video: {error}")),
        }
    }
    Err("There are too many folders with the name of this video".into())
}

fn clips(folder: &Path) -> usize {
    std::fs::read_dir(folder).map_or(0, |entries| entries.flatten().filter(|entry| entry.path().is_file()).count())
}

/// Runs PySceneDetect for one video. Returns the folder and the number of clips.
async fn split(program: &Path, video: &Path, method: &str, log: &Arc<Mutex<Log>>) -> Result<(PathBuf, usize), String> {
    if !tokio::fs::metadata(video).await.is_ok_and(|data| data.is_file()) {
        return Err("This is not a file, or it is no longer there".into());
    }
    let source = video.to_owned();
    let folder = tokio::task::spawn_blocking(move || new_folder(&source)).await.map_err(|_| "No folder could be made beside the video")??;
    let args = ["-i".as_ref(), video.as_os_str(), "-o".as_ref(), folder.as_os_str(), method.as_ref(), "split-video".as_ref()];
    let parent = folder.parent().unwrap_or(&folder).to_owned();
    let good = process::run(program, &args, &parent, LIMIT, log).await;
    let made = clips(&folder);
    if made == 0 {
        // Only an empty folder can be removed this way.
        let _ = std::fs::remove_dir(&folder);
    }
    // The program reports success even when FFmpeg is missing or fails.
    let broken = ["ffmpeg could not be found", "Error splitting video"].iter().any(|words| lock(log).has(words));
    let kept = if made > 0 { format!(" {} in {}; the last one may be incomplete.", kit::count(made, "clip"), folder.display()) } else { String::new() };
    match good? {
        true if broken => Err(format!("The video could not be cut. PySceneDetect needs a working FFmpeg.{kept}")),
        false => Err(format!("PySceneDetect reported an error, see the log.{kept}")),
        true if made == 0 => Err("No change of scene was found, so there are no clips. Try another detection method.".into()),
        true => Ok((folder, made)),
    }
}

async fn split_all(ctx: ExtensionContext, work: Arc<Work>, program: PathBuf, videos: Vec<PathBuf>, method: String) -> Status {
    let (mut made, mut last, mut failed) = (0, None, vec![]);
    for (index, video) in videos.iter().enumerate() {
        let name = video.file_name().unwrap_or_default().to_string_lossy().into_owned();
        *lock(&work.status) = Status::Running(format!("Video {} of {}: {name}", index + 1, videos.len()));
        // Errors of an earlier video must not count for this one.
        let log: Arc<Mutex<Log>> = work.log.clone();
        *lock(&log) = Log::default();
        lock(&log).say(&format!("{name}: scenedetect … {method} split-video"));
        let _ = ctx.invalidate();
        match split(&program, video, &method, &log).await {
            Ok((folder, count)) => {
                made += count;
                last = Some(folder);
            }
            Err(error) => failed.push(format!("{name}: {error}")),
        }
    }
    if let Some(folder) = &last {
        // The clips are there even if the folder cannot be shown; an action offers it again.
        let _ = ctx.host("host.shell.reveal", json!({"path": folder})).await;
    }
    if failed.is_empty() {
        Status::Done(format!("{} made.", kit::count(made, "clip")), last)
    } else {
        failed.insert(0, if made > 0 { format!("{} made, but not everything worked.", kit::count(made, "clip")) } else { "Nothing was split.".into() });
        Status::Failed(failed.join("\n"), last)
    }
}

/// How PySceneDetect can be installed here: the programs to run one after the other.
fn installer() -> Option<Vec<(PathBuf, Vec<&'static str>)>> {
    let package = vec!["install", PACKAGE, "--force"];
    if let Some(pipx) = process::find("pipx") {
        return Some(vec![(pipx, package)]);
    }
    let brew = process::find("brew").filter(|_| cfg!(target_os = "macos"))?;
    // Homebrew puts pipx beside itself.
    let pipx = brew.with_file_name("pipx");
    Some(vec![(brew, vec!["install", "pipx"]), (pipx, package)])
}

async fn install(work: Arc<Work>, steps: Vec<(PathBuf, Vec<&'static str>)>) -> Status {
    for (program, args) in steps {
        let line = format!("{} {}", program.file_stem().unwrap_or_default().to_string_lossy(), args.join(" "));
        *lock(&work.status) = Status::Running(format!("Installing: {line}"));
        lock(&work.log).say(&line);
        match process::run(&program, &args, &std::env::temp_dir(), LIMIT, &work.log).await {
            Ok(true) => {}
            Ok(false) => return Status::Failed("The installation failed, see the log.".into(), None),
            Err(error) => return Status::Failed(error, None),
        }
    }
    Status::Done("PySceneDetect is installed.".into(), None)
}

/// `1:05`, `1:00:05`
fn clock(time: Duration) -> String {
    let all = time.as_secs();
    let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// A code block that the log cannot break out of.
fn fenced(log: &str) -> String {
    let longest = log.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{log}\n{fence}")
}

struct Split;

impl Split {
    fn work(work: &Work, view: &mut View) -> Page {
        let status = lock(&work.status).clone();
        let (title, message, mut actions, folder) = match status {
            Status::Running(what) => {
                let message = format!("{what}\n\nRunning for {}. Closing this command stops the work.", clock(work.started.elapsed()));
                ("Working…", message, vec![view.action("Cancel", "cancel", Value::Null)], None)
            }
            Status::Done(message, folder) => ("Done", message, vec![], folder),
            Status::Failed(message, folder) => ("Not Finished", message, vec![], folder),
        };
        if title != "Working…" {
            if let Some(folder) = folder.map(|folder| folder.to_string_lossy().into_owned()) {
                actions.push(view.action("Show Clips in Folder", "reveal", folder.as_str()));
                actions.push(kit::copy(view, "Copy Folder Path", &folder, "Path Copied"));
            }
            actions.push(view.action("Split Other Videos", "again", Value::Null));
        }
        let log = lock(&work.log).newest();
        let shown = if log.is_empty() { String::new() } else { format!("\n\n{}", fenced(&log)) };
        Page::new("Split Video into Scenes", kit::detail(&format!("# {title}\n\n{}{shown}", kit::prose(&message)), &[], actions))
    }

    fn missing(screen: &Value, view: &mut View) -> Page {
        let mut actions = vec![];
        if screen["installer"] == true {
            actions.push(view.action("Install PySceneDetect…", "install", Value::Null));
        }
        let command = format!("pipx install \"{PACKAGE}\"");
        actions.push(kit::copy(view, "Copy Install Command", &command, "Command Copied"));
        actions.push(view.action("Open PySceneDetect Website", "open", "https://www.scenedetect.com/download/"));
        actions.push(kit::refresh(view));
        let markdown = format!(
            "# PySceneDetect Is Needed\n\nThis extension uses the program `scenedetect`, which was not found on this computer. It can be installed with `pipx`:\n\n```\n{command}\n```\n\nIt also needs `ffmpeg` to cut the video. Choose **Refresh** when both are installed."
        );
        Page::new("Split Video into Scenes", kit::detail(&markdown, &[], actions))
    }
}

impl App for Split {
    fn home(&self, payload: &Value) -> Value {
        json!({"session": payload["sessionId"]})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let find = || (process::find("scenedetect").is_some(), installer().is_some());
        let (found, installer) = tokio::task::spawn_blocking(find).await.map_err(|_| "The programs of this computer could not be searched")?;
        screen["missing"] = json!(!found);
        screen["installer"] = json!(installer);
        if found && screen["files"].is_null() {
            // Without a selection the form simply starts empty.
            let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
            let files: Vec<&str> = match &reply {
                Value::String(one) if !one.is_empty() => vec![one],
                other => kit::array(other).iter().filter_map(Value::as_str).collect(),
            };
            screen["files"] = json!(files);
        }
        Ok(())
    }

    fn tick(&self, _: &Value, screen: &Value) -> bool {
        // The form must not be drawn again while somebody fills it in.
        work_of(text(screen, "session")).is_some()
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if let Some(work) = work_of(text(screen, "session")) {
            return Self::work(&work, view);
        }
        if screen["missing"] == true {
            return Self::missing(screen, view);
        }
        let options = json!({"options": METHODS.map(|(value, title)| json!([value, title]))});
        let fields = vec![
            kit::field("FilePicker", "file", "Video Files", screen, screen["files"].clone(), json!({"allowMultipleSelection": true, "canChooseFiles": true, "canChooseDirectories": false})),
            kit::field("Dropdown", "detectionMethod", "Detection Method", screen, json!("detect-content"), options),
            kit::describe("Methods", "Content finds hard cuts by comparing neighbouring frames, adaptive does the same with less noise from camera movement, threshold finds fades to black."),
            kit::describe("Result", "The clips go into a new folder beside each video, named like the video."),
        ];
        let actions = vec![view.submit("Split Video into Scenes", "split", Value::Null)];
        Page::new("Split Video into Scenes", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let session = text(screen, "session").to_owned();
        match verb {
            "split" => {
                kit::typed(screen, payload);
                let files: Vec<PathBuf> = kit::entries(payload, "file").into_iter().map(PathBuf::from).collect();
                if files.is_empty() || files.iter().any(|file| !file.is_absolute()) {
                    kit::check(screen, vec![("file".into(), "Choose at least one video file".into())])?;
                }
                let method = METHODS.iter().find(|(name, _)| *name == kit::entry(payload, "detectionMethod")).map_or("detect-content", |(name, _)| name).to_owned();
                let program = process::find("scenedetect").ok_or("PySceneDetect can no longer be found. Refresh the command.")?;
                let shared = ctx.clone();
                start(ctx, &session, move |work| split_all(shared, work, program, files, method))?;
                Ok(After::Redraw)
            }
            "install" => {
                let steps = installer().ok_or("Neither pipx nor Homebrew was found any more.")?;
                let names: Vec<String> = steps.iter().map(|(program, args)| format!("{} {}", program.file_stem().unwrap_or_default().to_string_lossy(), args.join(" "))).collect();
                let message = format!("This downloads PySceneDetect and what it needs from the internet, by running:\n\n{}", names.join("\n"));
                if !kit::confirm(ctx, "Install PySceneDetect?", &message, "Install").await? {
                    return Ok(After::Stay);
                }
                start(ctx, &session, move |work| install(work, steps))?;
                Ok(After::Redraw)
            }
            "cancel" => {
                if let Some(work) = work_of(&session) {
                    work.cancel.send_replace(true);
                }
                Ok(After::Stay)
            }
            "reveal" => {
                let reply = ctx.host("host.shell.reveal", json!({"path": data})).await?;
                ui::checked(reply, "Tezbar could not show the folder")?;
                Ok(After::Stay)
            }
            "again" => {
                if !running(&session) {
                    works().remove(&session);
                }
                kit::reset(screen);
                screen["files"] = json!([]);
                Ok(After::Reload)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        let session = text(&state["stack"][0], "session").to_owned();
        if let Some(work) = works().remove(&session) {
            work.cancel.send_replace(true);
        }
        return Ok(sdk::unchanged());
    }
    kit::serve(&Split, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_folder_with_files_is_never_used() {
        let temp = tempfile::tempdir().unwrap();
        let video = temp.path().join("Мой клип.mp4");
        let first = new_folder(&video).unwrap();
        assert_eq!(first, temp.path().join("Мой клип"));
        assert_eq!(new_folder(&video).unwrap(), first, "an empty folder is fine");
        std::fs::write(first.join("a"), "x").unwrap();
        assert_eq!(new_folder(&video).unwrap(), temp.path().join("Мой клип 2"));
        let bare = temp.path().join("video");
        std::fs::write(&bare, "x").unwrap();
        assert_eq!(new_folder(&bare).unwrap(), temp.path().join("video 2"));
        assert_eq!(clips(&first), 1);
    }

    #[test]
    fn times_and_logs_are_readable() {
        assert_eq!([clock(Duration::from_secs(5)), clock(Duration::from_secs(3605))], ["0:05", "1:00:05"]);
        assert_eq!(fenced("a\n```\nb"), "````\na\n```\nb\n````");
    }
}
