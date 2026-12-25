//! Folders of the current user. A test build gets a pretend home folder and never sees the real one.
use std::path::PathBuf;

#[cfg(feature = "fixture-network")]
pub fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute())
}

#[cfg(not(feature = "fixture-network"))]
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// Where programs keep the settings of this user: `AppData\Roaming` or `Library/Application Support`.
pub fn settings() -> Option<PathBuf> {
    #[cfg(all(windows, not(feature = "fixture-network")))]
    return dirs::config_dir();
    #[cfg(all(windows, feature = "fixture-network"))]
    return Some(home()?.join("AppData/Roaming"));
    #[cfg(not(windows))]
    return Some(home()?.join("Library/Application Support"));
}

/// The folders where Windows programs are installed for everybody or for this user.
#[cfg(windows)]
pub fn programs() -> Vec<PathBuf> {
    let local = home().map(|home| home.join("AppData/Local"));
    if cfg!(feature = "fixture-network") {
        return local.into_iter().collect();
    }
    let everybody = ["ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    everybody.chain(dirs::data_local_dir().or(local)).collect()
}

/// `AppData\Local`, where Chrome keeps its profiles on Windows.
#[cfg(windows)]
pub fn local() -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") {
        return Some(home()?.join("AppData/Local"));
    }
    dirs::data_local_dir()
}