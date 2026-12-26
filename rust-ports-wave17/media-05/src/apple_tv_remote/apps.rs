//! What is known about apps on an Apple TV: how people call them, which streaming services they
//! play, and which links they understand.

pub const NETFLIX: &str = "com.netflix.Netflix";
pub const SPOTIFY: &str = "com.spotify.client";
pub const YOUTUBE: &str = "com.google.ios.youtube";
pub const SEARCH: &str = "com.apple.TVSearch";
const MAX: &str = "com.wbd.stream";
const TV: &str = "com.apple.TVWatchList";
const PRIME: &str = "com.amazon.aiv.AIVApp";
const DISNEY: &str = "com.disney.disneyplus";

pub struct Known {
    pub name: &'static str,
    pub id: &'static str,
    /// Other names, besides the name itself.
    aliases: &'static [&'static str],
    /// Technical names at JustWatch. A star at the end stands for anything.
    providers: &'static [&'static str],
}

const fn app(name: &'static str, id: &'static str, aliases: &'static [&'static str], providers: &'static [&'static str]) -> Known {
    Known { name, id, aliases, providers }
}

pub const KNOWN: &[Known] = &[
    app("Netflix", NETFLIX, &[], &["netflix*"]),
    app("Disney+", DISNEY, &["disney", "disney plus", "disneyplus"], &["disneyplus"]),
    app("Max", MAX, &["hbo", "hbo max"], &["max", "hbomax"]),
    // Channels inside Prime Video and Apple TV play there as well.
    app("Prime Video", PRIME, &["prime", "amazon", "amazon prime"], &["amazon*"]),
    app("Apple TV", TV, &["apple tv+", "tv app", "apple tv plus"], &["appletv*", "itunes"]),
    app("YouTube", YOUTUBE, &["yt"], &["youtube", "youtubefree", "youtubered"]),
    app("Hulu", "com.hulu.plus", &[], &["hulu"]),
    // One app for the United States and one for other countries; the installed one wins.
    app("Paramount+", "com.cbsvideo.app", &["paramount", "paramount plus"], &["paramountplus*"]),
    app("Paramount+", "com.cbs.canada.app", &["paramount", "paramount plus"], &["paramountplus*"]),
    app("Peacock", "com.peacocktv.peacock", &[], &["peacocktv*"]),
    app("Crunchyroll", "com.crunchyroll.iphone", &[], &["crunchyroll"]),
    app("BBC iPlayer", "uk.co.bbc.iplayer", &["iplayer", "bbc"], &["bbc"]),
    app("Stan", "au.com.stan", &[], &["stan"]),
    app("Binge", "au.com.streamotion.ares.prod", &[], &["binge"]),
    app("ABC iview", "au.net.abc.ABCiView", &["iview", "abc"], &["iview"]),
    app("SBS On Demand", "au.com.sbs.ondemand", &["sbs"], &["sbsondemand"]),
    app("Plex", "com.plexapp.plex", &[], &["plex*"]),
    app("Spotify", SPOTIFY, &[], &[]),
    app("Apple Music", "com.apple.TVMusic", &["music"], &[]),
    app("Twitch", "tv.twitch", &[], &[]),
    app("Settings", "com.apple.TVSettings", &[], &[]),
];

impl Known {
    /// Whether Select goes on to the player after a link: it takes the marked profile, or the Play
    /// button of the page. Checked by the original's author for these apps; in others it could
    /// press something else, such as "Sign Up".
    pub fn resumes(&self) -> bool {
        matches!(self.id, DISNEY | MAX | PRIME)
    }

    /// The form of a link that this app accepts on an Apple TV.
    pub fn link(&self, url: &str) -> String {
        let adapted = match self.id {
            MAX => ["show", "movie"].iter().find_map(|kind| {
                let (_, rest) = url.split_once(&format!("/{kind}/"))?;
                let id = rest.get(..36).filter(|id| id.chars().all(|c| c == '-' || matches!(c, '0'..='9' | 'a'..='f')))?;
                Some(format!("https://play.hbomax.com/{kind}/{id}"))
            }),
            TV => Some(format!("{url}{}action=play", if url.contains('?') { '&' } else { '?' })),
            YOUTUBE => url::Url::parse(url).ok().and_then(|parsed| {
                let id = parsed.query_pairs().find(|(name, _)| name == "v")?.1.into_owned();
                video_id(&id).then(|| video(&id))
            }),
            _ => None,
        };
        adapted.unwrap_or_else(|| url.to_owned())
    }

    fn plays(&self, provider: &str) -> bool {
        self.providers.iter().any(|known| known.strip_suffix('*').map_or(provider == *known, |start| provider.starts_with(start)))
    }
}

