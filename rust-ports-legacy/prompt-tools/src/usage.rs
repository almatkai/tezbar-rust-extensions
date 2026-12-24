mod collector;

use crate::*;
use chrono::{Datelike, Duration, Local, NaiveDate};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const COMMANDS: &[&str] = &["ccusage", "menubar-ccusage", "claude-code-stats"];
const STORE: &str = "aggregate-usage";

#[derive(Clone, Copy, Default)]
struct Usage {
    tokens: u64,
    input: u64,
    output: u64,
    cost: f64,
    recorded_cost: bool,
    missing_cost: bool,
}

impl Usage {
    fn read(value: &Value) -> Result<Self, String> {
        let counts = &value["tokenCounts"];
        let number = |key, nested| match value.get(key).or_else(|| counts.get(nested)) {
            Some(v) => v
                .as_u64()
                .filter(|n| *n <= 1_000_000_000_000_000)
                .ok_or("Invalid token count"),
            None => Ok(0),
        };
        let input = number("inputTokens", "inputTokens")?;
        let output = number("outputTokens", "outputTokens")?;
        let tokens = if value.get("totalTokens").is_some() {
            number("totalTokens", "totalTokens")?
        } else {
            input
                + output
                + number("cacheCreationTokens", "cacheCreationInputTokens")?
                + number("cacheReadTokens", "cacheReadInputTokens")?
        };
        let cost = match value
            .get("totalCost")
            .or_else(|| value.get("cost"))
            .or_else(|| value.get("costUSD"))
        {
            Some(v) => Some(
                v.as_f64()
                    .filter(|n| (0.0..=1_000_000_000.0).contains(n))
                    .ok_or("Invalid total cost")?,
            ),
            None => None,
        };
        Ok(Self {
            tokens,
            input,
            output,
            cost: cost.unwrap_or_default(),
            recorded_cost: cost.is_some(),
            missing_cost: cost.is_none(),
        })
    }

    fn add(&mut self, other: Self) {
        self.tokens = self.tokens.saturating_add(other.tokens);
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cost += other.cost;
        self.recorded_cost |= other.recorded_cost;
        self.missing_cost |= other.missing_cost;
    }

    fn has_cost(self) -> bool {
        self.recorded_cost && !self.missing_cost
    }

    fn data(self) -> Value {
        let mut data =
            json!({"totalTokens":self.tokens,"inputTokens":self.input,"outputTokens":self.output});
        if self.has_cost() {
            data["totalCost"] = json!(self.cost);
        }
        data
    }

    fn label(self) -> String {
        if self.has_cost() {
            format!("$ {:.2} · {} tokens", self.cost, self.tokens)
        } else {
            format!("{} tokens · cost unavailable", self.tokens)
        }
    }

    fn cost_label(self) -> String {
        if self.has_cost() {
            format!("${:.2}", self.cost)
        } else {
            "—".into()
        }
    }

    fn ratio(self) -> String {
        if self.output == 0 {
            "—".into()
        } else {
            format!("{:.2}", self.input as f64 / self.output as f64)
        }
    }
}

