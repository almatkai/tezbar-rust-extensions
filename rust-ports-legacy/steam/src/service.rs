use regex::Regex;
use reqwest::{header, Client, Response, Url};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
    time::Duration,
};

pub const STORE: &str = "https://store.steampowered.com/";
pub const COMMUNITY: &str = "https://steamcommunity.com/";
const API: &str = "https://api.steampowered.com/";
const MAX_BODY: usize = 10 * 1024 * 1024;

pub fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

pub fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn app_id(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|&id| id > 0 && u32::try_from(id).is_ok())
}

pub fn steam_id(value: &str) -> bool {
    value.len() == 17
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.starts_with("7656")
}

fn vanity(value: &str) -> bool {
    (2..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub enum Profile<'a> {
    Id(&'a str),
    Vanity(&'a str),
}

pub fn profile(input: &str) -> Option<Profile<'_>> {
    let input = input.trim();
    if steam_id(input) {
        return Some(Profile::Id(input));
    }
    if vanity(input) {
        return Some(Profile::Vanity(input));
    }
    let path = input
        .strip_prefix("https://steamcommunity.com/")
        .or_else(|| input.strip_prefix("http://steamcommunity.com/"))?;
    let clean = path.split(['?', '#']).next()?.trim_end_matches('/');
    let (kind, value) = clean.split_once('/')?;
    match kind {
        "profiles" if steam_id(value) => Some(Profile::Id(value)),
        "id" if vanity(value) => Some(Profile::Vanity(value)),
        _ => None,
    }
}

pub fn profile_url(input: &str) -> Option<String> {
    match profile(input)? {
        Profile::Id(id) => Some(format!("{COMMUNITY}profiles/{id}/")),
        Profile::Vanity(id) => Some(format!("{COMMUNITY}id/{id}/")),
    }
}

pub fn plain(html: &str, max: usize) -> String {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<[^>]*>").expect("fixed HTML tag pattern"));
    TAG.replace_all(html, " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

fn community_results(html: &str) -> Vec<Value> {
    static PERSONA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<a class="searchPersonaName" href="([^"]+)">(.+?)</a>"#)
            .expect("Steam persona pattern")
    });
    let mut seen = HashSet::new();
    PERSONA
        .captures_iter(html)
        .filter_map(|parts| {
            let url = profile_url(&parts[1])?;
            let name = plain(&parts[2], 160);
            (!name.is_empty() && seen.insert(url.clone()))
                .then(|| json!({"name":name,"profile":url}))
        })
        .take(20)
        .collect()
}

pub struct Steam {
    client: Client,
    fixture: Option<Url>,
}

