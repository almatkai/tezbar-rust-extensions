//! OpenCodex Usage: rate-limit windows and token statistics of a running opencodex proxy.
use crate::{
    kit::{self, Panel, Place},
    tray::Menu,
};
use chrono::{Days, Local, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

pub const MENU: &str = "usage-menu-bar";
/// Settings that only the menu-bar command has.
pub const MENU_SETTINGS: &[&str] = &["menuBarProvider", "menuBarWindow", "menuBarShowProvider"];
const TOKEN_FILE: &str = "admin-api-token";
const MAX_ROWS: usize = 100;
const RANGES: &[(&str, &str)] = &[("7d", "Last 7 days"), ("30d", "Last 30 days"), ("all", "All time")];
const SURFACES: &[(&str, &str)] = &[("all", "Everything"), ("codex", "Codex"), ("claude", "Claude"), ("grok", "Grok")];

/// Product names people know, by provider id.
const NAMES: &[(&str, &str)] = &[
    ("anthropic", "Claude"),
    ("anthropic-apikey", "Claude API"),
    ("claude", "Claude"),
    ("openai", "Codex"),
    ("openai-apikey", "OpenAI API"),
    ("codex", "Codex"),
    ("azure-openai", "Azure"),
    ("google", "Google"),
    ("google-vertex", "Vertex AI"),
    ("gemini", "Gemini"),
    ("xai", "xAI"),
    ("grok", "Grok"),
    ("kimi", "Kimi"),
    ("kimi-code", "Kimi"),
    ("moonshot", "Moonshot"),
    ("kiro", "Kiro"),
    ("cursor", "Cursor"),
    ("deepseek", "DeepSeek"),
    ("mistral", "Mistral"),
    ("qwen", "Qwen"),
    ("qwen-cloud", "Qwen"),
    ("zai", "Z.ai"),
    ("openrouter", "OpenRouter"),
    ("groq", "Groq"),
    ("ollama", "Ollama"),
    ("ollama-cloud", "Ollama"),
    ("cerebras", "Cerebras"),
    ("together", "Together"),
    ("fireworks", "Fireworks"),
    ("huggingface", "Hugging Face"),
    ("nvidia", "NVIDIA"),
    ("minimax", "MiniMax"),
    ("vercel-ai-gateway", "Vercel"),
    ("cloudflare-ai-gateway", "Cloudflare"),
    ("gitlab-duo", "GitLab Duo"),
    ("lm-studio", "LM Studio"),
    ("vllm", "vLLM"),
    ("litellm", "LiteLLM"),
    ("kilo", "Kilo"),
    ("replit", "Replit"),
];

struct Server {
    base: String,
    token: String,
    local: bool,
}

struct Problem {
    title: &'static str,
    text: String,
}

fn base_url(preferences: &Value) -> String {
    let text = ui::text(preferences, "baseUrl").trim();
    let text = if text.is_empty() { "127.0.0.1:10100" } else { text };
    let lower = text.to_lowercase();
    let full = if lower.starts_with("http://") || lower.starts_with("https://") { text.to_owned() } else { format!("http://{text}") };
    full.trim_end_matches('/').to_owned()
}

/// Whether the address is this computer. Only then may its own token be used.
fn is_local(base: &str) -> bool {
    let Some(host) = Url::parse(base).ok().and_then(|u| u.host().map(|h| h.to_owned())) else { return false };
    match host {
        url::Host::Domain(name) => name == "localhost" || name.ends_with(".localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_unspecified(),
        url::Host::Ipv6(ip) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback()),
    }
}

/// The token a proxy on this computer keeps for its own management address.
fn local_token() -> Option<String> {
    let named = std::env::var("OPENCODEX_ADMIN_AUTH_TOKEN").ok().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if named.is_some() {
        return named;
    }
    let folder = match std::env::var("OPENCODEX_HOME").ok().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()) {
        Some(path) => match path.strip_prefix('~') {
            Some(rest) => kit::home()?.join(rest.trim_start_matches(['/', '\\'])),
            None => path.into(),
        },
        None => kit::home()?.join(".opencodex"),
    };
    let file = folder.join(TOKEN_FILE);
    let about = std::fs::metadata(&file).ok()?;
    if !about.is_file() || about.len() > 512 {
        return None;
    }
    let token = std::fs::read_to_string(file).ok()?.trim().to_owned();
    (!token.is_empty()).then_some(token)
}