fn parse_report(raw: &str) -> CoreResult {
    let raw = required_text(raw, 1_000_000, "Aggregate JSON")?;
    let input: Value =
        serde_json::from_str(raw).map_err(|_| "Enter a ccusage aggregate JSON report")?;
    let mut cleaned = serde_json::Map::new();
    for (kind, key) in [
        ("daily", "date"),
        ("monthly", "month"),
        ("sessions", "sessionId"),
    ] {
        let Some(report) = input.get(kind) else {
            continue;
        };
        let report = report
            .as_array()
            .filter(|r| r.len() <= 2000)
            .ok_or("Each report must contain at most 2000 aggregate rows")?;
        let mut rows = Vec::with_capacity(report.len());
        let mut seen = BTreeSet::new();
        for item in report {
            let label = required_text(text(item, key), 128, "Report row label")?;
            if label.chars().any(char::is_control)
                || (kind == "daily" && NaiveDate::parse_from_str(label, "%Y-%m-%d").is_err())
                || (kind == "monthly"
                    && NaiveDate::parse_from_str(&format!("{label}-01"), "%Y-%m-%d").is_err())
            {
                return Err("Invalid aggregate row label".into());
            }
            if !seen.insert(label) {
                return Err("Duplicate report row label".into());
            }
            let mut row = Usage::read(item)?.data();
            row[key] = json!(label);
            if let Some(models) = item.get("modelBreakdowns") {
                let models = models
                    .as_array()
                    .filter(|r| r.len() <= 40)
                    .ok_or("Invalid model breakdown")?;
                let mut result = Vec::with_capacity(models.len());
                for model in models {
                    let name = required_text(text(model, "modelName"), 128, "Model name")?;
                    let mut model_usage = Usage::read(model)?.data();
                    model_usage["modelName"] = json!(name);
                    result.push(model_usage);
                }
                row["modelBreakdowns"] = json!(result);
            }
            rows.push(row);
        }
        cleaned.insert(kind.into(), json!(rows));
    }
    if cleaned.is_empty() {
        return Err("Expected a daily, monthly, or sessions aggregate report".into());
    }
    Ok(Value::Object(cleaned))
}

fn sum<'a>(rows: impl Iterator<Item = &'a Value>) -> Usage {
    let mut result = Usage::default();
    for row in rows.filter_map(|row| Usage::read(row).ok()) {
        result.add(row);
    }
    result
}

fn month_total(store: &Value, month: &str) -> Usage {
    entries(&store["monthly"])
        .find(|row| text(row, "month") == month)
        .and_then(|row| Usage::read(row).ok())
        .unwrap_or_else(|| {
            sum(entries(&store["daily"]).filter(|row| text(row, "date").starts_with(month)))
        })
}

fn stats(store: &Value, prefs: &Value, today: NaiveDate) -> String {
    if !["daily", "monthly"]
        .iter()
        .any(|key| store[*key].is_array())
    {
        return "Import a daily or monthly ccusage report in Claude Usage.".into();
    }
    let day = today.to_string();
    let daily = sum(entries(&store["daily"]).filter(|row| text(row, "date") == day));
    let monthly = month_total(store, &day[..7]);
    let template = text(prefs, "subtitleTemplate");
    let template = if template.is_empty() {
        "Today: {dailyCost}"
    } else {
        template
    };
    let mut output: String = template.chars().take(240).collect();
    for (key, value) in [
        ("{dailyCost}", daily.cost_label()),
        ("{dailyTokens}", daily.tokens.to_string()),
        ("{dailyInputTokens}", daily.input.to_string()),
        ("{dailyOutputTokens}", daily.output.to_string()),
        ("{dailyRatio}", daily.ratio()),
        ("{monthlyCost}", monthly.cost_label()),
        ("{monthlyTokens}", monthly.tokens.to_string()),
        ("{monthlyRatio}", monthly.ratio()),
        ("{usageLimit}", "—".into()),
    ] {
        output = output.replace(key, &value);
    }
    output
}

