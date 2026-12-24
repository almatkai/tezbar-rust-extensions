//! Zone screens: site list, traffic, settings, certificates, Worker routes and cache purges.
use super::{
    api::Api,
    dns::{dash, zone_path},
};
use crate::kit::{self, aside, array, copy, danger, note, refresh, show, stamp, tag, text, After, Fault, Page, Row, View};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SETTINGS: [(&str, &str); 12] = [
    ("ssl", "SSL/TLS Mode"),
    ("min_tls_version", "Minimum TLS Version"),
    ("tls_1_3", "TLS 1.3"),
    ("always_use_https", "Always Use HTTPS"),
    ("automatic_https_rewrites", "Automatic HTTPS Rewrites"),
    ("http2", "HTTP/2"),
    ("http3", "HTTP/3"),
    ("brotli", "Brotli"),
    ("security_level", "Security Level"),
    ("cache_level", "Caching Level"),
    ("browser_cache_ttl", "Browser Cache TTL"),
    ("development_mode", "Development Mode"),
];

const METRICS: [(&str, &str); 7] = [
    ("requests", "Requests"),
    ("cachedRequests", "Cached Requests"),
    ("bytes", "Bandwidth"),
    ("cachedBytes", "Cached Bandwidth"),
    ("pageViews", "Page Views"),
    ("uniques", "Unique Visitors"),
    ("threats", "Threats"),
];

const PURGE_STORE: &str = "cache-purges";

/// The query and its variables. The free plan keeps hourly data for three days only, so longer
/// periods use whole UTC days.
fn traffic_query(zone: &str, days: i64, now: DateTime<Utc>) -> (String, Value) {
    let since = now - Duration::days(days);
    let (node, field, kind) = if days <= 1 { ("httpRequests1hGroups", "datetime", "Time") } else { ("httpRequests1dGroups", "date", "Date") };
    let instant = |t: DateTime<Utc>| if days <= 1 { t.to_rfc3339_opts(SecondsFormat::Secs, true) } else { t.format("%Y-%m-%d").to_string() };
    let filter = format!("filter: {{{field}_gt: $from, {field}_leq: $to}}");
    let values = "sum { requests cachedRequests bytes cachedBytes pageViews threats } uniq { uniques }";
    let query = format!(
        "query Traffic($zone: String!, $from: {kind}!, $to: {kind}!) {{ viewer {{ zones(filter: {{zoneTag: $zone}}) {{ \
         total: {node}(limit: 1, {filter}) {{ {values} }} \
         parts: {node}(limit: 100, orderBy: [{field}_ASC], {filter}) {{ dimensions {{ at: {field} }} {values} }} }} }} }}"
    );
    (query, json!({"zone": zone, "from": instant(since), "to": instant(now)}))
}

fn metric(group: &Value, name: &str) -> f64 {
    let place = if name == "uniques" { &group["uniq"] } else { &group["sum"] };
    place[name].as_f64().unwrap_or(0.0)
}

