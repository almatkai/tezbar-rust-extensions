//! Finds out from the log of the Roblox player which game is being played.
use chrono::{DateTime, Utc};
use std::{fs, io::{BufRead, BufReader, Read}, path::{Path, PathBuf}};

/// A log grows with the length of a session. More than this is not read.
const LARGEST: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Visit {
    pub universe: u64,
    pub address: String,
    pub datacenter: Option<u64>,
    /// `Private` or `Reserved`; empty for a regular server.
    pub kind: &'static str,
    pub joined: Option<DateTime<Utc>>,
    place: u64,
}

#[derive(Default)]
struct Log {
    visit: Visit,
    inside: bool,
    reserved: bool,
}

/// The digits (and dots) that follow `mark`.
fn after<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    let rest = &text[text.find(mark)? + mark.len()..];
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
    Some(&rest[..end]).filter(|found| !found.is_empty())
}

fn whole(text: &str, mark: &str) -> Option<u64> {
    after(text, mark)?.parse().ok()
}

/// `2026-01-02T03:04:05.678Z,12.5,1a2b,6,Info [FLog::Network] text`
fn entry(line: &str) -> Option<(DateTime<Utc>, &str)> {
    let (head, text) = line.split_once(' ')?;
    let mut parts = head.split(',');
    let time = DateTime::parse_from_rfc3339(parts.next()?).ok()?.with_timezone(&Utc);
    (parts.count() >= 3).then_some((time, text))
}

impl Log {
    fn read(&mut self, line: &str) {
        let Some((time, text)) = entry(line) else { return };
        let started = self.visit.place != 0;
        if text.contains("[FLog::SingleSurfaceApp] leaveUGCGameInternal") {
            // The player gave up before the server let them in.
            if started && !self.inside {
                self.visit = Visit::default();
            }
        } else if text.contains("[DFLog::NetworkClient] Transport selection:") {
            if let Some(id) = whole(text, "DatacenterId=").filter(|_| started) {
                self.visit.datacenter = Some(id);
            }
        } else if self.inside {
            if text.contains("[FLog::Network] Time to disconnect replication data:") {
                *self = Log { reserved: self.reserved, ..Log::default() };
            } else if text.contains("GameJoinUtil::initiateTeleportToReservedServer") {
                self.reserved = true;
            }
        } else if started {
            self.joining(time, text);
        } else if text.contains("GameJoinUtil::joinGamePostPrivateServer") {
            self.visit.kind = "Private";
        } else if text.contains("[FLog::Output] ! Joining game") {
            if let (Some(place), Some(address)) = (whole(text, " place "), after(text, " at ")) {
                self.visit.place = place;
                self.visit.address = address.to_owned();
                if std::mem::take(&mut self.reserved) {
                    self.visit.kind = "Reserved";
                }
            }
        }
    }

    fn joining(&mut self, time: DateTime<Utc>, text: &str) {
        if text.contains("Report game_join_loadtime:") {
            if let Some(universe) = whole(&text.to_ascii_lowercase(), "universeid:") {
                self.visit.universe = universe;
            }
        } else if text.contains("UDMUX Address = ") {
            // The game is reached through another address than the one named first.
            if after(text, "RCC Server Address = ") == Some(&self.visit.address) {
                if let Some(address) = after(text, "UDMUX Address = ") {
                    self.visit.address = address.to_owned();
                }
            }
        } else if text.contains("[FLog::Network] serverId:") && after(text, "serverId: ") == Some(&self.visit.address) {
            self.inside = true;
            self.visit.joined = Some(time);
        }
    }
}

fn is_player_log(name: &str, windows: bool) -> bool {
    let name = name.to_lowercase();
    if windows {
        return name.ends_with(".log") && name.contains("player");
    }
    name.starts_with(|c: char| c.is_ascii_digit()) && name.contains("_player_") && name.ends_with("_last.log")
}

fn newest(folder: &Path) -> Option<PathBuf> {
    let files = fs::read_dir(folder).ok()?.flatten().filter(|file| file.file_name().to_str().is_some_and(|name| is_player_log(name, cfg!(windows))));
    files.filter_map(|file| Some((file.metadata().ok().filter(|m| m.is_file())?.modified().ok()?, file.path()))).max().map(|(_, path)| path)
}