const SECTIONS: &[(&str, &str, &str)] = &[
    ("today", "Today", "showToday"),
    ("week", "This Week", "showThisWeek"),
    ("month", "This Month", "showThisMonth"),
    ("sessions", "Sessions", "showSessions"),
    ("costs", "Costs", "showCosts"),
    ("models", "Models", "showModels"),
];

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    verb: &str,
    values: &Value,
    state: &mut Value,
    payload: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let today = Local::now().date_naive();
    let day = today.to_string();
    let week =
        (today - Duration::days(i64::from(today.weekday().num_days_from_monday()))).to_string();
    let week_end = (today - Duration::days(i64::from(today.weekday().num_days_from_monday()))
        + Duration::days(6))
    .to_string();
    let month = &day[..7];

    let mut view = View::default();
    if verb == "import" || state["importing"] == true && verb.is_empty() {
        state["importing"] = json!(true);
        let back = view.action("Back to Usage", "back", Value::Null);
        return Ok(view.form(state,"Import Usage Report",vec![
            field("Form.TextArea","report","ccusage Aggregate JSON","",true),
            description("Paste a daily, monthly, or sessions aggregate report. Only dates, session labels, token counts, cost and model breakdowns are kept."),
        ],("Import Report","save"),vec![back]));
    }
    if verb == "save" {
        let report = parse_report(text(values, "report"))?;
        sdk::update_store(ctx, STORE, move |store| {
            for (key, value) in report.as_object().unwrap() {
                store[key] = value.clone();
            }
            Ok(())
        })
        .await?;
        state["importing"] = json!(false);
    } else if verb == "back" {
        state["importing"] = json!(false);
    }
    let configured_path = text(prefs, "usageLogsDirectory").trim();
    if !configured_path.is_empty() && (matches!(operation, RUN | REFRESH) || verb == "rescan") {
        let path = PathBuf::from(configured_path);
        let report = tokio::task::spawn_blocking(move || collector::collect(&path))
            .await
            .map_err(|_| "The local usage scan did not finish")?;
        match report {
            Ok(report) => {
                state["localReport"] = report;
                state["scanError"] = Value::Null;
            }
            Err(error) => state["scanError"] = json!(error),
        }
    }
    let scan_error = text(state, "scanError").to_owned();
    let imported = sdk::read_store(ctx, STORE).await?;
    let has_local = state["localReport"].is_object();
    let store = if has_local {
        &state["localReport"]
    } else {
        &imported
    };
    if command == "claude-code-stats" {
        return if operation == RUN {
            if !scan_error.is_empty()
                && !has_local
                && imported.as_object().is_none_or(|rows| rows.is_empty())
            {
                return Ok(sdk::no_view(&scan_error));
            }
            Ok(sdk::no_view(&stats(store, prefs, today)))
        } else {
            Ok(sdk::unchanged())
        };
    }
    let daily = sum(entries(&store["daily"]).filter(|row| text(row, "date") == day));
    let weekly = sum(entries(&store["daily"]).filter(|row| {
        let date = text(row, "date");
        date >= week.as_str() && date <= week_end.as_str()
    }));
    let monthly = month_total(store, month);
    if command == "menubar-ccusage" {
        if operation == CALL {
            return Ok(sdk::unchanged());
        }
        let total = ["daily", "monthly", "sessions"]
            .into_iter()
            .find(|key| store[*key].is_array())
            .map_or(Usage::default(), |key| sum(entries(&store[key])));
        let has_report = ["daily", "monthly", "sessions"]
            .iter()
            .any(|key| store[*key].is_array());
        let mut children = Vec::new();
        if has_report {
            for (label, key, usage) in [
                ("Today", "sectionTodayUsage", daily),
                ("This week", "sectionThisWeek", weekly),
                ("This month", "sectionMonthlyUsage", monthly),
                (
                    if has_local {
                        "Local total"
                    } else {
                        "Imported total"
                    },
                    "sectionTotalUsage",
                    total,
                ),
            ] {
                if prefs[key] != false {
                    let title = format!("{label}: {}", usage.label());
                    let id = view.action("Copy Usage", "copy", json!(title));
                    children.push(menu_item(&title, &id));
                }
            }
        } else {
            children.push(menu_item("Import a report in Claude Usage", ""));
        }
        if !scan_error.is_empty() {
            children.push(menu_item(&scan_error, ""));
        }
        let title = if has_report && daily.has_cost() {
            format!("Claude {}", daily.cost_label())
        } else if has_report {
            format!("Claude {} tokens", daily.tokens)
        } else {
            "Claude Usage".into()
        };
        return Ok(view.finish(
            state,
            "Claude Usage in Menu Bar",
            node("MenuBarExtra", json!({"title":title}), children),
        ));
    }

    let visible: Vec<_> = SECTIONS
        .iter()
        .filter(|(_, _, key)| prefs[*key] != false)
        .collect();
    let preferred = match text(prefs, "defaultView") {
        "thisWeek" => "week",
        "thisMonth" => "month",
        value => value,
    };
    let section = if verb == "section" {
        text(values, "value")
    } else {
        text(state, "section")
    };
    let section = visible
        .iter()
        .find(|(key, _, _)| *key == section)
        .or_else(|| visible.iter().find(|(key, _, _)| *key == preferred))
        .or_else(|| visible.first())
        .map_or("", |(key, _, _)| *key);
    let mut rows = Vec::new();
    let mut add = |title: &str, usage: Usage| {
        let subtitle = usage.label();
        let copy = view.action("Copy Usage", "copy", json!(format!("{title}: {subtitle}")));
        rows.push(row(
            &format!("usage-{}", rows.len()),
            title,
            &subtitle,
            &[copy],
        ));
    };
    match section {
        "today" if store["daily"].is_array() => add(&format!("Today · {day}"), daily),
        "week" if store["daily"].is_array() => add(&format!("This Week · {week}"), weekly),
        "month" if store["daily"].is_array() || store["monthly"].is_array() => {
            add(&format!("This Month · {month}"), monthly)
        }
        "sessions" => {
            for entry in entries(&store["sessions"]).rev().take(100) {
                add(text(entry, "sessionId"), Usage::read(entry)?);
            }
        }
        "costs" => {
            let key = if store["monthly"].is_array() {
                "monthly"
            } else {
                "daily"
            };
            let mut reports: Vec<_> = entries(&store[key]).collect();
            let label = if key == "monthly" { "month" } else { "date" };
            reports.sort_by_key(|entry| std::cmp::Reverse(text(entry, label)));
            for entry in reports.into_iter().take(100) {
                add(text(entry, label), Usage::read(entry)?);
            }
        }
        "models" => {
            let report = ["daily", "monthly", "sessions"].into_iter().find(|key| {
                entries(&store[*key]).any(|entry| {
                    entry["modelBreakdowns"]
                        .as_array()
                        .is_some_and(|models| !models.is_empty())
                })
            });
            let mut totals: BTreeMap<&str, Usage> = BTreeMap::new();
            if let Some(report) = report {
                for model in
                    entries(&store[report]).flat_map(|row| entries(&row["modelBreakdowns"]))
                {
                    totals
                        .entry(text(model, "modelName"))
                        .or_default()
                        .add(Usage::read(model)?);
                }
            }
            for (model, usage) in totals.into_iter().take(100) {
                add(model, usage);
            }
        }
        _ => {}
    }
    let import = view.action("Import Usage Report", "import", Value::Null);
    let mut actions = vec![import];
    if !configured_path.is_empty() {
        actions.push(view.action("Rescan Local Usage", "rescan", Value::Null));
    }
    let chooser = view.bind("Usage Section", "section", Value::Null, "Action");
    if !scan_error.is_empty() {
        rows.insert(
            0,
            row("local-scan-error", "Local Usage Scan", &scan_error, &[]),
        );
    }
    let mut root = list(
        rows,
        "Filter usage",
        "No aggregate data for this section",
        &actions,
    );
    if !visible.is_empty() {
        root["props"]["searchBarAccessory"] = node(
            "List.Dropdown",
            json!({"value":section,"tooltip":"Usage Section","actionId":chooser}),
            visible
                .iter()
                .map(|(key, title, _)| {
                    node(
                        "List.Dropdown.Item",
                        json!({"value":key,"title":title}),
                        vec![],
                    )
                })
                .collect(),
        );
    }
    state["section"] = json!(section);
    Ok(view.finish(state, "Claude Usage", root))
}