fn amount(name: &str, value: f64) -> String {
    if name.to_lowercase().contains("bytes") {
        return kit::size(value);
    }
    let digits = format!("{value:.0}");
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `healthy`, `warning` or `error`, and why.
fn certificate_health(pack: &Value, now: DateTime<Utc>) -> (&'static str, String) {
    let problems: Vec<String> = array(&pack["validation_errors"]).iter().map(|e| show(&e["message"])).filter(|m| !m.is_empty()).collect();
    if !problems.is_empty() {
        return ("error", problems.join(" "));
    }
    let status = text(pack, "status");
    if matches!(status, "expired" | "deleted" | "validation_timed_out" | "issuance_timed_out" | "deployment_timed_out" | "deletion_timed_out" | "inactive") {
        return ("error", kit::title_case(status));
    }
    let ends = array(&pack["certificates"]).iter().filter_map(|c| kit::when(text(c, "expires_on"))).min();
    match ends {
        Some(end) if end <= now => ("error", "Expired".into()),
        Some(end) if end - now <= Duration::days(30) => ("warning", format!("Expires in {} days", (end - now).num_days())),
        _ if status != "active" => ("warning", kit::title_case(status)),
        Some(end) => ("healthy", format!("Valid for {} days", (end - now).num_days())),
        None => ("healthy", "Active".into()),
    }
}

pub async fn load(api: &Api, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let zone = screen["zone"].clone();
    match text(screen, "name") {
        "sites" | "pick" => {
            screen["rows"] = json!(api.zones().await?);
            screen["favourites"] = sdk::read_store(ctx, "favourites").await?["zones"].take();
        }
        "purge" | "history" => {
            if screen["name"] == "purge" {
                screen["rows"] = json!(api.zones().await?);
            }
            screen["store"] = sdk::read_store(ctx, PURGE_STORE).await?;
        }
        "purge-form" => screen["store"] = sdk::read_store(ctx, PURGE_STORE).await?,
        "site" => screen["site"] = api.get(&zone_path(&zone)).await?,
        "analytics" => {
            let days = text(screen, "days").parse().unwrap_or(1);
            let (query, variables) = traffic_query(text(&zone, "id"), days, Utc::now());
            let data = api.graphql(&query, variables).await?;
            let found = &data["viewer"]["zones"][0];
            screen["total"] = found["total"][0].clone();
            screen["rows"] = found["parts"].clone();
        }
        "settings" => {
            let results = kit::fan_out(SETTINGS.to_vec(), 6, |(id, title)| {
                let (api, path) = (api.clone(), format!("{}/settings/{id}", zone_path(&zone)));
                async move { api.find(&path).await.map(|v| v.map(|v| json!({"id": id, "title": title, "value": v["value"], "changed": v["modified_on"]}))) }
            })
            .await;
            let mut rows = vec![];
            for result in results {
                // A setting that a plan does not have is missing, not an error.
                rows.extend(result?);
            }
            screen["rows"] = json!(rows);
        }
        "certificates" => {
            let packs = api.all(&format!("{}/ssl/certificate_packs", zone_path(&zone)), &[("status", "all".into())], 50).await?;
            screen["rows"] = json!(packs);
        }
        "routes" => screen["rows"] = json!(api.some(&format!("{}/workers/routes", zone_path(&zone)), &[]).await?),
        _ => {}
    }
    Ok(())
}

fn status_color(status: &str) -> &'static str {
    match status {
        "active" => "green",
        "pending" | "initializing" => "yellow",
        _ => "red",
    }
}

fn draw_zones(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let next = text(screen, "next");
    let favourites = array(&screen["favourites"]);
    let mut row = |zone: &Value| {
        let favourite = favourites.contains(&zone["id"]);
        let to = |name: &str| json!({"name": name, "zone": zone});
        let mut actions = match next {
            "analytics" => vec![view.action("Show Traffic", "push", to("analytics"))],
            "settings" => vec![view.action("Show Settings", "push", to("settings"))],
            "certificates" => vec![view.action("Show Certificates", "push", to("certificates"))],
            "routes" => vec![view.action("Show Worker Routes", "push", to("routes"))],
            _ => vec![
                view.action("Show Details", "push", to("site")),
                view.action("Show DNS Records", "push", to("records")),
                view.action("Show Traffic", "push", to("analytics")),
                view.action("Purge Cache", "push", to("purge-form")),
                view.action("Open Site", "open", format!("https://{}", text(zone, "name"))),
            ],
        };
        actions.push(view.action("Open on Cloudflare", "open", dash(zone)));
        let title = if favourite { "Remove From Favourites" } else { "Add to Favourites" };
        actions.push(view.action(title, "favourite", json!({"id": zone["id"], "add": !favourite})));
        actions.push(copy(view, "Copy Zone ID", text(zone, "id"), "Zone ID copied"));
        actions.push(copy(view, "Copy Domain", text(zone, "name"), "Domain copied"));
        actions.push(again.clone());
        let status = text(zone, "status");
        Row {
            id: text(zone, "id"),
            title: text(zone, "name"),
            subtitle: text(zone, "owner"),
            icon: if favourite { kit::icon("star", "yellow") } else { kit::icon("globe", status_color(status)) },
            accessories: vec![tag(kit::title_case(status), status_color(status))],
            actions,
            ..Row::default()
        }
        .build()
    };
    let (first, rest): (Vec<&Value>, Vec<&Value>) = array(&screen["rows"]).iter().partition(|z| favourites.contains(&z["id"]));
    let first: Vec<Value> = first.into_iter().map(&mut row).collect();
    let rest: Vec<Value> = rest.into_iter().map(&mut row).collect();
    let mut children = vec![];
    if first.is_empty() && rest.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Zones", "This token cannot see any zone.", &[again]));
    }
    if !first.is_empty() {
        children.push(ui::section("Favourites", first));
    }
    if !rest.is_empty() {
        children.push(ui::section("Zones", rest));
    }
    Page::new(if next.is_empty() { "Sites" } else { "Choose a Zone" }, kit::list(children, json!({"searchBarPlaceholder": "Search zones"})))
}