async fn server(preferences: &Value) -> Server {
    let base = base_url(preferences);
    let local = is_local(&base);
    let mut token = ui::text(preferences, "adminToken").trim().to_owned();
    if token.is_empty() && local {
        token = tokio::task::spawn_blocking(local_token).await.ok().flatten().unwrap_or_default();
    }
    Server { base, token, local }
}

impl Server {
    async fn get(&self, path: &str) -> Result<Value, Problem> {
        let away = |text: String| Problem { title: "OpenCodex cannot be reached", text };
        let mut request = web::Request::get(format!("{}{path}", self.base)).allow_http().timeout(if self.local { 2 } else { 10 });
        if !self.token.is_empty() {
            request = request.header("x-opencodex-api-key", self.token.as_str());
        }
        let reply = request.send().await.map_err(|_| away(format!("Nothing answered at {}. Check that the opencodex proxy is running.", self.base)))?;
        if matches!(reply.status, 401 | 403) {
            let text = match (self.token.is_empty(), self.local) {
                (false, _) => "The proxy did not accept the admin token. Check it in the settings.".to_owned(),
                (true, true) => format!("The proxy asks for its admin token. Copy it from the file {TOKEN_FILE} in the .opencodex folder into the settings."),
                (true, false) => "The proxy asks for its admin token. Paste the token of that server into the settings.".to_owned(),
            };
            return Err(Problem { title: "OpenCodex needs an admin token", text });
        }
        let json = reply.header("content-type").is_some_and(|kind| kind.contains("json"));
        let reply = reply.success().map_err(away)?;
        // The proxy shows its dashboard page for addresses it does not know.
        match reply.json() {
            Ok(value) if json => Ok(value),
            _ => Err(away(format!("{} answered, but not like an opencodex proxy. It may be too old, or another program.", self.base))),
        }
    }
}

fn odd(server: &Server) -> Problem {
    Problem { title: "OpenCodex cannot be read", text: format!("{} sent data in an unknown form.", server.base) }
}

struct Snapshot {
    reports: Vec<Value>,
    providers: Vec<Value>,
    default: String,
    usage: Value,
}

async fn snapshot(server: &Server, range: &str, fresh: bool) -> Result<Snapshot, Problem> {
    let quotas = if fresh { "/api/provider-quotas?refresh=1" } else { "/api/provider-quotas" };
    let usage = format!("/api/usage?range={range}");
    // Only the quotas are needed; the rest adds details.
    let (quotas, providers, config, usage) =
        tokio::join!(server.get(quotas), server.get("/api/providers"), server.get("/api/config"), server.get(&usage));
    let quotas = quotas?;
    let reports = quotas["reports"].as_array().ok_or_else(|| odd(server))?;
    let mut reports: Vec<Value> = reports.iter().filter(|r| !ui::text(r, "provider").trim().is_empty()).cloned().collect();
    reports.sort_by(|a, b| highest(&rows(&b["quota"])).total_cmp(&highest(&rows(&a["quota"]))));
    Ok(Snapshot {
        reports,
        providers: providers.ok().and_then(|p| p.as_array().cloned()).unwrap_or_default(),
        default: config.map(|c| ui::text(&c, "defaultProvider").to_owned()).unwrap_or_default(),
        usage: usage.ok().filter(|u| u["error"].is_null()).unwrap_or_default(),
    })
}

#[derive(Clone, Debug, PartialEq)]
struct Window {
    label: String,
    percent: f64,
    /// In milliseconds.
    reset: Option<i64>,
}

fn moment(value: &Value) -> Option<i64> {
    let number = value.as_f64().filter(|n| n.is_finite() && *n > 0.0)?;
    // Some providers send seconds, others milliseconds.
    let ms = if number < 1e12 { number * 1000.0 } else { number };
    (ms < 1e16).then_some(ms as i64)
}

fn rows(quota: &Value) -> Vec<Window> {
    let mut found = vec![];
    let mut add = |label: &str, percent: &Value, reset: &Value| {
        if let Some(percent) = percent.as_f64() {
            found.push(Window { label: ui::clean_line(label, 60), percent, reset: moment(reset) });
        }
    };
    for (label, key) in [("5h", "fiveHour"), ("Weekly", "weekly"), ("Monthly", "monthly")] {
        add(label, &quota[format!("{key}Percent").as_str()], &quota[format!("{key}ResetAt").as_str()]);
    }
    for own in kit::list(&quota["customWindows"]).iter().take(20) {
        if let Some(label) = own["label"].as_str() {
            add(label, &own["percent"], &own["resetAt"]);
        }
    }
    let order = ["5h", "Weekly", "First-party models", "API usage", "Monthly"];
    found.sort_by_key(|w| order.iter().position(|label| *label == w.label).unwrap_or(order.len()));
    found
}

