//! Social Network Trends: hot topics of six Chinese networks, as a list and in the menu bar.
//!
//! The original asked tenapi.cn for all six, and that service now answers with HTTP 502. Five
//! networks publish their list themselves. Weibo's comes from the open 60s service.
use crate::{
    shared::{self, Step},
    tray::{Menu, Source},
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

const TITLE: &str = "Social Network Trends";
const MENU_ROWS: usize = 10;

struct Network {
    name: &'static str,
    preference: &'static str,
    /// Preferences may be missing; these are the defaults of the manifest.
    default: bool,
    feed: &'static str,
    read: fn(&Value) -> Vec<Trend>,
}

#[derive(Clone, Debug, PartialEq)]
struct Trend {
    name: String,
    link: String,
    hot: String,
}

static NETWORKS: [Network; 6] = [
    Network { name: "WeiBo", preference: "showWeibo", default: true, feed: "https://60s.viki.moe/v2/weibo", read: weibo },
    Network { name: "ZhiHu", preference: "showZhiHu", default: true, feed: "https://api.zhihu.com/topstory/hot-list?limit=50", read: zhihu },
    Network { name: "DouYin", preference: "showDouYin", default: false, feed: "https://www.iesdouyin.com/web/api/v2/hotsearch/billboard/word/", read: douyin },
    Network { name: "BaiDu", preference: "showBaiDu", default: false, feed: "https://top.baidu.com/api/board?platform=wise&tab=realtime", read: baidu },
    Network { name: "TouTiao", preference: "showTouTiao", default: false, feed: "https://www.toutiao.com/hot-event/hot-board/?origin=toutiao_pc", read: toutiao },
    Network { name: "BiliBili", preference: "showBiliBili", default: false, feed: "https://api.bilibili.com/x/web-interface/search/square?limit=50", read: bilibili },
];

// ---- Feeds ----

fn trends(entries: &Value, read: impl Fn(&Value) -> (String, String, String)) -> Vec<Trend> {
    shared::list(entries)
        .iter()
        .take(200)
        .filter_map(|entry| {
            let (name, link, hot) = read(entry);
            let link = web::safe_link(&link)?;
            (!name.is_empty()).then_some(Trend { name, link, hot })
        })
        .collect()
}

fn heat(value: &Value) -> String {
    shared::int(value).filter(|heat| *heat > 0).map(shared::grouped).unwrap_or_default()
}

fn weibo(data: &Value) -> Vec<Trend> {
    trends(&data["data"], |entry| (shared::show(&entry["title"]), ui::text(entry, "link").into(), heat(&entry["hot_value"])))
}

fn zhihu(data: &Value) -> Vec<Trend> {
    trends(&data["data"], |entry| {
        let question = &entry["target"];
        let link = shared::int(&question["id"]).map(|id| format!("https://www.zhihu.com/question/{id}")).unwrap_or_default();
        (shared::show(&question["title"]), link, shared::show(&entry["detail_text"]))
    })
}

fn douyin(data: &Value) -> Vec<Trend> {
    trends(&data["word_list"], |entry| {
        let word = shared::show(&entry["word"]);
        let link = format!("https://www.douyin.com/search/{}", sdk::encode_component(&word));
        (word, link, heat(&entry["hot_value"]))
    })
}

fn baidu(data: &Value) -> Vec<Trend> {
    let content = &data["data"]["cards"][0]["content"];
    // The rows are one level deeper in the version for phones.
    let rows = if content[0]["content"].is_array() { &content[0]["content"] } else { content };
    trends(rows, |entry| (shared::show(&entry["word"]), ui::text(entry, "url").into(), heat(&entry["hotScore"])))
}

fn toutiao(data: &Value) -> Vec<Trend> {
    trends(&data["data"], |entry| {
        // The address in the feed carries a long tracking record.
        let id = shared::show(&entry["ClusterIdStr"]);
        let id = if id.is_empty() { shared::show(&entry["ClusterId"]) } else { id };
        let numeric = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
        let link = if numeric { format!("https://www.toutiao.com/trending/{id}/") } else { String::new() };
        (shared::show(&entry["Title"]), link, heat(&entry["HotValue"]))
    })
}

fn bilibili(data: &Value) -> Vec<Trend> {
    trends(&data["data"]["trending"]["list"], |entry| {
        let word = shared::show(&entry["keyword"]);
        let link = shared::address("https://search.bilibili.com/all", &[("keyword", &word)]);
        let shown = shared::show(&entry["show_name"]);
        (if shown.is_empty() { word } else { shown }, link, heat(&entry["heat_score"]))
    })
}

async fn load(network: &'static Network, fresh: bool) -> Result<Vec<Trend>, String> {
    let data: Arc<Value> = shared::cached(network.feed, shared::age(fresh), async {
        let request = web::Request::get(network.feed).header("Accept", "application/json");
        let data = shared::send(network.name, request).await?.json()?;
        if (network.read)(&data).is_empty() { Err(format!("{} sent no topics", network.name)) } else { Ok(data) }
    })
    .await?;
    Ok((network.read)(&data))
}

type Loaded = (&'static Network, Result<Vec<Trend>, String>);

/// Asks all wanted networks at the same time. One that fails does not hide the others.
async fn load_all(networks: Vec<&'static Network>, fresh: bool) -> Vec<Loaded> {
    let mut jobs = JoinSet::new();
    for (index, network) in networks.into_iter().enumerate() {
        jobs.spawn(async move { (index, network, load(network, fresh).await) });
    }
    let mut done: Vec<_> = jobs.join_all().await;
    done.sort_by_key(|(index, ..)| *index);
    done.into_iter().map(|(_, network, result)| (network, result)).collect()
}

fn wanted(preferences: &Value) -> Vec<&'static Network> {
    NETWORKS.iter().filter(|network| preferences[network.preference].as_bool().unwrap_or(network.default)).collect()
}

// ---- List ----

fn draw(state: &mut Value, preferences: &Value, loaded: &[Loaded], offered: &[&Network]) -> Value {
    let tag = ui::text(&shared::top(state), "tag").to_owned();
    let number = shared::int(&preferences["trendsNumber"]).unwrap_or(20).clamp(1, 50) as usize;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let sections = loaded
        .iter()
        .map(|(network, result)| {
            let rows = match result {
                Ok(trends) => trends
                    .iter()
                    .take(number)
                    .enumerate()
                    .map(|(index, trend)| {
                        let actions = [
                            view.action("Open in Browser", "open", trend.link.as_str()),
                            view.action("Copy Trend Title", "copy", trend.name.as_str()),
                            view.action("Copy Trend Link", "copy", trend.link.as_str()),
                            refresh.clone(),
                            settings.clone(),
                        ];
                        let key = format!("{}-{index}", network.name);
                        let mut row = shared::row(&key, &trend.name, &format!("#{}", index + 1), std::slice::from_ref(&trend.hot), &actions);
                        row["props"]["keywords"] = json!([network.name]);
                        row
                    })
                    .collect(),
                Err(reason) => {
                    vec![shared::row(network.name, &format!("Could not load {}", network.name), reason, &[], &[refresh.clone(), settings.clone()])]
                }
            };
            ui::section(network.name, rows)
        })
        .collect();
    let remember = preferences["rememberTag"] == true;
    let pick = view.callback("set", json!({"$key": "tag", "$save": remember.then_some("tag")}));
    let option = |name: &str| ui::node("List.Dropdown.Item", json!({"value": name, "title": name}), vec![]);
    let options = std::iter::once("All").chain(offered.iter().map(|network| network.name)).map(option).collect();
    let dropdown = ui::node("List.Dropdown", json!({"tooltip": "Trends Tag", "value": tag, "actionId": pick}), options);
    let props = json!({"searchBarPlaceholder": "Search trends", "searchBarAccessory": dropdown, "actionIds": [refresh, settings]});
    shared::finish(state, view, TITLE, ui::node("List", props, sections))
}

async fn list(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let mut tag = "All".to_owned();
    if op == "extension:run-command" && preferences["rememberTag"] == true {
        tag = shared::remembered(ctx, "tag").await;
    }
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "trends", "tag": tag})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    let offered = wanted(preferences);
    if offered.is_empty() {
        let mut view = ui::View::default();
        let settings = view.action("Open Settings", "settings", Value::Null);
        return Ok(shared::notice(state, view, "No Trends", "Every network is off. Turn one on in this command's settings.", &[settings]));
    }
    let tag = ui::text(&shared::top(state), "tag").to_owned();
    // A network that was turned off meanwhile cannot stay chosen.
    let chosen: Vec<_> = match offered.iter().find(|network| network.name == tag) {
        Some(network) => vec![*network],
        None => {
            state["nav"][0]["tag"] = json!("All");
            offered.clone()
        }
    };
    let loaded = load_all(chosen, fresh).await;
    Ok(draw(state, preferences, &loaded, &offered))
}

