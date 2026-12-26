//! "Play <title> [on <app>]". The ways, from the best to the last:
//!
//! 1. A link of the streaming service, found by JustWatch.
//! 2. Netflix ignores links on an Apple TV and Spotify does as well, so their own search is used.
//! 3. The search of the Apple TV.
//! 4. The app is opened, and the rest is up to the user.
//!
//! A request for YouTube names the video by YouTube's own search instead. A search is steered by
//! the one thing an Apple TV tells about its screen: whether a text field has the focus.
use super::{
    apps::{self, Installed, Known},
    fault,
    link::{wait, Link, Trouble},
    lookup::{self, Offer, Title},
    playing::Watch,
    Buttons,
};
use crate::kit::Fault;
use tezbar_extension_sdk::ExtensionContext;

/// tvOS takes quick presses for one long press.
const GAP: u64 = 800;

/// How far to go, from the settings.
#[derive(Clone, Copy, PartialEq)]
pub enum Depth {
    Play,
    Open,
    Type,
}

impl Depth {
    pub fn of(preference: &str) -> Self {
        match preference {
            "open" => Depth::Open,
            "type" => Depth::Type,
            _ => Depth::Play,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Television,
    Netflix,
    Spotify,
}

#[derive(PartialEq)]
enum Reached {
    Nothing,
    Typed,
    Opened,
}

impl Link {
    /// Presses, lets the screen settle, and tells whether a text field has the focus now.
    async fn step(&self, button: u64) -> Result<bool, Trouble> {
        self.press(button, 0).await?;
        wait(GAP).await;
        Ok(self.focused().await)
    }
}

impl Search {
    /// The app whose own search is better than a link.
    fn inside(app: &str) -> Option<Self> {
        match app {
            apps::NETFLIX => Some(Search::Netflix),
            apps::SPOTIFY => Some(Search::Spotify),
            _ => None,
        }
    }

    /// The name of the search, and of the app it is in.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Search::Television => ("Apple TV Search", "Apple TV Search"),
            Search::Netflix => ("Netflix search", "Netflix"),
            Search::Spotify => ("Spotify search", "Spotify"),
        }
    }

    /// Goes to the text field of the search.
    async fn reach(self, link: &Link) -> Result<bool, Trouble> {
        match self {
            Search::Television => {
                link.launch(apps::SEARCH).await?;
                for _ in 0..8 {
                    wait(500).await;
                    if link.focused().await {
                        return Ok(true);
                    }
                }
                // Opened again, the search still shows its last results: the field is above them.
                for _ in 0..3 {
                    if link.step(Buttons::UP).await? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Search::Netflix => {
                if fresh(link, apps::NETFLIX).await? || link.step(Buttons::DOWN).await? {
                    return Ok(true);
                }
                // Down was no use: either this is the choice of profiles, with the last one marked,
                // or a tab of the menu. Select takes the profile, or the tab once more.
                link.step(Buttons::UP).await?;
                link.press(Buttons::SELECT, 0).await?;
                wait(5000).await;
                for _ in 0..2 {
                    link.step(Buttons::UP).await?;
                }
                // Search is left of the tabs. Down enters it, so each stop is tried before moving on
                // and the menu of profiles beside it is never reached.
                for _ in 0..4 {
                    if link.step(Buttons::DOWN).await? {
                        return Ok(true);
                    }
                    link.step(Buttons::UP).await?;
                    link.step(Buttons::LEFT).await?;
                }
                link.step(Buttons::DOWN).await
            }
            Search::Spotify => {
                if fresh(link, apps::SPOTIFY).await? {
                    return Ok(true);
                }
                link.step(Buttons::RIGHT).await?;
                link.step(Buttons::SELECT).await
            }
        }
    }

    /// Opens the first result. False when there is none: Down does not leave the keyboard then.
    async fn open(self, link: &Link) -> Result<bool, Trouble> {
        if link.step(Buttons::DOWN).await? {
            return Ok(false);
        }
        let way: &[u64] = match self {
            // A row of apps to search in comes before the results.
            Search::Television => &[Buttons::DOWN],
            // Left twice always ends in the list of genres, and right of it is the first result.
            Search::Netflix => &[Buttons::LEFT, Buttons::LEFT, Buttons::RIGHT],
            // A row of filters comes first, then the results from the left.
            Search::Spotify => &[Buttons::DOWN, Buttons::LEFT, Buttons::LEFT, Buttons::LEFT],
        };
        for button in way {
            link.step(*button).await?;
        }
        link.press(Buttons::SELECT, 0).await?;
        Ok(true)
    }

    async fn run(self, link: &Link, title: &str, depth: Depth) -> Result<Reached, Trouble> {
        let mut typed = false;
        for _ in 0..2 {
            // The focus can slip away while the text is sent, so the field is read once more.
            typed = self.reach(link).await? && link.enter(title).await? && link.typed().await?.as_deref() == Some(title);
            if typed {
                break;
            }
        }
        if !typed {
            return Ok(Reached::Nothing);
        }
        if depth == Depth::Type {
            return Ok(Reached::Typed);
        }
        // Nothing tells when the results are there.
        wait(2000).await;
        Ok(if self.open(link).await? { Reached::Opened } else { Reached::Typed })
    }
}

/// Opens an app at its beginning, or on the text field it was left at. Back leaves an app from any
/// depth, and more of them on the home screen do nothing.
async fn fresh(link: &Link, app: &str) -> Result<bool, Trouble> {
    link.launch(app).await?;
    wait(3500).await;
    if link.focused().await {
        return Ok(true);
    }
    for _ in 0..6 {
        link.press(Buttons::MENU, 0).await?;
        wait(600).await;
    }
    link.launch(app).await?;
    wait(3500).await;
    Ok(false)
}

/// Opens a link. For links that are not of the web, tvOS asks first, with "Open" marked.
async fn follow(link: &Link, url: &str) -> Result<(), Trouble> {
    link.launch(url).await?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        wait(2000).await;
        link.press(Buttons::SELECT, 0).await?;
    }
    Ok(())
}

/// What is asked for, and what was found out about it.
struct Request<'a> {
    link: &'a Link,
    watch: Watch<'a>,
    installed: Installed,
    title: &'a str,
    named: Option<&'a str>,
    depth: Depth,
}