fn highest(windows: &[Window]) -> f64 {
    windows.iter().map(|w| w.percent).fold(-1.0, f64::max)
}

fn label_of(choice: &str) -> &str {
    match choice {
        "5h" => "5h",
        "monthly" => "Monthly",
        "worst" | "off" => "",
        _ => "Weekly",
    }
}

/// The window a setting asks for, or the fullest one when the provider lacks it.
fn select<'a>(windows: &'a [Window], choice: &str) -> Option<&'a Window> {
    let wanted = windows.iter().find(|w| w.label == label_of(choice));
    wanted.or_else(|| windows.iter().max_by(|a, b| a.percent.total_cmp(&b.percent)))
}

struct Pace {
    window: String,
    used: f64,
    elapsed: f64,
}

impl Pace {
    /// Compares the used share with the share of time that has passed.
    fn of(windows: &[Window], choice: &str, now: i64) -> Option<Self> {
        let window = windows.iter().find(|w| w.label == label_of(choice))?;
        let hours = match window.label.as_str() {
            "5h" => 5,
            "Weekly" => 7 * 24,
            _ => 30 * 24,
        };
        let length = hours * 3_600_000;
        let left = window.reset? - now;
        (left > 0 && left <= length).then(|| Self {
            window: window.label.clone(),
            used: window.percent,
            elapsed: (length - left) as f64 * 100.0 / length as f64,
        })
    }

    fn lead(&self) -> i64 {
        (self.used - self.elapsed).round() as i64
    }

    fn verdict(&self) -> &'static str {
        match self.lead() {
            ..=-10 => "well under pace",
            -9..=-3 => "under pace",
            -2..=4 => "on pace",
            5..=19 => "over pace",
            _ => "well over pace",
        }
    }

    fn sentence(&self) -> String {
        let end = match self.lead() {
            5.. => "If this goes on, it runs out before the reset.",
            ..=-3 => "There is room to spare.",
            _ => "That is an even pace.",
        };
        format!("{}: {:.0}% used after {:.0}% of the time. {end}", self.window, self.used, self.elapsed)
    }
}

fn color(percent: f64) -> &'static str {
    match percent {
        p if p >= 90.0 => "red",
        p if p >= 70.0 => "orange",
        p if p >= 40.0 => "yellow",
        _ => "green",
    }
}

fn bar(percent: f64, width: usize) -> String {
    let filled = (percent.clamp(0.0, 100.0) / 100.0 * width as f64).round() as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled.min(width)))
}

fn until(reset: Option<i64>, now: i64) -> String {
    let Some(left) = reset.map(|at| at - now) else { return String::new() };
    let minutes = (left as f64 / 60_000.0).round() as i64;
    match minutes {
        ..=0 => "resets now".into(),
        1..60 => format!("resets in {minutes}m"),
        60..1410 => format!("resets in {}h", (minutes as f64 / 60.0).round()),
        _ => format!("resets in {}d", (minutes as f64 / 1440.0).round().max(1.0)),
    }
}

fn clock(at: i64) -> String {
    Local.timestamp_millis_opt(at).single().map_or(String::new(), |t| t.format("%a, %b %-d, %H:%M").to_string())
}

fn known_name(id: &str) -> Option<&'static str> {
    let id = id.trim().to_lowercase();
    NAMES.iter().find(|(key, _)| *key == id).map(|(_, name)| *name)
}

fn name(report: &Value) -> String {
    let id = ui::text(report, "provider");
    if let Some(name) = known_name(id) {
        return name.into();
    }
    let label = ui::clean_line(ui::text(report, "label"), 80);
    let label = label.split('(').next().unwrap_or_default().trim();
    if label.is_empty() { ui::clean_line(id, 80) } else { label.to_owned() }
}

fn amount(value: &Value) -> String {
    value.as_f64().map_or("unknown".into(), kit::grouped)
}

fn tokens(value: &Value) -> String {
    value.as_f64().map_or("unknown".into(), kit::compact)
}

fn cost(value: &Value) -> String {
    value.as_f64().map_or("unknown".into(), |c| format!("${c:.2}"))
}

fn share(value: &Value) -> String {
    value.as_f64().map_or("unknown".into(), |r| format!("{:.0}%", r * 100.0))
}