// ---- Menu bar ----

pub struct Trends;

fn menu(loaded: &[Loaded], with_title: bool) -> Menu {
    let mut menu = Menu::named(TITLE);
    let first = loaded.iter().find_map(|(_, result)| result.as_ref().ok()?.first());
    if let Some(first) = first.filter(|_| with_title) {
        menu.title = shared::shorten(&first.name, 30);
        menu.tooltip = first.name.clone();
    }
    for (network, result) in loaded {
        menu.label(network.name);
        match result {
            Ok(trends) => {
                for (index, trend) in trends.iter().take(MENU_ROWS).enumerate() {
                    let hot = if trend.hot.is_empty() { String::new() } else { format!(" ({})", trend.hot) };
                    menu.action(&format!("{}. {}{hot}", index + 1, shared::shorten(&trend.name, 60)), json!({"open": trend.link}));
                }
            }
            Err(reason) => menu.label(&format!("Could not load: {reason}")),
        }
    }
    if loaded.is_empty() {
        menu.label("Every network is off");
    }
    menu
}

impl Source for Trends {
    const KEY: &'static str = "search-trends-of-social-network-menu-bar";
    const NAME: &'static str = TITLE;
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(preferences: &Value, fresh: bool) -> Menu {
        let loaded = load_all(wanted(preferences), fresh).await;
        menu(&loaded, preferences["showTrendsTitle"].as_bool().unwrap_or(true))
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, ui::text(data, "open")).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        Trends::KEY if op == "extension:run-command" => crate::tray::enable::<Trends>(ctx, &payload["preferences"]).await,
        Trends::KEY => Ok(sdk::unchanged()),
        _ => list(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trend(name: &str, link: &str, hot: &str) -> Trend {
        Trend { name: name.into(), link: link.into(), hot: hot.into() }
    }

    #[test]
    fn every_feed_is_read() {
        assert_eq!(weibo(&json!({"data": [{"title": "热", "hot_value": 1158643, "link": "https://s.weibo.com/weibo?q=1"}, {"title": "x", "link": "javascript:1"}]})),
                   [trend("热", "https://s.weibo.com/weibo?q=1", "1,158,643")]);
        assert_eq!(zhihu(&json!({"data": [{"detail_text": "1898 万热度", "target": {"id": 2119053101558785618u64, "title": "问"}}]})),
                   [trend("问", "https://www.zhihu.com/question/2119053101558785618", "1898 万热度")]);
        assert_eq!(douyin(&json!({"word_list": [{"word": "a/b", "hot_value": 5}, {"hot_value": 4}]})), [trend("a/b", "https://www.douyin.com/search/a%2Fb", "5")]);
        let rows = json!([{"word": "w", "url": "https://m.baidu.com/s?word=w", "isTop": true}]);
        let expected = [trend("w", "https://m.baidu.com/s?word=w", "")];
        assert_eq!(baidu(&json!({"data": {"cards": [{"content": [{"content": rows}]}]}})), expected);
        assert_eq!(baidu(&json!({"data": {"cards": [{"content": rows}]}})), expected);
        assert_eq!(toutiao(&json!({"data": [{"Title": "t", "ClusterIdStr": "77", "HotValue": "14322736"}, {"Title": "u", "ClusterIdStr": "../x"}]})),
                   [trend("t", "https://www.toutiao.com/trending/77/", "14,322,736")]);
        assert_eq!(bilibili(&json!({"data": {"trending": {"list": [{"keyword": "k 1", "show_name": "K", "heat_score": 0}]}}})),
                   [trend("K", "https://search.bilibili.com/all?keyword=k+1", "")]);
    }

    #[test]
    fn odd_feeds_have_no_topics() {
        for network in &NETWORKS {
            for odd in [Value::Null, json!([]), json!({"data": 5, "word_list": "x"}), json!({"data": [{}, 1, null]})] {
                assert!((network.read)(&odd).is_empty(), "{} {odd}", network.name);
            }
        }
    }

    #[test]
    fn the_defaults_match_the_manifest() {
        let names = |preferences: Value| wanted(&preferences).iter().map(|network| network.name).collect::<Vec<_>>();
        assert_eq!(names(Value::Null), ["WeiBo", "ZhiHu"]);
        assert_eq!(names(json!({"showWeibo": false, "showBiliBili": true})), ["ZhiHu", "BiliBili"]);
    }
}