/// Plays a title and says what happened.
pub async fn play(ctx: &ExtensionContext, title: &str, named: Option<&str>, preferences: &serde_json::Value) -> Result<String, Fault> {
    let sorry = |message: String| Fault::titled("Couldn't Play That", message);
    let app = named.and_then(|named| Installed::default().find(named)).map(|app| app.id);
    let channel = lookup::channel(title);
    if channel.is_some() || app.as_deref() == Some(apps::YOUTUBE) {
        let video = match &channel {
            Some(channel) => lookup::latest_video(channel).await,
            None => lookup::top_video(title).await,
        };
        if let Some(id) = video {
            let shown = lookup::describe(&id).await;
            let (link, device) = super::connect(ctx).await?;
            return youtube(&link, &id, &shown).await.map_err(|trouble| fault(trouble, &device));
        }
        if let Some(channel) = channel {
            return Err(sorry(format!("Couldn't find a YouTube channel called “{channel}”.")));
        }
    }
    // JustWatch knows no music. Without an answer from it, the searches are left.
    let found = if app.as_deref() == Some(apps::SPOTIFY) { None } else { lookup::title(ctx, title, tezbar_port_kit::ui::text(preferences, "country")).await };
    let depth = Depth::of(tezbar_port_kit::ui::text(preferences, "searchAutomation"));
    let (link, device) = super::connect(ctx).await?;
    let installed = super::installed(ctx, &link).await;
    let wrong = |trouble| fault(trouble, &device);
    let watch = Watch::start(&link).await.map_err(wrong)?;
    let mut request = Request { link: &link, watch, installed, title: found.as_ref().map_or(title, |found| &found.name), named, depth };
    let result = request.run(found.as_ref()).await.map_err(wrong)?;
    result.ok_or_else(|| sorry(format!("Couldn't find “{title}” or a matching app. Try “play {title} on Netflix”.")))
}

async fn youtube(link: &Link, id: &str, shown: &str) -> Result<String, Trouble> {
    let mut watch = Watch::start(link).await?;
    follow(link, &apps::video(id)).await?;
    let playing = watch.started(12_000, Some(apps::YOUTUBE), false).await;
    Ok(if playing.is_some() { format!("Playing {shown} on YouTube") } else { format!("Opened {shown} on YouTube, but it didn't start playing.") })
}

