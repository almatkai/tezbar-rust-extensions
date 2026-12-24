//! A search engine with suggestions: the screen of Bing Search, Brave Search and Ecosia Search.
//!
//! The typed text always has its own row, so searching works even when the suggestions do not.
use crate::{browsers, history, kit};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "history";

pub enum History {
    Off,
    /// Only until the command is closed.
    Session,
    /// In a file, when this preference is on.
    Preference(&'static str),
}

pub struct Engine {
    pub name: &'static str,
    pub search: fn(&str) -> String,
    pub suggest: fn(&str) -> String,
    /// The suggestions in an answer, or `None` when it has another shape.
    pub parse: fn(&Value) -> Option<Vec<String>>,
    pub history: History,
    /// Offer to open a result in one of these browsers.
    pub browsers: &'static [&'static str],
    /// With this preference off, a typed web address opens instead of being searched.
    pub address_preference: Option<&'static str>,
}

impl Engine {
    fn stores(&self, payload: &Value) -> bool {
        matches!(self.history, History::Preference(name) if payload["preferences"][name] != false)
    }

    /// Where the typed text leads, and the host name when it is a web address of its own.
    fn target(&self, payload: &Value, typed: &str) -> (String, Option<String>) {
        if self.address_preference.is_some_and(|name| payload["preferences"][name] != true) {
            let link = web::safe_link(typed).filter(|_| !typed.contains(' '));
            let host = link.as_deref().and_then(|link| url::Url::parse(link).ok()?.host_str().map(str::to_owned));
            if let (Some(link), Some(host)) = (link, host) {
                return (link, Some(host));
            }
        }
        ((self.search)(typed), None)
    }

