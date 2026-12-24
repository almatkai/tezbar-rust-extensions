//! One Dollar Stats: the figures of the websites the user has entered here.
//! The service has no list of sites, so their ids are kept in a store.
use crate::kit::{self, array, aside, danger, icon, note, refresh, show, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "websites";
const MAX_SITES: usize = 100;
const RANGES: [(&str, &str); 7] = [
    ("day", "Today"),
    ("24h", "Last 24 Hours"),
    ("48h", "Last 48 Hours"),
    ("72h", "Last 72 Hours"),
    ("7d", "Last 7 Days"),
    ("14d", "Last 14 Days"),
    ("30d", "Last 30 Days"),
];

fn period(range: &str, now: DateTime<Utc>) -> Value {
    let length = match range {
        "24h" => Duration::hours(24),
        "48h" => Duration::hours(48),
        "72h" => Duration::hours(72),
        "7d" => Duration::days(7),
        "14d" => Duration::days(14),
        "30d" => Duration::days(30),
        _ => return json!("day"),
    };
    let iso = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Millis, true);
    json!([iso(now - length), iso(now)])
}

/// `https://Example.com/path` and `example.com` name the same site.
fn domain(raw: &str) -> Option<String> {
    let raw = raw.trim().to_lowercase();
    let rest = raw.strip_prefix("https://").or(raw.strip_prefix("http://")).unwrap_or(&raw);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let fine = !host.is_empty()
        && host.len() <= 253
        && !host.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '\\' | '"' | '<' | '>' | '%'));
    fine.then(|| host.to_owned())
}