fn draw_site(screen: &Value, view: &mut View) -> Page {
    let (site, zone) = (&screen["site"], &screen["zone"]);
    let to = |name: &str| json!({"name": name, "zone": zone});
    let actions = vec![
        view.action("Show DNS Records", "push", to("records")),
        view.action("Show Traffic", "push", to("analytics")),
        view.action("Show Settings", "push", to("settings")),
        view.action("Show Certificates", "push", to("certificates")),
        view.action("Purge Cache", "push", to("purge-form")),
        view.action("Open Site", "open", format!("https://{}", text(zone, "name"))),
        view.action("Open on Cloudflare", "open", dash(zone)),
        copy(view, "Copy Zone ID", text(zone, "id"), "Zone ID copied"),
        refresh(view),
    ];
    let join = |key: &str| array(&site[key]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let servers = array(&site["name_servers"]).iter().filter_map(Value::as_str).map(|s| format!("- {}", ui::escape_markdown(s))).collect::<Vec<_>>().join("\n");
    let markdown = format!("# {}\n\n## Name Servers\n\n{}", ui::escape_markdown(text(zone, "name")), if servers.is_empty() { "None" } else { &servers });
    let rows = [
        ("Status", kit::title_case(text(site, "status"))),
        ("Paused", if site["paused"] == true { "Yes".into() } else { String::new() }),
        ("Plan", show(&site["plan"]["name"])),
        ("Account", show(&zone["owner"])),
        ("Created", stamp(text(site, "created_on"))),
        ("Activated", stamp(text(site, "activated_on"))),
        ("Changed", stamp(text(site, "modified_on"))),
        ("Permissions", join("permissions")),
    ];
    Page::new(text(zone, "name"), kit::detail(&markdown, &rows, actions))
}

fn draw_analytics(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let (zone, total) = (&screen["zone"], &screen["total"]);
    let days = if text(screen, "days").is_empty() { "1" } else { text(screen, "days") };
    let period = match days {
        "7" => "Last 7 days",
        "30" => "Last 30 days",
        _ => "Last 24 hours",
    };
    let share = |part: &str, whole: &str| {
        let whole = metric(total, whole);
        if whole > 0.0 { format!("{:.1}%", metric(total, part) / whole * 100.0) } else { String::new() }
    };
    let lines: Vec<String> = METRICS.iter().map(|(key, title)| format!("{title}: {}", amount(key, metric(total, key)))).collect();
    let summary = format!("{}, {}\n{}", text(zone, "name"), period.to_lowercase(), lines.join("\n"));
    let open = format!("{}/analytics/traffic", dash(zone));
    let actions = vec![
        copy(view, "Copy Summary", &summary, "Summary copied"),
        view.action("Open on Cloudflare", "open", open),
        again.clone(),
    ];
    let rows: Vec<Value> = METRICS
        .iter()
        .map(|(key, title)| {
            let extra = match *key {
                "cachedRequests" => share(key, "requests"),
                "cachedBytes" => share(key, "bytes"),
                _ => String::new(),
            };
            Row { id: key, title, subtitle: &extra, accessories: vec![note(amount(key, metric(total, key)))], actions: actions.clone(), ..Row::default() }.build()
        })
        .collect();
    let parts: Vec<Value> = array(&screen["rows"])
        .iter()
        .rev()
        .map(|part| {
            let at = text(&part["dimensions"], "at");
            let title = if stamp(at).is_empty() { at.to_owned() } else { stamp(at) };
            let accessories = ["requests", "bytes", "uniques", "threats"]
                .iter()
                .map(|key| {
                    let name = match *key { "bytes" => "", "uniques" => " visitors", key => &format!(" {key}") };
                    note(format!("{}{name}", amount(key, metric(part, key))))
                })
                .collect();
            Row { id: at, title: &title, accessories, actions: actions.clone(), ..Row::default() }.build()
        })
        .collect();
    let mut children = vec![ui::section(period, rows)];
    if !parts.is_empty() {
        children.push(ui::section(if days == "1" { "By Hour" } else { "By Day (UTC)" }, parts));
    }
    let dropdown = kit::choice(view, "Period", "days", days, true, &[("1", "Last 24 Hours"), ("7", "Last 7 Days"), ("30", "Last 30 Days")]);
    Page::new(format!("Traffic of {}", text(zone, "name")), kit::list(children, json!({"searchBarAccessory": dropdown})))
}

fn setting_value(id: &str, value: &Value) -> String {
    match (id, value) {
        ("browser_cache_ttl", Value::Number(n)) if n.as_u64() == Some(0) => "Respect Existing Headers".into(),
        ("browser_cache_ttl", Value::Number(n)) => format!("{n} seconds"),
        ("min_tls_version", _) => show(value),
        (_, Value::String(s)) => kit::title_case(s),
        (_, Value::Object(_) | Value::Array(_)) => ui::clean_line(&value.to_string(), 300),
        _ => show(value),
    }
}

fn draw_settings(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let zone = &screen["zone"];
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|s| {
            let value = setting_value(text(s, "id"), &s["value"]);
            let color = match value.as_str() { "On" => "green", "Off" => "red", _ => "blue" };
            let actions = vec![
                view.action("Open on Cloudflare", "open", dash(zone)),
                copy(view, "Copy Value", &value, "Value copied"),
                again.clone(),
            ];
            let changed = stamp(text(s, "changed"));
            Row {
                id: text(s, "id"),
                title: text(s, "title"),
                subtitle: &if changed.is_empty() { changed.clone() } else { format!("Changed {changed}") },
                accessories: vec![tag(value, color)],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Settings", "Cloudflare returned none for this zone.", &[again]));
    }
    Page::new(format!("Settings of {}", text(zone, "name")), kit::list(children, json!({})))
}

fn draw_certificates(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let zone = &screen["zone"];
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|pack| {
            let hosts: Vec<&str> = array(&pack["hosts"]).iter().filter_map(Value::as_str).collect();
            let (state, why) = certificate_health(pack, Utc::now());
            let (symbol, color) = match state { "healthy" => ("checkmark", "green"), "warning" => ("warning", "orange"), _ => ("xmark", "red") };
            let actions = vec![
                view.action("Open on Cloudflare", "open", format!("{}/ssl-tls/edge-certificates", dash(zone))),
                copy(view, "Copy Hosts", &hosts.join("\n"), "Hosts copied"),
                copy(view, "Copy Certificate Pack ID", text(pack, "id"), "ID copied"),
                again.clone(),
            ];
            let certificates = array(&pack["certificates"]);
            let pick = |key: &str| {
                let mut all: Vec<String> = certificates.iter().map(|c| show(&c[key])).filter(|v| !v.is_empty()).collect();
                all.dedup();
                all.join(", ")
            };
            let ends: Vec<String> = certificates.iter().map(|c| stamp(text(c, "expires_on"))).filter(|s| !s.is_empty()).collect();
            let mut item = Row {
                id: text(pack, "id"),
                title: hosts.first().copied().unwrap_or("Certificate"),
                subtitle: &kit::title_case(text(pack, "type")),
                icon: kit::icon(symbol, color),
                accessories: vec![tag(why.clone(), color)],
                keywords: hosts.iter().map(|h| (*h).to_owned()).collect(),
                actions,
            }
            .build();
            aside(&mut item, "", &[
                ("State", why),
                ("Status", kit::title_case(text(pack, "status"))),
                ("Hosts", hosts.join(", ")),
                ("Expires", ends.join(", ")),
                ("Issuer", pick("issuer")),
                ("Signature", pick("signature")),
                ("Authority", kit::title_case(text(pack, "certificate_authority"))),
                ("Validation", kit::title_case(text(pack, "validation_method"))),
                ("Pack ID", show(&pack["id"])),
            ]);
            item
        })
        .collect();
    let any = !children.is_empty();
    if !any {
        children.push(ui::empty("List.EmptyView", "No Certificates", "This zone has no certificate packs.", &[again]));
    }
    Page::new(format!("Certificates of {}", text(zone, "name")), kit::list(children, json!({"isShowingDetail": any})))
}

fn draw_routes(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let zone = &screen["zone"];
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|route| {
            let script = text(route, "script");
            let mut actions = vec![
                view.action("Open on Cloudflare", "open", format!("{}/workers", dash(zone))),
                copy(view, "Copy Pattern", text(route, "pattern"), "Pattern copied"),
            ];
            if !script.is_empty() {
                actions.push(copy(view, "Copy Worker Name", script, "Worker name copied"));
            }
            actions.push(again.clone());
            Row {
                id: text(route, "id"),
                title: text(route, "pattern"),
                accessories: vec![if script.is_empty() { tag("Worker Disabled", "yellow") } else { note(script) }],
                keywords: vec![script.into()],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Worker Routes", "No Worker is attached to this zone by a route.", &[again]));
    }
    Page::new(format!("Worker Routes of {}", text(zone, "name")), kit::list(children, json!({})))
}

/// Request field, form title and the name used in sentences.
fn purge_kind(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "hostname" => ("hosts", "host names"),
        "tag" => ("tags", "tags"),
        "prefix" => ("prefixes", "prefixes"),
        "everything" => ("purge_everything", "everything"),
        _ => ("files", "URLs"),
    }
}

/// Splits what the user typed and checks it for the chosen kind.
fn purge_entries(kind: &str, raw: &str) -> Result<Vec<String>, String> {
    // A URL can contain a comma, so only the other kinds are split at it.
    let split = |c: char| c == '\n' || (kind != "url" && c == ',');
    let mut entries: Vec<String> = raw.split(split).map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned).collect();
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert(e.clone()));
    if entries.is_empty() {
        return Err("Enter at least one entry".into());
    }
    if entries.len() > 100 {
        return Err("Cloudflare accepts at most 100 entries at once".into());
    }
    let bad = entries.iter().find(|e| match kind {
        "url" => !Url::parse(e).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host()),
        "tag" => e.len() > 1024 || e.contains(char::is_whitespace),
        "prefix" => e.contains("://") || e.contains(char::is_whitespace),
        _ => e.contains('/') || e.contains(char::is_whitespace),
    });
    match (bad, kind) {
        (None, _) => Ok(entries),
        (Some(e), "url") => Err(format!("Not a full address: {}", ui::clean_line(e, 80))),
        (Some(e), "prefix") => Err(format!("Leave out https:// and spaces: {}", ui::clean_line(e, 80))),
        (Some(e), _) => Err(format!("Not valid here: {}", ui::clean_line(e, 80))),
    }
}