fn range(payload: &Value) -> &'static str {
    let wanted = kit::preference(payload, "usageRange");
    RANGES.iter().find(|(value, _)| *value == wanted).map_or("30d", |(value, _)| value)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let stats = command == "usage-stats";
    match op {
        "extension:run-command" if stats => {
            state["range"] = json!(range(payload));
            state["surface"] = json!("all");
            statistics(payload, state).await
        }
        "extension:run-command" => usage(payload, state, false).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            if !stats {
                return usage(payload, state, true).await;
            }
            let chosen = kit::field(payload, "value");
            match verb.as_str() {
                "range" if RANGES.iter().any(|(value, _)| *value == chosen) => state["range"] = json!(chosen),
                "surface" => state["surface"] = data,
                _ => {}
            }
            statistics(payload, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn failed(state: &mut Value, problem: &Problem) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let rows = vec![ui::empty("List.EmptyView", problem.title, &problem.text, &actions)];
    view.finish(state, "OpenCodex", ui::node("List", json!({}), rows))
}

async fn usage(payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let server = server(&payload["preferences"]).await;
    let range = range(payload);
    let found = match snapshot(&server, range, fresh).await {
        Ok(found) => found,
        Err(problem) => return Ok(failed(state, &problem)),
    };
    let (ring, pace) = (kit::preference(payload, "ringWindow"), kit::preference(payload, "paceWindow"));
    let now = kit::now_ms();
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let general = vec![
        view.act("Open OpenCodex Dashboard", "open", server.base.as_str()),
        view.act("Open Settings", "settings", Value::Null),
    ];
    let mut list = vec![];
    for (index, report) in found.reports.iter().take(MAX_ROWS).enumerate() {
        let windows = rows(&report["quota"]);
        let copied: Vec<String> = windows.iter().map(|w| format!("{}: {:.0}%", w.label, w.percent)).collect();
        let mut actions = vec![refresh.clone()];
        if !copied.is_empty() {
            let text = format!("{}: {}", name(report), copied.join(", "));
            actions.push(view.act("Copy Quota Summary", "copy", text));
        }
        actions.extend(general.iter().cloned());
        let paced = Pace::of(&windows, &pace, now);
        let mut accessories = vec![];
        if let Some(paced) = &paced {
            accessories.push(json!({"text": paced.verdict()}));
        }
        accessories.push(match select(&windows, &ring) {
            Some(w) => json!({"tag": {"value": format!("{:.0}%", w.percent), "color": color(w.percent)}, "tooltip": w.label}),
            None => json!({"tag": {"value": "no quota data", "color": "secondaryText"}}),
        });
        let mut row = ui::list_item(&format!("p{index}"), &name(report), "", None, actions);
        let broken = report["error"].as_str().is_some_and(|e| !e.is_empty());
        row["props"]["icon"] = match (broken, windows.is_empty()) {
            (true, _) => json!({"source": "ExclamationMark", "tintColor": "red"}),
            (_, true) => json!({"source": "QuestionMark", "tintColor": "secondaryText"}),
            _ => json!({"source": "Circle", "tintColor": color(highest(&windows))}),
        };
        row["props"]["keywords"] = json!([report["provider"]]);
        row["props"]["accessories"] = json!(accessories);
        row["children"] = json!([kit::beside(&quota_text(report, &windows, paced.as_ref(), now), facts(&found, report, &windows, range))]);
        list.push(row);
    }
    let any = !list.is_empty();
    let root = if any {
        vec![ui::section(&format!("{} connected", found.reports.len()), list)]
    } else {
        let mut actions = vec![refresh];
        actions.extend(general);
        vec![ui::empty("List.EmptyView", "No providers are connected", "Connect one in OpenCodex, then choose Refresh.", &actions)]
    };
    let props = json!({"isShowingDetail": any, "searchBarPlaceholder": "Search providers"});
    Ok(view.finish(state, "Provider Usage", ui::node("List", props, root)))
}

fn quota_text(report: &Value, windows: &[Window], pace: Option<&Pace>, now: i64) -> String {
    let mut parts = vec![];
    if let Some(error) = report["error"].as_str().filter(|e| !e.is_empty()) {
        parts.push(format!("**The proxy reports:** {}", ui::escape_markdown(&ui::clean_line(error, 500))));
    }
    if windows.is_empty() {
        parts.push("This provider reports no rate limits.".into());
    } else {
        let width = windows.iter().map(|w| w.label.chars().count()).max().unwrap_or(0);
        let lines: Vec<String> = windows
            .iter()
            .map(|w| format!("{:<width$} {} {:>4} {}", w.label, bar(w.percent, 20), format!("{:.0}%", w.percent), until(w.reset, now)).trim_end().to_owned())
            .collect();
        parts.push(kit::fenced(&lines.join("\n")));
    }
    parts.extend(pace.map(|p| ui::escape_markdown(&p.sentence())));
    parts.join("\n\n")
}

fn facts(found: &Snapshot, report: &Value, windows: &[Window], range: &str) -> Vec<Value> {
    let place = Place::List;
    let id = ui::text(report, "provider");
    let info = found.providers.iter().find(|p| p["name"] == id).cloned().unwrap_or_default();
    let full = ui::clean_line(ui::text(report, "label"), 120);
    let mut lines = vec![place.label("Provider", if full.is_empty() { id } else { &full }), place.label("Id", id)];
    for (title, key) in [("Adapter", "adapter"), ("Address", "baseUrl")] {
        let text = ui::clean_line(ui::text(&info, key), 200);
        if !text.is_empty() {
            lines.push(place.label(title, &text));
        }
    }
    let mut tags = vec![];
    if found.default == id {
        tags.push(("Default".to_owned(), "blue"));
    }
    tags.push(if info["disabled"] == true { ("Disabled".to_owned(), "secondaryText") } else { ("Active".to_owned(), "green") });
    if let Some(mode) = info["codexAccountMode"].as_str().filter(|m| !m.is_empty()) {
        tags.push((ui::clean_line(mode, 60), "purple"));
    }
    lines.push(place.tags("Status", &tags));
    for window in windows {
        let reset = window.reset.map_or(String::new(), |at| format!(", resets {}", clock(at)));
        lines.push(place.label(&window.label, &format!("{:.0}%{reset}", window.percent)));
    }
    if let Some(credits) = report["quota"]["resetCredits"].as_f64() {
        lines.push(place.label("Reset Credits", &kit::trimmed(credits, 2)));
    }
    if let Some(usage) = kit::list(&found.usage["providers"]).iter().find(|p| p["provider"] == id) {
        lines.push(place.separator());
        lines.push(place.label(&format!("Requests ({range})"), &amount(&usage["requests"])));
        lines.push(place.label(&format!("Tokens ({range})"), &tokens(&usage["totalTokens"])));
        if usage["shareRatio"].is_number() {
            lines.push(place.label("Share of Traffic", &share(&usage["shareRatio"])));
        }
        if usage["estimatedCostUsd"].is_number() {
            lines.push(place.label("Estimated Cost", &cost(&usage["estimatedCostUsd"])));
        }
    }
    if let Some(source) = report["source"].as_str().filter(|s| !s.is_empty()) {
        lines.push(place.label("Quota Source", &ui::clean_line(source, 120)));
    }
    lines
}

/// Requests of the last `count` days, with zeros for days without any.
fn recent(days: &[Value], count: u64, today: chrono::NaiveDate) -> Vec<(String, f64)> {
    (0..count)
        .rev()
        .filter_map(|back| today.checked_sub_days(Days::new(back)))
        .map(|day| {
            let key = day.format("%Y-%m-%d").to_string();
            let requests = days.iter().find(|d| d["date"] == key.as_str()).and_then(|d| d["requests"].as_f64());
            (day.format("%b %d").to_string(), requests.unwrap_or(0.0))
        })
        .collect()
}

fn summary(usage: &Value, today: chrono::NaiveDate) -> (String, Vec<Value>) {
    let total = &usage["summary"];
    if !total.is_object() {
        return ("There is no usage in this period.".into(), vec![]);
    }
    let days = recent(kit::list(&usage["days"]), 14, today);
    let peak = days.iter().map(|(_, n)| *n).fold(1.0, f64::max);
    let lines: Vec<String> = days.iter().map(|(day, n)| format!("{day}  {} {}", bar(n * 100.0 / peak, 20), kit::grouped(*n))).collect();
    let markdown = format!(
        "**Requests in the last 14 days**\n\n{}\n\n*The list price is what the same use would cost through the public API. It is not a bill.*",
        kit::fenced(&lines.join("\n")),
    );
    let place = Place::List;
    let mut facts = vec![
        place.label("Requests", &amount(&total["requests"])),
        place.label("Measured", &format!("{} ({})", amount(&total["measuredRequests"]), share(&total["coverageRatio"]))),
        place.separator(),
    ];
    for (title, key) in [
        ("Tokens", "totalTokens"),
        ("Input", "inputTokens"),
        ("Output", "outputTokens"),
        ("Cached Input", "cachedInputTokens"),
        ("Written to Cache", "cacheCreationInputTokens"),
        ("Reasoning", "reasoningOutputTokens"),
    ] {
        facts.push(place.label(title, &tokens(&total[key])));
    }
    facts.push(place.separator());
    facts.push(place.label("List Price", &cost(&total["estimatedCostUsd"])));
    (markdown, facts)
}

fn by_tokens(list: &Value) -> Vec<Value> {
    let mut found = kit::list(list).to_vec();
    found.sort_by(|a, b| b["totalTokens"].as_f64().unwrap_or(0.0).total_cmp(&a["totalTokens"].as_f64().unwrap_or(0.0)));
    found.truncate(MAX_ROWS);
    found
}

async fn statistics(payload: &Value, state: &mut Value) -> CoreResult {
    let server = server(&payload["preferences"]).await;
    let (range, surface) = (ui::text(state, "range").to_owned(), ui::text(state, "surface").to_owned());
    let answer = server.get(&format!("/api/usage?range={range}&surface={surface}")).await.and_then(|usage| match &usage["error"] {
        Value::String(reason) if !reason.is_empty() => {
            Err(Problem { title: "OpenCodex could not count the usage", text: ui::clean_line(reason, 400) })
        }
        _ if !usage.is_object() => Err(odd(&server)),
        _ => Ok(usage),
    });
    let usage = match answer {
        Ok(usage) => usage,
        Err(problem) => return Ok(failed(state, &problem)),
    };
    let mut view = View::default();
    let mut actions = vec![view.act("Refresh", "refresh", Value::Null)];
    for (value, title) in SURFACES.iter().filter(|(value, _)| *value != surface) {
        let title = if *value == "all" { "Show Everything".to_owned() } else { format!("Show Only {title}") };
        actions.push(view.act(&title, "surface", *value));
    }
    actions.push(view.act("Open Usage Dashboard", "open", format!("{}/#usage", server.base)));
    actions.push(view.act("Open Settings", "settings", Value::Null));
    let place = Place::List;
    let row = |id: String, title: &str, icon: &str, right: [String; 2], detail: Value| {
        let mut row = ui::list_item(&id, title, "", None, actions.clone());
        row["props"]["icon"] = json!(icon);
        row["props"]["accessories"] = json!([{"text": right[0]}, {"tag": right[1]}]);
        row["children"] = json!([detail]);
        row
    };
    let requests = |entry: &Value| format!("{} requests", amount(&entry["requests"]));

    let (markdown, lines) = summary(&usage, Local::now().date_naive());
    let shown = SURFACES.iter().find(|(value, _)| *value == surface).map_or("Everything", |(_, title)| title);
    let total = &usage["summary"];
    let first = row("summary".into(), shown, "BarChart", [requests(total), tokens(&total["totalTokens"])], kit::beside(&markdown, lines));
    let mut sections = vec![ui::section("Overview", vec![first])];

    let mut group = vec![];
    for (index, entry) in by_tokens(&usage["providers"]).iter().enumerate() {
        let id = ui::clean_line(ui::text(entry, "provider"), 120);
        let facts = vec![
            place.label("Id", &id),
            place.label("Requests", &amount(&entry["requests"])),
            place.label("Measured", &amount(&entry["measuredRequests"])),
            place.label("Reported by Provider", &amount(&entry["reportedRequests"])),
            place.label("Tokens", &tokens(&entry["totalTokens"])),
            place.label("Share of Traffic", &share(&entry["shareRatio"])),
        ];
        let right = [tokens(&entry["totalTokens"]), share(&entry["shareRatio"])];
        group.push(row(format!("provider-{index}"), known_name(&id).unwrap_or(&id), "Building", right, kit::beside("", facts)));
    }
    if !group.is_empty() {
        sections.push(ui::section("Providers", group));
    }

    let mut group = vec![];
    for (index, entry) in by_tokens(&usage["models"]).iter().enumerate() {
        let model = [ui::text(entry, "resolvedModel"), ui::text(entry, "model")].into_iter().find(|m| !m.trim().is_empty()).unwrap_or("Unknown model");
        let facts = vec![
            place.label("Provider", &ui::clean_line(ui::text(entry, "provider"), 120)),
            place.label("Requests", &amount(&entry["requests"])),
            place.label("Measured", &amount(&entry["measuredRequests"])),
            place.label("Tokens", &tokens(&entry["totalTokens"])),
            place.label("Input", &tokens(&entry["inputTokens"])),
            place.label("Output", &tokens(&entry["outputTokens"])),
            place.label("Share of Traffic", &share(&entry["shareRatio"])),
        ];
        let right = [tokens(&entry["totalTokens"]), share(&entry["shareRatio"])];
        let mut row = row(format!("model-{index}"), &ui::clean_line(model, 160), "Stars", right, kit::beside("", facts));
        row["props"]["keywords"] = json!([entry["provider"], entry["model"]]);
        group.push(row);
    }
    if !group.is_empty() {
        sections.push(ui::section("Models", group));
    }

    let mut group = vec![];
    for (index, day) in kit::list(&usage["days"]).iter().rev().filter(|d| d["requests"].as_f64().unwrap_or(0.0) > 0.0).take(MAX_ROWS).enumerate() {
        let models = by_tokens(&day["models"]);
        let mut facts = vec![place.label("Requests", &amount(&day["requests"])), place.label("Tokens", &tokens(&day["totalTokens"]))];
        if !models.is_empty() {
            facts.push(place.separator());
        }
        for entry in models.iter().take(30) {
            let used = format!("{}, {} tokens", requests(entry), tokens(&entry["totalTokens"]));
            facts.push(place.label(&ui::clean_line(ui::text(entry, "model"), 120), &used));
        }
        let right = [requests(day), tokens(&day["totalTokens"])];
        group.push(row(format!("day-{index}"), &ui::clean_line(ui::text(day, "date"), 40), "Calendar", right, kit::beside("", facts)));
    }
    if !group.is_empty() {
        sections.push(ui::section("Days", group));
    }
    let picker = kit::dropdown(&mut view, "Period", &range, "range", &kit::pairs(RANGES));
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search models, providers and days", "searchBarAccessory": picker});
    Ok(view.finish(state, "Usage Stats", ui::node("List", props, sections)))
}

pub async fn menu(preferences: &Value) -> Menu {
    let server = server(preferences).await;
    let found = match snapshot(&server, "7d", false).await {
        Ok(found) => found,
        Err(problem) => {
            let mut menu = Menu::new("", problem.title);
            menu.label(problem.title);
            menu.label(&problem.text);
            return menu;
        }
    };
    let now = kit::now_ms();
    let (title, tooltip) = pill(&found.reports, preferences);
    let mut menu = Menu::new(&title, &tooltip);
    if found.reports.is_empty() {
        menu.label("No providers are connected");
    }
    for report in found.reports.iter().take(20) {
        menu.label(&name(report));
        let windows = rows(&report["quota"]);
        if windows.is_empty() {
            menu.link("No rate limits reported", &server.base);
        }
        for window in windows.iter().take(6) {
            let mut line = format!("{}: {:.0}%", window.label, window.percent);
            let pace = Pace::of(std::slice::from_ref(window), ui::text(preferences, "paceWindow"), now);
            for more in [until(window.reset, now), pace.map_or(String::new(), |p| p.verdict().to_owned())] {
                if !more.is_empty() {
                    line.push_str(&format!(", {more}"));
                }
            }
            menu.link(&line, &server.base);
        }
    }
    menu.separator();
    menu.command("Provider Usage", "provider-usage");
    menu.command("Usage Stats", "usage-stats");
    menu.link("Open OpenCodex Dashboard", &server.base);
    menu
}

/// The text next to the icon, and its tooltip.
fn pill(reports: &[Value], preferences: &Value) -> (String, String) {
    let wanted = ui::text(preferences, "menuBarProvider").trim().to_lowercase();
    let window = match ui::text(preferences, "menuBarWindow") {
        "" | "inherit" => ui::text(preferences, "ringWindow"),
        own => own,
    };
    let matches = |report: &&Value| {
        let id = ui::text(report, "provider").trim().to_lowercase();
        wanted.is_empty() || wanted == "all" || id == wanted || id.split(['-', '_', '/']).next() == Some(&wanted) || name(report).to_lowercase() == wanted
    };
    let leader = reports
        .iter()
        .filter(matches)
        .filter_map(|report| select(&rows(&report["quota"]), window).cloned().map(|w| (name(report), w)))
        .max_by(|a, b| a.1.percent.total_cmp(&b.1.percent));
    let Some((name, window)) = leader else { return (String::new(), "OpenCodex usage".into()) };
    let percent = format!("{:.0}%", window.percent);
    let title = match ui::text(preferences, "menuBarShowProvider") {
        "none" => String::new(),
        "provider" => format!("{name} {percent}"),
        _ => percent.clone(),
    };
    (title, format!("{name}, {}: {percent}", window.label))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    #[test]
    fn addresses_are_forgiving_and_only_this_computer_is_local() {
        let of = |text: &str| base_url(&json!({"baseUrl": text}));
        assert_eq!((of(""), of(" localhost:9/ "), of("HTTPS://a.dev//")), ("http://127.0.0.1:10100".into(), "http://localhost:9".into(), "HTTPS://a.dev".into()));
        for local in ["http://127.0.0.1:10100", "http://localhost", "http://x.localhost", "http://[::1]:5", "http://0.0.0.0", "http://[::ffff:127.0.0.1]"] {
            assert!(is_local(local), "{local}");
        }
        for remote in ["http://example.com", "http://127.0.0.1.example.com", "http://192.168.0.2", "nonsense", "http://localhost.example.com"] {
            assert!(!is_local(remote), "{remote}");
        }
    }

    #[test]
    fn windows_are_sorted_and_odd_entries_dropped() {
        let quota = json!({
            "monthlyPercent": 10, "weeklyPercent": 55.5, "weeklyResetAt": 1_800_000_000, "fiveHourPercent": "x",
            "customWindows": [{"label": "Opus", "percent": 80}, {"label": "API usage", "percent": 1, "resetAt": 1_800_000_000_000_i64}, {"percent": 3}, 4],
        });
        let found = rows(&quota);
        let labels: Vec<&str> = found.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Weekly", "API usage", "Monthly", "Opus"]);
        assert_eq!(found[0].reset, found[1].reset);
        assert_eq!(select(&found, "weekly").unwrap().percent, 55.5);
        assert_eq!(select(&found, "5h").unwrap().label, "Opus");
        assert_eq!(select(&found, "worst").unwrap().label, "Opus");
        assert!(rows(&Value::Null).is_empty() && select(&[], "worst").is_none());
    }

    #[test]
    fn pace_compares_use_with_time() {
        let window = |percent: f64, left: i64| [Window { label: "5h".into(), percent, reset: Some(left) }];
        let verdict = |percent: f64| Pace::of(&window(percent, 150 * HOUR / 60), "5h", 0).unwrap().verdict();
        assert_eq!([verdict(40.0), verdict(45.0), verdict(50.0), verdict(55.0), verdict(70.0)], ["well under pace", "under pace", "on pace", "over pace", "well over pace"]);
        for (percent, left, choice) in [(1.0, -1, "5h"), (1.0, 6 * HOUR, "5h"), (1.0, HOUR, "off"), (1.0, HOUR, "weekly")] {
            assert!(Pace::of(&window(percent, left), choice, 0).is_none());
        }
    }

    #[test]
    fn times_and_bars_are_short() {
        assert_eq!([until(None, 0), until(Some(-5), 0), until(Some(30 * 60_000), 0), until(Some(5 * HOUR), 0), until(Some(50 * HOUR), 0)], ["", "resets now", "resets in 30m", "resets in 5h", "resets in 2d"]);
        assert_eq!((bar(50.0, 4), bar(-5.0, 2), bar(500.0, 2)), ("██░░".into(), "░░".into(), "██".into()));
        assert_eq!((color(90.0), color(89.9), color(40.0), color(0.0)), ("red", "orange", "yellow", "green"));
    }

    #[test]
    fn names_are_the_known_ones() {
        assert_eq!(name(&json!({"provider": "Anthropic", "label": "x"})), "Claude");
        assert_eq!(name(&json!({"provider": "mine", "label": "Мой (вход) 👋"})), "Мой");
        assert_eq!(name(&json!({"provider": "mine"})), "mine");
    }

    #[test]
    fn the_pill_shows_the_provider_under_most_pressure() {
        let reports = [
            json!({"provider": "anthropic-apikey", "quota": {"weeklyPercent": 20, "fiveHourPercent": 95}}),
            json!({"provider": "openai", "quota": {"weeklyPercent": 60}}),
        ];
        let show = |extra: Value| pill(&reports, &extra).0;
        assert_eq!(show(json!({"ringWindow": "weekly", "menuBarWindow": "inherit"})), "60%");
        assert_eq!(show(json!({"menuBarWindow": "5h", "menuBarShowProvider": "provider"})), "Claude API 95%");
        assert_eq!(show(json!({"menuBarProvider": "anthropic", "ringWindow": "weekly"})), "20%");
        assert_eq!(show(json!({"menuBarProvider": "kimi"})), "");
        assert_eq!(show(json!({"menuBarShowProvider": "none"})), "");
    }

    #[test]
    fn missing_days_count_as_zero() {
        let days = [json!({"date": "2026-03-01", "requests": 4})];
        let shown = recent(&days, 3, "2026-03-02".parse().unwrap());
        assert_eq!(shown, [("Feb 28".to_owned(), 0.0), ("Mar 01".to_owned(), 4.0), ("Mar 02".to_owned(), 0.0)]);
    }
}
