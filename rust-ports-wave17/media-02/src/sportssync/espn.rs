//! ESPN's public data: the leagues, loading, and values that every screen reads.
use crate::shared::{cached_for, list, picture, show};
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://site.api.espn.com/apis/site/v2/sports";
const WEB: &str = "https://site.web.api.espn.com/apis";
const ORDER: &str = "sort=playoffseed:asc,points:desc,gamesplayed:asc";
/// How long scores are reused, so that going back does not load them again.
const LIVE: Duration = Duration::from_secs(10);
const SLOW: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct League {
    pub sport: &'static str,
    pub id: &'static str,
}

const LEAGUES: [(&str, &str); 14] = [
    ("hockey", "nhl"),
    ("basketball", "nba"),
    ("basketball", "wnba"),
    ("basketball", "mens-college-basketball"),
    ("basketball", "womens-college-basketball"),
    ("football", "nfl"),
    ("football", "college-football"),
    ("baseball", "mlb"),
    ("racing", "f1"),
    ("soccer", "ENG.1"),
    ("soccer", "uefa.champions"),
    ("soccer", "ESP.1"),
    ("soccer", "GER.1"),
    ("soccer", "ITA.1"),
];

pub fn league(id: &str) -> Option<League> {
    LEAGUES.iter().find(|(_, known)| *known == id).map(|(sport, id)| League { sport, id })
}

impl League {
    pub fn races(self) -> bool {
        self.sport == "racing"
    }

    fn base(self) -> String {
        format!("{SITE}/{}/{}", self.sport, self.id)
    }

    pub fn page(self) -> String {
        format!("https://www.espn.com/{}", self.id)
    }

    /// Stands in where a team or an article has no picture.
    pub fn logo(self) -> String {
        format!("https://a.espncdn.com/combiner/i?img=/i/teamlogos/leagues/500/{}.png&w=100&h=100&transparent=true", self.id)
    }

    /// `days` is a day, a year or nothing for the current games.
    pub async fn scoreboard(self, days: &str, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/scoreboard?dates={days}", self.base()), LIVE, fresh, super::games::read).await
    }

    pub async fn standings(self, whole: bool, fresh: bool) -> Result<Arc<Value>, String> {
        let level = if whole { "level=1&" } else { "" };
        let url = format!("{WEB}/v2/sports/{}/{}/standings?{level}{ORDER}", self.sport, self.id);
        load(url, SLOW, fresh, super::standings::read).await
    }

    pub async fn articles(self, most: u16, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/news?limit={most}", self.base()), SLOW, fresh, super::news::read_articles).await
    }

    pub async fn injuries(self, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/injuries", self.base()), SLOW, fresh, super::news::read_injuries).await
    }

    pub async fn transactions(self, most: u16, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/transactions?limit={most}", self.base()), SLOW, fresh, super::news::read_transactions).await
    }

    pub async fn team(self, team: &str, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/teams/{}", self.base(), id(team)?), SLOW, fresh, super::team::read).await
    }

    pub async fn roster(self, team: &str, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/teams/{}/roster", self.base(), id(team)?), SLOW, fresh, super::team::read_roster).await
    }

    pub async fn schedule(self, team: &str, fresh: bool) -> Result<Arc<Value>, String> {
        load(format!("{}/teams/{}/schedule", self.base(), id(team)?), LIVE, fresh, super::games::read).await
    }

    pub async fn game(self, game: &str, fresh: bool) -> Result<Arc<Value>, String> {
        let url = format!("{WEB}/site/v2/sports/{}/{}/summary?event={}", self.sport, self.id, id(game)?);
        load(url, LIVE, fresh, super::game::read).await
    }
}

pub async fn article(article: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("https://content.core.api.espn.com/v1/sports/news/{}", id(article)?);
    load(url, SLOW, fresh, super::news::read_article).await
}

/// Loads an answer and keeps only what `read` takes from it, because answers are up to a few MB.
async fn load(url: String, age: Duration, fresh: bool, read: fn(&Value) -> Value) -> Result<Arc<Value>, String> {
    cached_for(&url, if fresh { Duration::ZERO } else { age }, async {
        let answer = web::Request::get(&url).limit(16 * 1024 * 1024).timeout(18).json().await?;
        if !answer.is_object() {
            return Err("ESPN sent an answer that Tezbar does not understand".into());
        }
        Ok(read(&answer))
    })
    .await
}

/// An id that is safe inside an address.
fn id(raw: &str) -> Result<&str, String> {
    let plain = !raw.is_empty() && raw.len() <= 40 && raw.chars().all(|c| c.is_ascii_alphanumeric());
    plain.then_some(raw).ok_or_else(|| "ESPN gave no details for this entry".into())
}

/// The address of the first entry of a list of links or pictures.
pub fn first_href(links: &Value) -> &str {
    list(links).first().map(|link| ui::text(link, "href")).unwrap_or_default()
}

pub fn first_picture(pictures: &Value) -> String {
    picture(first_href(pictures))
}

/// A number or text, also when it is wrapped as `{"displayValue": …}`.
pub fn shown(value: &Value) -> String {
    show(if value.is_object() { &value["displayValue"] } else { value })
}

/// ESPN leaves out the seconds: `2026-12-25T17:00Z`.
pub fn time(raw: &str) -> Option<DateTime<Utc>> {
    let exact = DateTime::parse_from_rfc3339(raw).ok().map(|time| time.to_utc());
    exact.or_else(|| Some(NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%MZ").ok()?.and_utc()))
}

fn local(raw: &str, format: &str) -> Option<String> {
    Some(time(raw)?.with_timezone(&Local).format(format).to_string())
}

pub fn day(raw: &str) -> String {
    local(raw, "%b %-d, %Y").unwrap_or_else(|| "Date unknown".into())
}

pub fn clock(raw: &str) -> String {
    local(raw, "%H:%M").unwrap_or_else(|| "Time unknown".into())
}

pub fn short_day(raw: &str) -> String {
    local(raw, "%b %-d").unwrap_or_else(|| "date unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn leagues_belong_to_one_sport() {
        assert_eq!(league("wnba"), Some(League { sport: "basketball", id: "wnba" }));
        assert_eq!((league(""), league("NBA"), league("../nba")), (None, None, None));
        assert!(league("f1").is_some_and(League::races));
    }

    #[test]
    fn ids_cannot_leave_their_place_in_the_address() {
        assert_eq!(id("401909834"), Ok("401909834"));
        for bad in ["", "../x", "1?a=b", "1/2", "é", &"1".repeat(41)] {
            assert!(id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn times_are_read_with_and_without_seconds() {
        assert_eq!(time("2026-12-25T17:00Z"), time("2026-12-25T17:00:00Z"));
        assert_eq!(time("2026-12-25T17:00Z"), time("2026-12-25T18:00:00+01:00"));
        assert_eq!((time(""), time("2026-02-30T17:00Z"), time("завтра")), (None, None, None));
        assert_eq!((day("x"), clock("x")), ("Date unknown".into(), "Time unknown".into()));
        assert_eq!(day("2026-06-15T12:00Z"), "Jun 15, 2026");
    }

    #[test]
    fn scores_come_in_three_forms() {
        assert_eq!([shown(&json!("3")), shown(&json!(3)), shown(&json!({"value": 3.0, "displayValue": "3"})), shown(&json!(null))], ["3", "3", "3", ""]);
    }
}