/// The service explains itself in one of two shapes.
fn complaint(body: &Value) -> String {
    [&body["message"], &body["error"]["issues"][0]["message"], &body["error"]["message"], &body["error"]]
        .into_iter()
        .map(show)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

async fn figures(key: String, site: String, range: Value) -> Result<Value, Fault> {
    let body = json!({
        "site_id": site, "date_range": range,
        "metrics": ["pageviews", "visits", "visitors", "visit_duration", "bounce_rate"],
    });
    // It is a question, although it is sent as POST.
    let reply = kit::read(|| web::Request::post("https://api.onedollarstats.com/api", body.clone()).header("x-api-key", &key)).await?;
    if matches!(reply.status, 401 | 403) {
        return Err(Fault::setup("Access Was Refused", "One Dollar Stats did not accept the API key. Check it in the extension settings.", None));
    }
    if !reply.ok() {
        let said = reply.json().map(|b| complaint(&b)).unwrap_or_default();
        if reply.status < 500 && !said.is_empty() {
            return Err(said.into());
        }
        reply.success()?;
        return Err("One Dollar Stats did not answer the request".into());
    }
    let metrics = reply.json()?["results"][0]["metrics"].clone();
    if !metrics.is_array() {
        return Err("One Dollar Stats sent no figures for this site".into());
    }
    Ok(metrics)
}

fn number(value: &Value) -> String {
    let Some(n) = value.as_f64() else { return "–".into() };
    let digits = format!("{:.0}", n.abs());
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if n < 0.0 { format!("-{out}") } else { out }
}

fn seconds(value: &Value) -> String {
    match value.as_f64().map(|n| n.max(0.0).round() as u64) {
        None => "–".into(),
        Some(s) if s < 60 => format!("{s} s"),
        Some(s) => format!("{} min {} s", s / 60, s % 60),
    }
}

struct Stats {
    preferences: Value,
}

impl Stats {
    fn key(&self) -> Result<String, Fault> {
        let key = text(&self.preferences, "api_key").trim();
        if key.is_empty() {
            return Err(Fault::setup("Add Your API Key", "Enter your One Dollar Stats API key in the extension settings.", None));
        }
        Ok(key.into())
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let send = view.submit("Add Website", "add", Value::Null);
        let extra = json!({"placeholder": "example.com", "required": true, "info": "The site as it is named in One Dollar Stats"});
        let fields = vec![kit::field("TextField", "domain", "Domain", screen, json!(""), extra)];
        Page::new("Add Website", kit::form(fields, vec![send]))
    }

    async fn add(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let Some(site) = domain(text(&payload["formValues"], "domain")) else {
            return Err(kit::invalid(screen, payload, &[("domain", "Enter a domain such as example.com".into())]));
        };
        kit::typed(screen, payload);
        let saved = sdk::read_store(ctx, STORE).await?;
        if array(&saved["sites"]).iter().any(|s| *s == site.as_str()) {
            return Err(kit::invalid(screen, payload, &[("domain", "This site is already in the list".into())]));
        }
        if array(&saved["sites"]).len() >= MAX_SITES {
            return Err(format!("The list holds at most {MAX_SITES} sites").into());
        }
        // Only a site the service knows is saved.
        figures(self.key()?, site.clone(), json!("day")).await?;
        let name = site.clone();
        sdk::update_store(ctx, STORE, move |store| {
            let mut sites = array(&store["sites"]).to_vec();
            if !sites.contains(&json!(site)) {
                sites.push(json!(site));
            }
            store["sites"] = json!(sites);
            Ok(())
        })
        .await?;
        Ok(After::Done("Website Added".into(), name))
    }
}

impl App for Stats {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "sites", "range": "day"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let key = self.key()?;
        if screen["name"] == "add" {
            return Ok(());
        }
        let saved = sdk::read_store(ctx, STORE).await?;
        let sites: Vec<String> = array(&saved["sites"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let range = period(text(screen, "range"), Utc::now());
        let results = kit::fan_out(sites, 6, |site| {
            let (key, range) = (key.clone(), range.clone());
            async move {
                let result = figures(key, site.clone(), range).await;
                (site, result)
            }
        })
        .await;
        // A refused key concerns every site. Anything else is told in the row of the site.
        if let Some(fault) = results.iter().find_map(|(_, r)| r.as_ref().err().filter(|f| f.settings)) {
            return Err(fault.clone());
        }
        screen["rows"] = results
            .into_iter()
            .map(|(site, result)| match result {
                Ok(metrics) => json!({"site": site, "metrics": metrics}),
                Err(fault) => json!({"site": site, "error": fault.message}),
            })
            .collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["name"] == "add" {
            return Self::draw_form(screen, view);
        }
        let again = refresh(view);
        let add = view.action("Add Website", "push", json!({"name": "add"}));
        kit::key(view, "n");
        let mut children = vec![];
        for entry in array(&screen["rows"]) {
            let (site, metrics) = (text(entry, "site"), &entry["metrics"]);
            let actions = vec![
                view.action("Open Dashboard", "open", format!("https://onedollarstats.com/analytics/dashboard/{}", enc(site))),
                view.action("Open Website", "open", format!("https://{site}")),
                again.clone(),
                add.clone(),
                danger(view, "Remove Website", "remove", json!(site)),
            ];
            let failed = text(entry, "error");
            let mut item = Row {
                id: site,
                title: site,
                icon: if failed.is_empty() { icon("globe", "blue") } else { icon("warning", "orange") },
                accessories: vec![note(if failed.is_empty() { number(&metrics[2]) } else { "No figures".into() })],
                actions,
                ..Row::default()
            }
            .build();
            let rows = if failed.is_empty() {
                vec![
                    ("Page Views", number(&metrics[0])),
                    ("Visits", number(&metrics[1])),
                    ("Visitors", number(&metrics[2])),
                    ("Visit Duration", seconds(&metrics[3])),
                    ("Bounce Rate", format!("{}%", number(&metrics[4]))),
                ]
            } else {
                vec![("Problem", failed.to_owned())]
            };
            aside(&mut item, "", &rows);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "Add a Website", "Enter the domain of a site you track with One Dollar Stats.", &[add]));
        }
        let range = kit::choice(view, "Period", "range", text(screen, "range"), true, &RANGES);
        Page::new("Websites", kit::list(children, json!({"isShowingDetail": any, "searchBarAccessory": range})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "add" => self.add(ctx, payload, screen).await,
            "remove" => {
                let site = data.as_str().unwrap_or_default().to_owned();
                let message = "It disappears from this list only. Its statistics stay at One Dollar Stats.";
                if !kit::confirm(ctx, &format!("Remove {site}?"), message, "Remove").await? {
                    return Ok(After::Stay);
                }
                sdk::update_store(ctx, STORE, move |store| {
                    let mut sites = array(&store["sites"]).to_vec();
                    sites.retain(|s| *s != data);
                    store["sites"] = json!(sites);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Website Removed".into(), site))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Stats { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_end_now() {
        let now = kit::when("2026-03-10T12:00:00Z").unwrap();
        assert_eq!(period("day", now), "day");
        assert_eq!(period("48h", now), json!(["2026-03-08T12:00:00.000Z", "2026-03-10T12:00:00.000Z"]));
        assert_eq!(period("30d", now)[0], "2026-02-08T12:00:00.000Z");
        assert_eq!(period("nonsense", now), "day");
    }

    #[test]
    fn domains_are_cleaned() {
        assert_eq!(domain(" HTTPS://Example.com/a?b ").as_deref(), Some("example.com"));
        assert_eq!(domain("пример.рф").as_deref(), Some("пример.рф"));
        for bad in ["", "https://", "a b.com", "user@example.com", &"x".repeat(300)] {
            assert_eq!(domain(bad), None, "{bad}");
        }
    }

    #[test]
    fn figures_read_well() {
        assert_eq!(number(&json!(1234567)), "1 234 567");
        assert_eq!(number(&json!(12.4)), "12");
        assert_eq!(number(&Value::Null), "–");
        assert_eq!(seconds(&json!(59.4)), "59 s");
        assert_eq!(seconds(&json!(125)), "2 min 5 s");
        assert_eq!(complaint(&json!({"success": false, "error": {"issues": [{"message": "Bad site"}]}})), "Bad site");
        assert_eq!(complaint(&json!({"message": "No"})), "No");
        assert_eq!(complaint(&json!([])), "");
    }
}
