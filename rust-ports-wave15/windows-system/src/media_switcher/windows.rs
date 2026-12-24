//! Real players, through the media controls that Windows shows on its own volume panel.
use super::{Control, Session};
use crate::{
    launch, thumbnail,
    win::{narrow, problem, take, wide, Com, Handle},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{mpsc, Mutex, OnceLock},
    time::Duration,
};
use windows::{
    core::{Result as WinResult, RuntimeType, BOOL, PWSTR},
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Player,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Media,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::DataReader,
    Win32::{
        Foundation::{HWND, LPARAM},
        Media::Audio::{
            eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator,
        },
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::{
            Com::{CoCreateInstance, CLSCTX_ALL},
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Shell::{
                IShellItem, PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
            },
            WindowsAndMessaging::{
                EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, SwitchToThisWindow, GW_OWNER,
            },
        },
    },
};

const FAILED: &str = "Windows could not read the media sessions";
/// An app that hangs must not hold up the others for long.
const PATIENCE: Duration = Duration::from_secs(3);
const LARGEST_COVER: u64 = 8 * 1024 * 1024;

/// Waits for an answer of Windows, but not for ever.
fn wait<T: RuntimeType + 'static>(work: WinResult<windows_future::IAsyncOperation<T>>) -> Result<T, String> {
    let work = work.map_err(problem(FAILED))?;
    let (sender, receiver) = mpsc::channel();
    work.when(move |_| {
        // Nobody listens any more after the time is over.
        let _ = sender.send(());
    })
    .map_err(problem(FAILED))?;
    receiver.recv_timeout(PATIENCE).map_err(|_| "The app did not answer in time")?;
    work.GetResults().map_err(problem(FAILED))
}

/// All players with the ids this extension gives them.
fn players() -> Result<Vec<(String, String, Player)>, String> {
    let manager = wait(Manager::RequestAsync())?;
    let sessions = manager.GetSessions().map_err(problem(FAILED))?;
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut found = vec![];
    for player in sessions {
        let app = player.SourceAppUserModelId().map(|id| id.to_string()).unwrap_or_default();
        let count = seen.entry(app.clone()).or_default();
        *count += 1;
        let id = if *count > 1 { format!("{app}#{count}") } else { app.clone() };
        found.push((id, app, player));
    }
    Ok(found)
}

/// "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" as "Spotify", "chrome.exe" as "Chrome".
fn tidy(app: &str) -> String {
    let last = app.rsplit(['!', '\\']).next().unwrap_or(app);
    let last = last.strip_suffix(".exe").unwrap_or(last);
    let word = last.split('.').next().filter(|word| !word.is_empty()).unwrap_or("Unknown app");
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn app_name(app: &str) -> String {
    static NAMES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    names
        .entry(app.to_owned())
        .or_insert_with(|| {
            // SAFETY: COM runs on this thread; the returned text is freed by `take`.
            let shown = unsafe {
                SHCreateItemFromParsingName::<_, _, IShellItem>(&wide(&format!("shell:AppsFolder\\{app}")), None)
                    .and_then(|item| item.GetDisplayName(SIGDN_NORMALDISPLAY))
                    .map(take)
            };
            shown.ok().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| tidy(app))
        })
        .clone()
}

