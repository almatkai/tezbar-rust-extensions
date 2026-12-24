use crate::types::Preferences;
use std::path::{Path, PathBuf};

fn clean_path(p: &str) -> String {
    p.replace('\r', "").replace('\n', "").trim().to_string()
}

fn path_exists(p: &str) -> bool {
    let trimmed = clean_path(p);
    if trimmed.is_empty() {
        return false;
    }
    Path::new(&trimmed).exists()
}

fn find_in_path(binary: &str) -> Option<String> {
    if let Ok(paths) = std::env::var("PATH") {
        let delimiter = if cfg!(windows) { ';' } else { ':' };
        for dir in paths.split(delimiter) {
            let path = Path::new(dir).join(binary);
            if path.exists() {
                return Some(path.to_string_lossy().to_string());
            }
            if cfg!(windows) && !binary.ends_with(".exe") {
                let path_exe = Path::new(dir).join(format!("{binary}.exe"));
                if path_exe.exists() {
                    return Some(path_exe.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

pub fn get_ytdl_path(prefs: &Preferences) -> String {
    if let Some(ref p) = prefs.ytdl_path {
        let cleaned = clean_path(p);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    if cfg!(target_os = "macos") {
        for candidate in [
            "/opt/homebrew/bin/yt-dlp",
            "/usr/local/bin/yt-dlp",
            "/usr/bin/yt-dlp",
        ] {
            if path_exists(candidate) {
                return candidate.to_string();
            }
        }
    } else if cfg!(windows) {
        if let Some(found) = find_in_path("yt-dlp") {
            return found;
        }
    }

    find_in_path("yt-dlp").unwrap_or_else(|| {
        if cfg!(windows) {
            "yt-dlp.exe".into()
        } else {
            "/usr/bin/yt-dlp".into()
        }
    })
}

pub fn get_ffmpeg_path(prefs: &Preferences) -> String {
    if let Some(ref p) = prefs.ffmpeg_path {
        let cleaned = clean_path(p);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    if cfg!(target_os = "macos") {
        for candidate in [
            "/opt/homebrew/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/usr/bin/ffmpeg",
        ] {
            if path_exists(candidate) {
                return candidate.to_string();
            }
        }
    } else if cfg!(windows) {
        if let Some(found) = find_in_path("ffmpeg") {
            return found;
        }
    }

    find_in_path("ffmpeg").unwrap_or_else(|| {
        if cfg!(windows) {
            "ffmpeg.exe".into()
        } else {
            "/usr/bin/ffmpeg".into()
        }
    })
}

pub fn get_ffprobe_path(prefs: &Preferences) -> String {
    if let Some(ref p) = prefs.ffprobe_path {
        let cleaned = clean_path(p);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    if cfg!(target_os = "macos") {
        for candidate in [
            "/opt/homebrew/bin/ffprobe",
            "/usr/local/bin/ffprobe",
            "/usr/bin/ffprobe",
        ] {
            if path_exists(candidate) {
                return candidate.to_string();
            }
        }
    } else if cfg!(windows) {
        if let Some(found) = find_in_path("ffprobe") {
            return found;
        }
    }

    find_in_path("ffprobe").unwrap_or_else(|| {
        if cfg!(windows) {
            "ffprobe.exe".into()
        } else {
            "/usr/bin/ffprobe".into()
        }
    })
}

pub fn get_winget_path() -> Result<String, String> {
    find_in_path("winget")
        .or_else(|| {
            if cfg!(windows) {
                let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
                let candidate = PathBuf::from(local)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("winget.exe");
                if candidate.exists() {
                    return Some(candidate.to_string_lossy().to_string());
                }
            }
            None
        })
        .ok_or_else(|| {
            "Winget not found. Please ensure winget is installed and available in your PATH.".into()
        })
}

pub fn check_missing_executable(prefs: &Preferences) -> Option<&'static str> {
    let ytdl = get_ytdl_path(prefs);
    if !path_exists(&ytdl) {
        return Some("yt-dlp");
    }

    let ffmpeg = get_ffmpeg_path(prefs);
    if !path_exists(&ffmpeg) {
        return Some("ffmpeg");
    }

    let ffprobe = get_ffprobe_path(prefs);
    if !path_exists(&ffprobe) {
        return Some("ffprobe");
    }

    None
}