#[cfg(feature = "fixture-network")]
fn folder() -> Option<PathBuf> {
    // Test builds never look at the logs of the user.
    std::env::var_os("TEZBAR_PORT_FIXTURE_ROBLOX_LOGS").map(PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
fn folder() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(dirs::data_local_dir()?.join("Roblox").join("logs"));
    }
    Some(dirs::home_dir()?.join("Library/Logs/Roblox"))
}

fn read(log: impl Read) -> Option<Visit> {
    let mut reader = BufReader::new(log.take(LARGEST));
    let (mut state, mut line) = (Log::default(), vec![]);
    while reader.read_until(b'\n', &mut line).ok()? > 0 {
        state.read(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
    Some(state.visit).filter(|visit| state.inside && visit.universe != 0)
}

/// The game that is being played now, or `None`.
pub async fn playing() -> Option<Visit> {
    tokio::task::spawn_blocking(|| read(fs::File::open(newest(&folder()?)?).ok()?)).await.ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOB: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn log(lines: &[String]) -> Option<Visit> {
        let text: String = lines.iter().map(|line| format!("2026-01-02T03:04:05.678Z,12.5,1a2b,6,Info {line}\r\n")).collect();
        read(text.as_bytes())
    }

    fn join() -> Vec<String> {
        vec![
            format!("[FLog::Output] ! Joining game '{JOB}' place 1818 at 10.1.2.3"),
            "[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:1818, userid:7, universeid:13058,".into(),
            "[FLog::Network] UDMUX Address = 128.116.1.2, Port = 5 | RCC Server Address = 10.1.2.3, Port = 6".into(),
            "[DFLog::NetworkClient] Transport selection: DatacenterId=369 x".into(),
            "[FLog::Network] serverId: 128.116.1.2|5".into(),
        ]
    }

    #[test]
    fn a_joined_game_is_found() {
        let visit = log(&join()).unwrap();
        assert_eq!((visit.universe, visit.address.as_str(), visit.datacenter, visit.kind), (13058, "128.116.1.2", Some(369), ""));
        assert_eq!(visit.joined.unwrap().to_rfc3339(), "2026-01-02T03:04:05.678+00:00");
        let mut private = join();
        private.insert(0, "[FLog::GameJoinUtil] GameJoinUtil::joinGamePostPrivateServer: {\"accessCode\":\"x\"}".into());
        assert_eq!(log(&private).unwrap().kind, "Private");
    }

    #[test]
    fn leaving_and_giving_up_end_it() {
        let mut left = join();
        left.push("[FLog::GameJoinUtil] GameJoinUtil::initiateTeleportToReservedServer: x".into());
        left.push("[FLog::Network] Time to disconnect replication data: 0.1".into());
        assert_eq!(log(&left), None);
        left.extend(join());
        assert_eq!(log(&left).unwrap().kind, "Reserved");
        assert_eq!(log(&join()[..4]), None);
        let mut gave_up = join()[..3].to_vec();
        gave_up.push("[FLog::SingleSurfaceApp] leaveUGCGameInternal".into());
        gave_up.push("[FLog::Network] serverId: 128.116.1.2|5".into());
        assert_eq!(log(&gave_up), None);
    }

    #[test]
    fn junk_does_no_harm() {
        for line in ["", ",,,", "2026,1,2,3 x", "2026-01-02T03:04:05.678Z,1,2 short", "Ж, ж"] {
            assert_eq!(entry(line), None, "{line}");
        }
        assert_eq!(log(&["[FLog::Output] ! Joining game 'x' place 99999999999999999999999 at ".into()]), None);
        assert_eq!(read(&[0xff, 0xfe, b'\n', b'x'][..]), None);
        assert!(is_player_log("0.600.0_20260102T030405Z_Player_AB12_last.log", false) && !is_player_log("0.600_Studio_last.log", false));
        assert!(is_player_log("0.6_Player_AB_last.log", true) && !is_player_log("crash.txt", true));
    }
}