fn cover(media: &Media) -> Option<String> {
    let stream = wait(media.Thumbnail().ok()?.OpenReadAsync()).ok()?;
    let size = stream.Size().ok().filter(|size| (1..=LARGEST_COVER).contains(size))? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    // The cover comes from memory, so this wait is short.
    let read = reader.LoadAsync(size).ok()?.join().ok()?;
    let mut bytes = vec![0; read as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    thumbnail::of_bytes(&bytes, 320).ok()
}

/// The cover of a track, read once per track.
fn known_cover(session: &Session, media: &Media) -> Option<String> {
    static COVERS: OnceLock<Mutex<HashMap<String, (String, String)>>> = OnceLock::new();
    let covers = COVERS.get_or_init(Mutex::default);
    let lock = || covers.lock().unwrap_or_else(|e| e.into_inner());
    let track = format!("{}\n{}\n{}", session.title, session.artist, session.album);
    if let Some((known, cover)) = lock().get(&session.id) {
        if *known == track {
            return Some(cover.clone());
        }
    }
    let cover = cover(media)?;
    lock().insert(session.id.clone(), (track, cover.clone()));
    Some(cover)
}

pub fn sessions() -> Result<Vec<Session>, String> {
    let _com = Com::start();
    let mut found = vec![];
    for (id, app, player) in players()? {
        let mut session = Session { id, app_name: app_name(&app), app, ..Default::default() };
        if let Ok(info) = player.GetPlaybackInfo() {
            session.playing = info.PlaybackStatus().is_ok_and(|status| status == Status::Playing);
            if let Ok(controls) = info.Controls() {
                session.can_next = controls.IsNextEnabled().unwrap_or(false);
                session.can_previous = controls.IsPreviousEnabled().unwrap_or(false);
            }
        }
        // An app that does not answer is still listed, without a title.
        if let Ok(media) = wait(player.TryGetMediaPropertiesAsync()) {
            let text = |value: WinResult<windows::core::HSTRING>| value.map(|text| text.to_string()).unwrap_or_default();
            session.title = text(media.Title());
            session.artist = text(media.Artist());
            session.album = text(media.AlbumTitle());
            session.art = known_cover(&session, &media);
        }
        found.push(session);
    }
    Ok(found)
}

pub fn control(id: &str, control: Control) -> Result<(), String> {
    let _com = Com::start();
    let (_, app, player) =
        players()?.into_iter().find(|(known, ..)| known == id).ok_or("That session has been closed")?;
    let accepted = wait(match control {
        Control::Play => player.TryPlayAsync(),
        Control::Pause => player.TryPauseAsync(),
        Control::Next => player.TrySkipNextAsync(),
        Control::Previous => player.TrySkipPreviousAsync(),
    })?;
    if accepted {
        return Ok(());
    }
    Err(format!("{} did not accept this", app_name(&app)))
}

pub fn change_volume(change: i32) -> Result<u32, String> {
    let _com = Com::start();
    // SAFETY: COM runs on this thread.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(problem("The volume could not be changed"))?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|_| "This computer has no sound output")?;
        let volume: IAudioEndpointVolume =
            device.Activate(CLSCTX_ALL, None).map_err(problem("The volume could not be changed"))?;
        let now = volume.GetMasterVolumeLevelScalar().map_err(problem("The volume could not be changed"))?;
        let level = ((now * 100.0).round() as i32 + change).clamp(0, 100);
        volume
            .SetMasterVolumeLevelScalar(level as f32 / 100.0, std::ptr::null())
            .map_err(problem("The volume could not be changed"))?;
        Ok(level as u32)
    }
}

/// The app id a window carries itself, and the file name of its program.
fn owner(window: HWND) -> (String, String) {
    // SAFETY: the handle closes itself; the buffer has the length that is passed.
    unsafe {
        let app = SHGetPropertyStoreForWindow::<IPropertyStore>(window)
            .and_then(|store| store.GetValue(&PKEY_AppUserModel_ID))
            .map(|value| value.to_string())
            .unwrap_or_default();
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let mut buffer = vec![0u16; 1024];
        let mut length = buffer.len() as u32;
        let program = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map(Handle::new).and_then(|process| {
            QueryFullProcessImageNameW(process.raw(), PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length)
        });
        let path = program.map(|()| narrow(&buffer)).unwrap_or_default();
        (app, path.rsplit('\\').next().unwrap_or_default().to_lowercase())
    }
}

fn same_app(app: &str, (window_app, program): &(String, String)) -> bool {
    let app = app.to_lowercase();
    let stem = program.strip_suffix(".exe").unwrap_or(program);
    window_app.to_lowercase() == app || (!stem.is_empty() && (app == *program || app == stem))
}

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    let main = IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).unwrap_or_default().is_invalid();
    if main {
        // SAFETY: `reveal` passes a pointer to its own list, which outlives the call.
        (*(list.0 as *mut Vec<HWND>)).push(window);
    }
    true.into()
}

/// Brings a window of the app to the front, or opens the app when it has none.
pub fn reveal(app: &str) -> Result<(), String> {
    let _com = Com::start();
    let mut windows: Vec<HWND> = vec![];
    // SAFETY: see `collect`.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&raw mut windows as isize));
        if let Some(window) = windows.into_iter().find(|window| same_app(app, &owner(*window))) {
            SwitchToThisWindow(window, true);
            return Ok(());
        }
        let place = format!("shell:AppsFolder\\{app}");
        if SHCreateItemFromParsingName::<_, _, IShellItem>(&wide(&place), None).is_err() {
            return Err(format!("{} has no window to show", app_name(app)));
        }
        let folder = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        launch::detached(&Path::new(&folder).join("explorer.exe"), &[place])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_without_a_name_become_readable() {
        for (id, name) in [
            ("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify"),
            ("chrome.exe", "Chrome"),
            ("Chrome.UserData.Profile1", "Chrome"),
            ("плеер.exe", "Плеер"),
            ("", "Unknown app"),
        ] {
            assert_eq!(tidy(id), name);
        }
    }

    #[test]
    fn windows_belong_to_apps() {
        let window = |app: &str, program: &str| (app.to_owned(), program.to_owned());
        assert!(same_app("Chrome", &window("chrome", "chrome.exe")));
        assert!(same_app("Spotify.exe", &window("", "spotify.exe")));
        assert!(same_app("firefox", &window("", "firefox.exe")));
        assert!(!same_app("", &window("x", "")));
        assert!(!same_app("Chrome", &window("Chrome.App1", "msedge.exe")));
    }
}