pub fn video_id(id: &str) -> bool {
    id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// YouTube on an Apple TV takes only its own kind of address.
pub fn video(id: &str) -> String {
    format!("youtube://www.youtube.com/watch?v={id}")
}

/// The apps on this Apple TV: bundle id and name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Installed(Vec<(String, String)>);

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: String,
    pub name: String,
}

impl Installed {
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        Self(pairs)
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.0
    }

    pub fn name(&self, id: &str) -> Option<&str> {
        self.0.iter().find(|(known, _)| known == id).map(|(_, name)| name.as_str())
    }

    pub fn has(&self, id: &str) -> bool {
        self.name(id).is_some()
    }

    /// The app that plays a service of JustWatch, an installed one if there is a choice.
    pub fn plays(&self, provider: &str) -> Option<&'static Known> {
        let all = || KNOWN.iter().filter(|app| app.plays(provider));
        all().find(|app| self.has(app.id)).or_else(|| all().next())
    }

    /// The app that somebody means by a name or a bundle id. Part of a name counts from three
    /// characters on: opening the wrong app is worse than finding none.
    pub fn find(&self, query: &str) -> Option<Found> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return None;
        }
        let mut known: Vec<&Known> = KNOWN.iter().collect();
        known.sort_by_key(|app| !self.has(app.id));
        let exact = |app: &&&Known| app.id.to_lowercase() == query || app.name.to_lowercase() == query || app.aliases.contains(&query.as_str());
        let of = |app: &&Known| Found { id: app.id.into(), name: app.name.into() };
        let own = |(id, name): &(String, String)| Found { id: id.clone(), name: name.clone() };
        if let Some(app) = known.iter().find(exact) {
            return Some(of(app));
        }
        if let Some(app) = self.0.iter().find(|(id, name)| id.to_lowercase() == query || name.to_lowercase() == query) {
            return Some(own(app));
        }
        if query.chars().count() < 3 {
            return None;
        }
        let part = self.0.iter().find(|(_, name)| name.to_lowercase().contains(&query)).map(own);
        part.or_else(|| known.iter().find(|app| app.name.to_lowercase().contains(&query) || app.aliases.iter().any(|alias| alias.contains(&query))).map(of))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Installed {
        Installed::from_pairs([("com.cbs.canada.app", "Paramount+"), ("ru.kino", "Кинопоиск"), ("x.max", "Maximum Fitness")].map(|(id, name)| (id.into(), name.into())).to_vec())
    }

    #[test]
    fn names_find_apps() {
        let here = installed();
        for (query, id) in [
            (" HBO ", MAX), ("yt", YOUTUBE), ("paramount plus", "com.cbs.canada.app"), ("COM.NETFLIX.netflix", NETFLIX), ("кинопоиск", "ru.kino"), ("поиск", "ru.kino"),
            ("crunchy", "com.crunchyroll.iphone"), ("max", MAX), ("maxi", "x.max"), ("disney+", DISNEY), ("apple tv", TV),
        ] {
            assert_eq!(here.find(query).map(|app| app.id).as_deref(), Some(id), "{query}");
        }
        for query in ["", " ", "x", "ma", "ничего", "🙂"] {
            assert_eq!(here.find(query), None, "{query}");
        }
        assert_eq!(Installed::default().find("paramount").unwrap().id, "com.cbsvideo.app");
    }

    #[test]
    fn services_find_apps() {
        let id = |provider| installed().plays(provider).map(|app| app.id);
        assert_eq!([id("netflixbasicwithads"), id("amazonhbomax"), id("paramountplusessential"), id("max"), id("maximum"), id("")], [Some(NETFLIX), Some(PRIME), Some("com.cbs.canada.app"), Some(MAX), None, None]);
    }

    #[test]
    fn links_are_adapted() {
        let link = |provider: &str, url: &str| Installed::default().plays(provider).unwrap().link(url);
        let id = "0123abcd-0123-0123-0123-0123456789ab";
        assert_eq!(link("max", &format!("https://www.hbomax.com/au/en/show/{id}?x=1")), format!("https://play.hbomax.com/show/{id}"));
        assert_eq!(link("max", "https://www.hbomax.com/movie/к"), "https://www.hbomax.com/movie/к");
        assert_eq!(link("itunes", "https://tv.apple.com/a"), "https://tv.apple.com/a?action=play");
        assert_eq!(link("appletvplus", "https://tv.apple.com/a?b=1"), "https://tv.apple.com/a?b=1&action=play");
        assert_eq!(link("youtube", "https://www.youtube.com/watch?a=1&v=abcdefghi-_"), "youtube://www.youtube.com/watch?v=abcdefghi-_");
        assert_eq!(link("youtube", "https://www.youtube.com/watch?v=a"), "https://www.youtube.com/watch?v=a");
        assert_eq!(link("hulu", "https://hulu.com/a"), "https://hulu.com/a");
    }
}