impl Request<'_> {
    async fn started(&mut self, milliseconds: u64, app: Option<&str>, anonymous: bool) -> Option<String> {
        let state = self.watch.started(milliseconds, app, anonymous).await?;
        Some(format!("Playing {}", state.describe(&self.installed, Some(self.title))))
    }

    /// `None` when neither the title nor an app for it was found.
    async fn run(&mut self, found: Option<&Title>) -> Result<Option<String>, Trouble> {
        let offer = found.and_then(|found| found.best(&self.installed, self.named));
        let app = offer.and_then(|offer| self.installed.plays(&offer.provider));
        // Another service than the named one is never opened without a word.
        let wanted = self.named.is_none_or(|named| offer.is_some_and(|offer| offer.is_in(named, &self.installed)));
        let named = self.named.and_then(|named| self.installed.find(named));
        let target = named.as_ref().map(|app| app.id.clone()).or(app.filter(|_| wanted).map(|app| app.id.to_owned()));
        let inside = target.as_deref().filter(|_| wanted || offer.is_none()).and_then(Search::inside);
        if let (Some(offer), true, None) = (offer, wanted, inside) {
            if let Some(said) = self.by_link(offer, app).await? {
                return Ok(Some(said));
            }
        }
        let shown = self.title;
        let place = offer.map_or(String::new(), |offer| format!(" ({} on {})", if wanted { "it's" } else { "in your region it's" }, offer.service));
        let search = inside.unwrap_or(Search::Television);
        let (search_name, app_name) = search.names();
        let player = target.as_deref().filter(|_| inside.is_some());
        Ok(match search.run(self.link, shown, self.depth).await? {
            Reached::Opened if self.depth == Depth::Play => {
                // Some results start by themselves. On a page, Play is marked; pressed while
                // something plays it would pause, so that is checked first.
                let mut said = self.started(3000, player, inside.is_some()).await;
                if said.is_none() {
                    self.link.press(Buttons::SELECT, 0).await?;
                    said = self.started(12_000, player, inside.is_some()).await;
                }
                let place = if inside.is_some() { format!(" in {app_name}") } else { place };
                Some(said.unwrap_or_else(|| format!("Pressed Play on “{shown}”{place}, but it didn't start playing. Check the TV.")))
            }
            Reached::Opened if inside.is_some() => Some(format!("Opened “{shown}” in {app_name}")),
            Reached::Opened => Some(format!("Opened “{shown}”{place}. Pick your streaming app on the title page.")),
            Reached::Typed => {
                let place = if inside.is_some() { String::new() } else { place };
                Some(format!("Typed “{shown}” into {search_name}{place}. Pick the result on screen."))
            }
            Reached::Nothing => match target {
                Some(target) => {
                    self.link.launch(&target).await?;
                    let name = named.map(|app| app.name).or(offer.map(|offer| offer.service.clone())).unwrap_or_else(|| "the app".into());
                    Some(format!("Opened {name}. Search for “{shown}” there."))
                }
                None => None,
            },
        })
    }

    /// `None` when the Apple TV follows none of the links.
    async fn by_link(&mut self, offer: &Offer, app: Option<&Known>) -> Result<Option<String>, Trouble> {
        // Something that has to be bought is only shown.
        let play = self.depth == Depth::Play && offer.included();
        let adapted = |url: &str| app.map_or_else(|| url.to_owned(), |app| app.link(url));
        let direct = offer.direct.as_deref().filter(|_| play).map(adapted);
        let is_direct = direct.is_some();
        for (index, url) in direct.into_iter().chain([adapted(&offer.url)]).enumerate() {
            match follow(self.link, &url).await {
                Err(Trouble::Refused(_)) => continue,
                other => other?,
            }
            let opened = format!("Opened {} in {}", self.title, offer.service);
            if !play {
                return Ok(Some(if offer.included() { opened } else { format!("{opened}. It's available to buy or rent there.") }));
            }
            let id = app.map(|app| app.id);
            if let Some(said) = self.started(10_000, id, false).await {
                return Ok(Some(said));
            }
            // An app that was closed may ask for the profile first, with the last one marked. After
            // a link of the web, the page of the show then has Play marked.
            let presses = if app.is_some_and(Known::resumes) { if is_direct && index == 0 { 1 } else { 2 } } else { 0 };
            for _ in 0..presses {
                self.link.press(Buttons::SELECT, 0).await?;
                if let Some(said) = self.started(10_000, id, false).await {
                    return Ok(Some(said));
                }
            }
            return Ok(Some(format!("{opened}, but it didn't start playing. It may need a profile or a sign-in.")));
        }
        Ok(None)
    }
}