impl Steam {
    pub fn new() -> Result<Self, String> {
        let fixture = None;
        #[cfg(feature = "fixture-network")]
        let fixture = if let Ok(input) = std::env::var("TEZBAR_STEAM_FIXTURE") {
            let url = Url::parse(&input).map_err(|_| "Invalid Steam fixture origin")?;
            if url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.port().is_none()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Steam fixture requires a numeric loopback origin".into());
            }
            Some(url)
        } else {
            fixture
        };
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .https_only(fixture.is_none())
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Tezbar Steam Extension")
            .build()
            .map_err(|_| "Could not initialize Steam networking")?;
        Ok(Self { client, fixture })
    }

    fn url(&self, base: &str, path: &str) -> Url {
        self.fixture
            .clone()
            .unwrap_or_else(|| Url::parse(base).expect("fixed Steam origin"))
            .join(path)
            .expect("fixed Steam API path")
    }

    async fn response(&self, request: reqwest::RequestBuilder) -> Result<Response, String> {
        let reply = request.send().await.map_err(|_| "Could not reach Steam")?;
        if reply.status().is_success() {
            return Ok(reply);
        }
        Err(match reply.status().as_u16() {
            401 | 403 => {
                "Steam rejected the request. Check the Web API key and profile visibility.".into()
            }
            429 => "Steam is rate-limiting requests".into(),
            code => format!("Steam returned HTTP {code}"),
        })
    }

    async fn body(&self, mut reply: Response) -> Result<Vec<u8>, String> {
        let mut buffer = Vec::new();
        while let Some(chunk) = reply
            .chunk()
            .await
            .map_err(|_| "Could not read Steam response")?
        {
            if buffer.len() + chunk.len() > MAX_BODY {
                return Err("Steam response exceeds the size limit".into());
            }
            buffer.extend_from_slice(&chunk);
        }
        Ok(buffer)
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, String> {
        let reply = self.response(request).await?;
        serde_json::from_slice(&self.body(reply).await?)
            .map_err(|_| "Steam returned invalid JSON".into())
    }

    async fn get(&self, base: &str, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        self.json(self.client.get(self.url(base, path)).query(params))
            .await
    }

    async fn names(&self, ids: &[u64]) -> HashMap<u64, Value> {
        if ids.is_empty() {
            return HashMap::new();
        }
        let request = json!({"ids":ids.iter().map(|id| json!({"appid":id})).collect::<Vec<_>>(),
            "context":{"language":"english","country_code":"US"},"data_request":{"include_basic_info":true}}).to_string();
        let answer = self
            .get(
                API,
                "IStoreBrowseService/GetItems/v1/",
                &[("input_json", &request)],
            )
            .await
            .unwrap_or_default();
        rows(&answer["response"]["store_items"])
            .filter_map(|item| app_id(&item["appid"]).map(|id| (id, item.clone())))
            .collect()
    }

    pub async fn games(&self, query: &str, preferences: &Value) -> Result<Vec<Value>, String> {
        let answer = self
            .get(
                STORE,
                "api/storesearch/",
                &[("term", query), ("l", "english"), ("cc", "US")],
            )
            .await?;
        let results: Vec<_> = rows(&answer["items"])
            .filter_map(|row| app_id(&row["id"]).map(|id| (id, row)))
            .take(30)
            .collect();
        let hidden_types = [
            "showGames",
            "showSoftware",
            "showDlc",
            "showVideos",
            "showHardware",
        ]
        .iter()
        .any(|key| preferences[key] == false);
        let extra = if hidden_types {
            self.names(&results.iter().map(|(id, _)| *id).collect::<Vec<_>>())
                .await
        } else {
            HashMap::new()
        };
        Ok(results.into_iter().filter_map(|(id,item)| {
            let key = match extra.get(&id).and_then(|row|row["type"].as_i64()) {
                Some(0|4) => "showGames", Some(1|7|8) => "showSoftware", Some(2|6) => "showDlc",
                Some(3) => "showVideos", Some(5) => "showHardware", _ => "",
            };
            if !key.is_empty() && preferences[key] == false { return None; }
            Some(json!({"id":id,"name":plain(text(item,"name"),180),"summary":text(item,"metascore")}))
        }).collect())
    }

    async fn resolve(&self, profile: Profile<'_>, key: &str) -> Result<Option<String>, String> {
        let vanity = match profile {
            Profile::Id(id) => return Ok(Some(id.into())),
            Profile::Vanity(value) => value,
        };
        let answer = self
            .get(
                API,
                "ISteamUser/ResolveVanityURL/v1/",
                &[("key", key), ("vanityurl", vanity)],
            )
            .await?;
        let id = text(&answer["response"], "steamid");
        Ok((answer["response"]["success"] == 1 && steam_id(id)).then(|| id.to_owned()))
    }

    pub async fn owned(&self, input: &str, key: &str) -> Result<Vec<Value>, String> {
        let profile = profile(input)
            .ok_or("Set your Steam ID, profile URL, or custom URL name in extension settings")?;
        let player = self
            .resolve(profile, key)
            .await?
            .ok_or("Steam could not resolve that profile")?;
        let answer = self
            .get(
                API,
                "IPlayerService/GetOwnedGames/v1/",
                &[
                    ("key", key),
                    ("steamid", &player),
                    ("include_appinfo", "1"),
                    ("include_played_free_games", "1"),
                    ("format", "json"),
                ],
            )
            .await?;
        let response = &answer["response"];
        if response["game_count"].is_null() && response["games"].is_null() {
            return Err("Steam did not expose the games for this profile".into());
        }
        Ok(rows(&response["games"]).filter_map(|item| {
            let id = app_id(&item["appid"])?;
            let name = plain(text(item,"name"),180);
            Some(json!({"id":id,"name":name,"minutes":item["playtime_forever"],"recent":item["rtime_last_played"]}))
        }).take(12_000).collect())
    }

    pub async fn charts(&self, weekly: bool) -> Result<Vec<Value>, String> {
        let endpoint = if weekly {
            "ISteamChartsService/GetMostPlayedGames/v1/"
        } else {
            "ISteamChartsService/GetGamesByConcurrentPlayers/v1/"
        };
        let answer = self.get(API, endpoint, &[]).await?;
        let ranked: Vec<_> = rows(&answer["response"]["ranks"])
            .filter_map(|item| app_id(&item["appid"]).map(|id| (id, item)))
            .take(100)
            .collect();
        let ids: Vec<_> = ranked.iter().map(|(id, _)| *id).collect();
        let mut names = HashMap::new();
        for group in ids.chunks(35) {
            names.extend(self.names(group).await);
        }
        Ok(ranked.into_iter().map(|(id,rank)| {
            let name = names.get(&id).map(|entry|plain(text(entry,"name"),180)).unwrap_or_default();
            json!({"id":id,"name":name,"rank":rank["rank"],"players":rank["concurrent_in_game"],"peak":rank["peak_in_game"],"lastRank":rank["last_week_rank"]})
        }).collect())
    }

    pub async fn detail(&self, id: u64) -> Result<Value, String> {
        let id = id.to_string();
        let store_params = [("appids", id.as_str()), ("l", "english"), ("cc", "US")];
        let player_params = [("appid", id.as_str())];
        let (store, players) = tokio::join!(
            self.get(STORE, "api/appdetails", &store_params),
            self.get(
                API,
                "ISteamUserStats/GetNumberOfCurrentPlayers/v1/",
                &player_params
            ),
        );
        let store = store?;
        let detail = &store[&id]["data"];
        if detail.is_null() {
            return Err("Steam did not return store details for this app".into());
        }
        let players = players.unwrap_or_default();
        Ok(
            json!({"name":plain(text(detail,"name"),180),"description":plain(text(detail,"short_description"),1000),
            "price":text(&detail["price_overview"],"final_formatted"),"free":detail["is_free"],
            "released":text(&detail["release_date"],"date"),"players":players["response"]["player_count"]}),
        )
    }

    async fn anonymous_users(&self, query: &str) -> Result<Vec<Value>, String> {
        let session = self
            .response(self.client.get(self.url(COMMUNITY, "")))
            .await?;
        let cookies: Vec<_> = session
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|line| line.split(';').next())
            .collect();
        let id = cookies
            .iter()
            .find_map(|line| line.strip_prefix("sessionid="))
            .filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("Steam Community did not start an anonymous search session")?;
        let answer = self
            .json(
                self.client
                    .get(self.url(COMMUNITY, "search/SearchCommunityAjax"))
                    .header(header::COOKIE, cookies.join("; "))
                    .header(header::REFERER, format!("{COMMUNITY}search/users/"))
                    .query(&[
                        ("text", query),
                        ("filter", "users"),
                        ("sessionid", id),
                        ("steamid_user", "false"),
                        ("page", "1"),
                    ]),
            )
            .await?;
        Ok(community_results(text(&answer, "html")))
    }

    pub async fn users(&self, query: &str, key: &str) -> Result<Vec<Value>, String> {
        if !key.is_empty() {
            if let Some(identifier) = profile(query) {
                if let Some(id) = self.resolve(identifier, key).await? {
                    let answer = self
                        .get(
                            API,
                            "ISteamUser/GetPlayerSummaries/v2/",
                            &[("key", key), ("steamids", &id)],
                        )
                        .await?;
                    if let Some(player) = answer["response"]["players"].get(0) {
                        return Ok(vec![json!({"name":plain(text(player,"personaname"),180),
                            "profile":format!("{COMMUNITY}profiles/{id}/"),"summary":plain(text(player,"gameextrainfo"),180)})]);
                    }
                }
            }
        }
        if query.contains("steamcommunity.com/") || steam_id(query) {
            if let Some(url) = profile_url(query) {
                return Ok(vec![json!({"name":query,"profile":url})]);
            }
        }
        self.anonymous_users(query).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_urls_have_only_the_official_steam_origin() {
        assert_eq!(
            profile_url("https://steamcommunity.com/id/example/?x=y").unwrap(),
            "https://steamcommunity.com/id/example/"
        );
        assert!(profile_url("https://steamcommunity.com.evil.example/id/example").is_none());
    }

    #[test]
    fn parses_community_results_without_external_or_duplicate_links() {
        let html = r#"<a class="searchPersonaName" href="https://steamcommunity.com/id/example">A &amp; B</a>
            <a class="searchPersonaName" href="https://steamcommunity.com/id/example/">Duplicate</a>
            <a class="searchPersonaName" href="https://example.test/id/unsafe">Example</a>"#;
        assert_eq!(
            community_results(html),
            vec![json!({"name":"A & B","profile":"https://steamcommunity.com/id/example/"})]
        );
    }
}