fn draw_purge(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let last = &screen["store"]["last"];
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|zone| {
            let saved = &last[text(zone, "id")];
            let mut actions = vec![view.action("Choose What to Purge", "push", json!({"name": "purge-form", "zone": zone}))];
            if saved.is_object() {
                actions.push(danger(view, "Purge Last Entries Again", "purge-now", json!({"zone": zone, "type": saved["type"], "entries": saved["entries"]})));
            }
            actions.push(danger(view, "Purge Everything", "purge-now", json!({"zone": zone, "type": "everything", "entries": []})));
            actions.push(view.action("Show History", "push", json!({"name": "history", "sort": "latest"})));
            actions.push(view.action("Open on Cloudflare", "open", format!("{}/caching/configuration", dash(zone))));
            actions.push(again.clone());
            let count = array(&saved["entries"]).len();
            Row {
                id: text(zone, "id"),
                title: text(zone, "name"),
                subtitle: text(zone, "owner"),
                accessories: vec![note(if count > 0 { format!("Last: {count} {}", purge_kind(text(saved, "type")).1) } else { String::new() })],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Zones", "This token cannot see any zone.", &[again]));
    }
    Page::new("Purge Cache", kit::list(children, json!({"searchBarPlaceholder": "Search zones"})))
}

fn draw_purge_form(screen: &Value, view: &mut View) -> Page {
    let zone = &screen["zone"];
    let saved = &screen["store"]["last"][text(zone, "id")];
    let entries: Vec<&str> = array(&saved["entries"]).iter().filter_map(Value::as_str).collect();
    let kind = if saved.is_object() { text(saved, "type") } else { "url" };
    let actions = vec![
        view.submit("Purge", "purge-submit", Value::Null),
        danger(view, "Purge Everything", "purge-now", json!({"zone": zone, "type": "everything", "entries": []})),
    ];
    let fields = vec![
        kit::describe("Zone", text(zone, "name")),
        kit::field("Dropdown", "type", "Purge By", screen, json!(kind), json!({"options": [["url", "URL"], ["hostname", "Host Name"], ["tag", "Cache Tag"], ["prefix", "Prefix"]]})),
        kit::field("TextArea", "entries", "Entries", screen, json!(entries.join("\n")), json!({
            "required": true,
            "placeholder": format!("https://{}/style.css", text(zone, "name")),
            "info": "One per line, up to 100. Host names, tags and prefixes can also be separated by commas.",
        })),
    ];
    Page::new("Purge Cache", kit::form(fields, actions))
}

fn draw_history(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut entries: Vec<&Value> = array(&screen["store"]["history"]).iter().collect();
    let sort = text(screen, "sort");
    entries.sort_by(|a, b| match sort {
        "oldest" => text(a, "at").cmp(text(b, "at")),
        "count" => b["count"].as_u64().cmp(&a["count"].as_u64()),
        _ => text(b, "at").cmp(text(a, "at")),
    });
    let mut children: Vec<Value> = entries
        .iter()
        .map(|e| {
            let list: Vec<&str> = array(&e["entries"]).iter().filter_map(Value::as_str).collect();
            let everything = e["type"] == "everything";
            let title = if everything { "Everything".into() } else { list.join(", ") };
            let mut actions = vec![danger(view, "Purge Again", "purge-now", json!({"zone": e["zone"], "type": e["type"], "entries": e["entries"]}))];
            if !everything {
                actions.push(copy(view, "Copy Entries", &list.join("\n"), "Entries copied"));
            }
            actions.push(view.action("Remove From History", "history-remove", text(e, "key")));
            actions.push(again.clone());
            Row {
                id: text(e, "key"),
                title: &title,
                subtitle: text(&e["zone"], "name"),
                accessories: vec![
                    note(match e["count"].as_u64() { Some(n) if n > 1 => format!("{n} times"), _ => String::new() }),
                    note(stamp(text(e, "at"))),
                    tag(kit::title_case(text(e, "type")), if everything { "red" } else { "blue" }),
                ],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Purges Yet", "Purges made here are listed for reuse.", &[again]));
    }
    let dropdown = kit::choice(view, "Sort By", "sort", if sort.is_empty() { "latest" } else { sort }, false, &[("latest", "Latest First"), ("oldest", "Oldest First"), ("count", "Most Used")]);
    Page::new("Purge History", kit::list(children, json!({"searchBarAccessory": dropdown})))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "name") {
        "site" => draw_site(screen, view),
        "analytics" => draw_analytics(screen, view),
        "settings" => draw_settings(screen, view),
        "certificates" => draw_certificates(screen, view),
        "routes" => draw_routes(screen, view),
        "purge" => draw_purge(screen, view),
        "purge-form" => draw_purge_form(screen, view),
        "history" => draw_history(screen, view),
        _ => draw_zones(screen, view),
    }
}

/// Asks, purges once and remembers it. `None` when the user said no.
async fn purge(api: &Api, ctx: &ExtensionContext, zone: &Value, kind: &str, entries: &[Value]) -> Result<Option<String>, Fault> {
    let name = text(zone, "name").to_owned();
    let (field, words) = purge_kind(kind);
    let everything = kind == "everything";
    let (title, message, value) = if everything {
        (
            format!("Purge everything cached for {name}?"),
            "Every file is fetched from your server again, which can slow the site down for a while.".to_owned(),
            json!(true),
        )
    } else {
        let list: Vec<&str> = entries.iter().filter_map(Value::as_str).collect();
        let more = list.len().saturating_sub(10);
        let mut message = list.iter().take(10).copied().collect::<Vec<_>>().join("\n");
        if more > 0 {
            message.push_str(&format!("\nand {more} more"));
        }
        (format!("Purge {} {words} of {name}?", list.len()), message, json!(entries))
    };
    if !kit::confirm(ctx, &title, &message, "Purge").await? {
        return Ok(None);
    }
    api.send(Method::POST, &format!("{}/purge_cache", zone_path(zone)), web::Body::Json(json!({field: value}))).await?;
    let (zone, kind, entries, id) = (zone.clone(), kind.to_owned(), json!(entries), text(zone, "id").to_owned());
    let saved = sdk::update_store(ctx, PURGE_STORE, move |store| {
        if !everything {
            store["last"][&id] = json!({"type": kind, "entries": entries});
        }
        let key = enc(&format!("{id}|{kind}|{entries}"));
        let mut history = array(&store["history"]).to_vec();
        let before = history.iter().position(|e| e["key"] == key).map(|at| history.remove(at));
        let count = before.and_then(|e| e["count"].as_u64()).unwrap_or(0) + 1;
        history.insert(0, json!({"key": key, "zone": zone, "type": kind, "entries": entries, "count": count, "at": Utc::now().to_rfc3339()}));
        history.truncate(100);
        store["history"] = json!(history);
        Ok(())
    })
    .await;
    // The purge has happened; a history that cannot be written must not hide that.
    Ok(Some(if saved.is_ok() { name } else { format!("{name}. The history could not be saved.") }))
}

pub async fn act(api: &Api, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "favourite" => {
            let (id, add) = (data["id"].clone(), data["add"] == true);
            let saved = sdk::update_store(ctx, "favourites", move |store| {
                let mut kept = array(&store["zones"]).to_vec();
                kept.retain(|z| *z != id);
                if add {
                    kept.push(id);
                }
                store["zones"] = json!(kept);
                Ok(())
            })
            .await?;
            screen["favourites"] = saved["zones"].clone();
            Ok(After::Said(if add { "Added to Favourites" } else { "Removed From Favourites" }.into(), String::new()))
        }
        "purge-now" => Ok(match purge(api, ctx, &data["zone"], text(&data, "type"), array(&data["entries"])).await? {
            Some(message) => {
                screen["store"] = sdk::read_store(ctx, PURGE_STORE).await.unwrap_or_default();
                After::Said("Cache Purged".into(), message)
            }
            None => After::Stay,
        }),
        "purge-submit" => {
            let form = &payload["formValues"];
            let kind = text(form, "type").to_owned();
            let entries = match purge_entries(&kind, text(form, "entries")) {
                Ok(entries) => entries.into_iter().map(Value::String).collect::<Vec<_>>(),
                Err(error) => return Err(kit::invalid(screen, payload, &[("entries", error)])),
            };
            kit::typed(screen, payload);
            Ok(match purge(api, ctx, &screen["zone"], &kind, &entries).await? {
                Some(message) => After::Done("Cache Purged".into(), message),
                None => After::Stay,
            })
        }
        "history-remove" => {
            let saved = sdk::update_store(ctx, PURGE_STORE, move |store| {
                let mut history = array(&store["history"]).to_vec();
                history.retain(|e| e["key"] != data);
                store["history"] = json!(history);
                Ok(())
            })
            .await?;
            screen["store"] = saved;
            Ok(After::Said("Removed From History".into(), String::new()))
        }
        _ => Ok(After::Redraw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purge_entries_are_checked_per_kind() {
        assert_eq!(purge_entries("url", "https://a.com/x,y\n\nhttps://a.com/x,y").unwrap(), ["https://a.com/x,y"]);
        assert_eq!(purge_entries("hostname", "a.com, b.com").unwrap(), ["a.com", "b.com"]);
        assert_eq!(purge_entries("prefix", "a.com/img").unwrap(), ["a.com/img"]);
        for (kind, raw) in [("url", "a.com/x"), ("url", ""), ("hostname", "https://a.com"), ("tag", "a b"), ("prefix", "https://a.com/i")] {
            assert!(purge_entries(kind, raw).is_err(), "{kind} {raw}");
        }
        let many = (0..101).map(|n| format!("t{n}")).collect::<Vec<_>>().join(",");
        assert!(purge_entries("tag", &many).is_err());
    }

    #[test]
    fn certificates_are_judged_by_their_first_expiry() {
        let now = "2026-01-01T00:00:00Z".parse().unwrap();
        let pack = |status: &str, ends: &str| json!({"status": status, "certificates": [{"expires_on": "2030-01-01T00:00:00Z"}, {"expires_on": ends}]});
        assert_eq!(certificate_health(&pack("active", "2026-06-01T00:00:00Z"), now).0, "healthy");
        assert_eq!(certificate_health(&pack("active", "2026-01-20T00:00:00Z"), now), ("warning", "Expires in 19 days".into()));
        assert_eq!(certificate_health(&pack("active", "2025-12-31T00:00:00Z"), now).0, "error");
        assert_eq!(certificate_health(&json!({"status": "pending_validation"}), now).0, "warning");
        assert_eq!(certificate_health(&json!({"status": "active", "validation_errors": [{"message": "CAA"}]}), now), ("error", "CAA".into()));
    }

    #[test]
    fn long_periods_ask_for_whole_days() {
        let now = "2026-03-10T12:30:00Z".parse().unwrap();
        let (query, variables) = traffic_query("z", 1, now);
        assert!(query.contains("httpRequests1hGroups") && variables["from"] == "2026-03-09T12:30:00Z");
        let (query, variables) = traffic_query("z", 7, now);
        assert!(query.contains("httpRequests1dGroups") && variables["from"] == "2026-03-03" && variables["to"] == "2026-03-10");
        assert_eq!(query.matches('{').count(), query.matches('}').count());
    }

    #[test]
    fn amounts_are_grouped() {
        assert_eq!(amount("requests", 1234567.0), "1,234,567");
        assert_eq!(amount("requests", 0.0), "0");
        assert_eq!(amount("cachedBytes", 2048.0), "2.0 KB");
    }

    #[test]
    fn every_zone_screen_draws_without_data() {
        for name in ["sites", "pick", "site", "analytics", "settings", "certificates", "routes", "purge", "purge-form", "history"] {
            draw(&json!({"name": name}), &mut View::default());
        }
    }
}
