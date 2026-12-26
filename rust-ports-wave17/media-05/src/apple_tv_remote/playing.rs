//! What the Apple TV plays, from the reports it sends to a client that asked for them. This is how
//! a command knows that a show really started, without seeing the picture.
use super::{
    apps::Installed,
    link::{pace, Link, Trouble},
    opack::Op,
    plist::Archive,
};
use std::time::Duration;
use tokio::{
    sync::broadcast::{error::{RecvError, TryRecvError}, Receiver},
    time::{timeout_at, Instant},
};

const REPORT: &str = "NowPlayingInfo";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    /// Missing when the app reports nothing about itself, as Netflix does.
    pub app: Option<String>,
    pub title: Option<String>,
    pub playing: bool,
    /// Seconds from the beginning.
    pub position: Option<f64>,
}

impl Playing {
    fn same(&self, other: &Playing) -> bool {
        self.app == other.app && self.title == other.title
    }

    /// "The Boys in Prime Video, 24:37 in". Some apps report the title of the episode, so a known
    /// title of the show comes first.
    pub fn describe(&self, installed: &Installed, show: Option<&str>) -> String {
        let paused = if self.playing { "" } else { ", paused" };
        let Some(app) = &self.app else {
            let named = self.title.as_deref().or(show).map_or("something the app doesn't name".into(), |title| format!("“{title}”"));
            return named + paused;
        };
        let title = show.or(self.title.as_deref()).unwrap_or("Something");
        let mut line = format!("{title} in {}", installed.name(app).unwrap_or(app));
        if let (Some(show), Some(episode)) = (show, &self.title) {
            if !episode.to_lowercase().contains(&show.to_lowercase()) {
                line = format!("{line} ({episode})");
            }
        }
        // A day is longer than anything one watches.
        let seconds = self.position.filter(|at| (60.0..86_400.0).contains(at)).map(|at| at as u64);
        match seconds {
            Some(at) if self.playing => format!("{line}, {}:{:02} in", at / 60, at % 60),
            Some(at) => format!("{line}, paused at {}:{:02}", at / 60, at % 60),
            None => line + paused,
        }
    }
}

/// Seconds since the beginning of 2001, by which tvOS stamps positions.
fn now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0 - 978_307_200.0
}

/// The report, or nothing when the record is empty. The outer `None` is an unreadable message.
fn read(content: &Op, now: f64) -> Option<Option<Playing>> {
    let archive = Archive::open(content.get("NowPlayingInfoKey").bytes()?);
    let Some((archive, rate)) = archive.and_then(|archive| archive.number(&["root", "playbackRate"]).map(|rate| (archive, rate))) else { return Some(None) };
    let offset = archive.number(&["root", "metadata", "timeOffset"]);
    let since = archive.number(&["root", "metadata", "timestamp"]).map_or(0.0, |at| (now - at) * rate);
    Some(Some(Playing {
        app: archive.text(&["root", "metadata", "bundleID"]),
        title: archive.text(&["root", "metadata", "title"]),
        playing: rate > 0.0,
        position: offset.map(|offset| offset + since),
    }))
}

/// Follows the reports of one connection from the moment it is made.
pub struct Watch<'a> {
    link: &'a Link,
    reports: Receiver<(String, Op)>,
    /// What played at the beginning, and whether that has stopped or changed since.
    pub before: Option<Playing>,
    changed: bool,
}

impl<'a> Watch<'a> {
    pub async fn start(link: &'a Link) -> Result<Self, Trouble> {
        let mut watch = Self { link, reports: link.events(), before: None, changed: false };
        link.interest(REPORT).await?;
        watch.before = watch.next(1000, |_, _| true).await;
        watch.changed = false;
        Ok(watch)
    }

    async fn state(&self, content: &Op) -> Option<Playing> {
        match read(content, now())? {
            Some(playing) => Some(playing),
            None => {
                // An empty record says nothing; the controls at least tell whether a player is active.
                let status = self.link.request("FetchMediaControlStatus", Op::map([])).await.ok();
                let flags = status.and_then(|status| status.get("_c").get("MediaControlFlags").int()).unwrap_or(0);
                Some(Playing { playing: flags > 0, ..Playing::default() })
            }
        }
    }

    fn note(&mut self, state: &Playing) {
        self.changed |= !state.playing || self.before.as_ref().is_none_or(|before| !before.same(state));
    }

    /// The first report that fits, or nothing after this time. The second argument of `fits` tells
    /// whether the player of the beginning has stopped or changed.
    pub async fn next(&mut self, milliseconds: u64, fits: impl Fn(&Playing, bool) -> bool) -> Option<Playing> {
        // Reports that came in while the television was being steered.
        loop {
            match self.reports.try_recv() {
                Ok((name, content)) if name == REPORT => {
                    if let Some(state) = self.state(&content).await {
                        self.note(&state);
                    }
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        // The lower limit matters only for tests, which run everything else faster.
        let end = Instant::now() + pace(milliseconds).max(Duration::from_millis(400));
        self.link.request("FetchCurrentNowPlayingInfoEvent", Op::map([])).await.ok();
        loop {
            match timeout_at(end, self.reports.recv()).await {
                Ok(Ok((name, content))) if name == REPORT => {
                    if let Some(state) = self.state(&content).await {
                        self.note(&state);
                        if fits(&state, self.changed) {
                            return Some(state);
                        }
                    }
                }
                Ok(Ok(_) | Err(RecvError::Lagged(_))) => {}
                _ => return None,
            }
        }
    }

    /// Waits until something plays in the `expected` app. Reports of other apps do not count, and
    /// neither does what already played before, unless it has stopped or changed since. Netflix and
    /// Spotify do not name themselves: such reports count only with `anonymous`.
    pub async fn started(&mut self, milliseconds: u64, expected: Option<&str>, anonymous: bool) -> Option<Playing> {
        let before = self.before.clone().filter(|before| before.playing);
        self.next(milliseconds, |state, changed| {
            let place = match (&state.app, expected) {
                (Some(app), Some(expected)) => app == expected,
                (Some(_), None) => true,
                (None, _) => anonymous,
            };
            state.playing && place && (changed || before.as_ref().is_none_or(|before| !before.same(state)))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_in_words() {
        let installed = Installed::from_pairs(vec![("com.amazon.aiv.AIVApp".into(), "Prime Video".into())]);
        let boys = Playing { app: Some("com.amazon.aiv.AIVApp".into()), title: Some("Серия 1 🙂".into()), playing: true, position: Some(1477.9) };
        assert_eq!(boys.describe(&installed, Some("The Boys")), "The Boys in Prime Video (Серия 1 🙂), 24:37 in");
        assert_eq!(Playing { playing: false, ..boys.clone() }.describe(&installed, None), "Серия 1 🙂 in Prime Video, paused at 24:37");
        assert_eq!(Playing { playing: false, position: Some(f64::NAN), app: Some("x.y".into()), title: None }.describe(&installed, None), "Something in x.y, paused");
        assert_eq!(Playing { app: None, title: None, ..boys }.describe(&installed, None), "something the app doesn't name");
    }

    #[test]
    fn a_message_without_a_record() {
        assert_eq!(read(&Op::Null, 0.0), None);
        assert_eq!(read(&Op::map([("NowPlayingInfoKey", vec![1, 2, 3].into())]), 0.0), Some(None));
    }
}