    async fn fetch(&self, typed: &str) -> Result<Value, kit::Fault> {
        let reply = web::Request::get((self.suggest)(typed)).follow().timeout(8).send().await?.success()?;
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(json!([]));
        }
        let found = (self.parse)(&kit::lenient_json(&reply)?);
        let found = found.ok_or_else(|| format!("{} answered in an unknown format", self.name))?;
        let mut kept: Vec<String> = vec![];
        for text in found {
            let text = ui::clean_line(&text, 900);
            if !text.is_empty() && !text.contains('\u{fffd}') && !kept.contains(&text) && kept.len() < 50 {
                kept.push(text);
            }
        }
        Ok(json!(kept))
    }

    async fn load(&self, state: &mut Value) {
        let typed = ui::text(state, "query").to_owned();
        let found = if typed.is_empty() { Ok(json!([])) } else { self.fetch(&typed).await };
        kit::keep(state, "suggestions", found);
    }

    /// `kind` is the group, which starts the row's id, and the icon.
    fn row(&self, view: &mut ui::View, kind: (&str, &str), entry: &Value, subtitle: &str) -> Value {
        let (group, icon) = kind;
        let (query, link) = (ui::text(entry, "query"), ui::text(entry, "url"));
        let mut ids = vec![view.action("Open in Browser", "go", entry.clone())];
        for browser in self.browsers {
            ids.push(view.action(&format!("Open in {browser}"), "go-in", json!({"entry": entry, "browser": browser})));
        }
        ids.push(view.action("Copy URL", "copy", link));
        ids.push(view.action("Copy Text", "copy", query));
        if group == "history" {
            ids.push(kit::danger(view, "Remove from History", "forget", query));
        }
        kit::row(&format!("{group}:{query}"), icon, query, subtitle, ids)
    }

    fn draw(&self, payload: &Value, state: &mut Value) -> Value {
        let mut view = ui::View::default();
        let typed = ui::text(state, "query").to_owned();
        let lower = typed.to_lowercase();
        let past = history::read(&state["history"]);
        let about = format!("Search {}", self.name);
        let mut sections = vec![];
        if !typed.is_empty() {
            let (link, host) = self.target(payload, &typed);
            let subtitle = host.as_ref().map_or_else(|| about.clone(), |host| format!("Open {host}"));
            let icon = if host.is_some() { "Link" } else { "MagnifyingGlass" };
            // A search from the history that is typed again can be removed from here as well.
            let group = if past.iter().any(|item| item["query"] == *typed) { "history" } else { "typed" };
            let entry = json!({"query": typed, "url": link});
            sections.push(ui::section("Your Text", vec![self.row(&mut view, (group, icon), &entry, &subtitle)]));
        }
        let matching: Vec<_> = past
            .iter()
            .filter(|item| item["query"] != *typed && ui::text(item, "query").to_lowercase().contains(&lower))
            .take(if typed.is_empty() { 100 } else { 20 })
            .collect();
        let suggested: Vec<_> = kit::list(&state["suggestions"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| *text != typed && !matching.iter().any(|item| item["query"] == **text))
            .map(|text| json!({"query": text, "url": (self.search)(text)}))
            .collect();
        if !matching.is_empty() {
            let rows = matching.iter().map(|item| self.row(&mut view, ("history", "Clock"), item, "Searched before"));
            sections.push(ui::section("History", rows.collect()));
        }
        if !suggested.is_empty() {
            let rows = suggested.iter().map(|item| self.row(&mut view, ("suggestion", "MagnifyingGlass"), item, &about));
            sections.push(ui::section("Suggestions", rows.collect()));
        }
        if state["fault"].is_object() {
            let ids = kit::fault_actions(&mut view, &state["fault"]);
            let reason = ui::text(&state["fault"], "message");
            let row = kit::row("fault", "Warning", "Suggestions are not available", reason, ids);
            sections.push(ui::section("Suggestions", vec![row]));
        }
        if sections.is_empty() {
            sections.push(ui::empty("List.EmptyView", &about, "Type to see suggestions", &[]));
        }
        let mut props = kit::own_search(&about, &typed);
        if !past.is_empty() {
            props["actionIds"] = json!([kit::danger(&mut view, "Clear All History", "clear", Value::Null)]);
        }
        kit::finish(view, state, &about, ui::node("List", props, sections))
    }

    /// Notes a search that was opened.
    async fn remember(&self, ctx: &ExtensionContext, payload: &Value, state: &mut Value, entry: Value) -> CoreResult {
        if !matches!(self.history, History::Off) {
            let mut items = history::read(&state["history"]);
            history::put(&mut items, entry.clone());
            state["history"] = json!({"items": items});
        }
        if self.stores(payload) && history::change(ctx, STORE, move |items| history::put(items, entry)).await.is_err() {
            return Ok(ui::toast("Opened, but the search history could not be saved", "", false));
        }
        Ok(sdk::unchanged())
    }

    async fn act(&self, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
        let (verb, data) = ui::route(state, payload).unwrap_or_default();
        if let Some(reply) = kit::common(ctx, &verb, &data).await {
            return reply;
        }
        match verb.as_str() {
            "go" => {
                ui::open_url(ctx, ui::text(&data, "url")).await?;
                return self.remember(ctx, payload, state, data).await;
            }
            "go-in" => {
                let entry = data["entry"].clone();
                browsers::open(ctx, ui::text(&data, "browser"), ui::text(&entry, "url")).await?;
                return self.remember(ctx, payload, state, entry).await;
            }
            "forget" => {
                let query = data.as_str().unwrap_or_default().to_owned();
                let mut items = history::read(&state["history"]);
                history::remove(&mut items, &query);
                if self.stores(payload) {
                    items = history::change(ctx, STORE, move |items| history::remove(items, &query)).await?;
                }
                state["history"] = json!({"items": items});
                return Ok(kit::with_notice(self.draw(payload, state), "Removed from the history", true));
            }
            "clear" => {
                let question = "This removes every search in the history.";
                if !kit::confirm(ctx, &format!("Clear the {} history?", self.name), question, "Clear").await? {
                    return Ok(sdk::unchanged());
                }
                history::clear(ctx, STORE).await?;
                state["history"] = Value::Null;
                return Ok(kit::with_notice(self.draw(payload, state), "The search history is empty now", true));
            }
            "refresh" => self.load(state).await,
            _ => {}
        }
        Ok(self.draw(payload, state))
    }

    pub async fn handle(&self, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
        match op {
            kit::RUN => {
                *state = json!({"query": kit::searched_text(payload)});
                if self.stores(payload) {
                    state["history"] = json!({"items": history::load(ctx, STORE).await});
                }
                self.load(state).await;
            }
            kit::SEARCH => {
                state["query"] = json!(kit::searched_text(payload));
                if state["query"] != "" {
                    kit::typing_pause().await;
                }
                self.load(state).await;
            }
            kit::ACT => return self.act(ctx, payload, state).await,
            _ => return Ok(sdk::unchanged()),
        }
        Ok(self.draw(payload, state))
    }
}
