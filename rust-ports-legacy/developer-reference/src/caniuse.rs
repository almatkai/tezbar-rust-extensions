use crate::*;
use chrono::{DateTime, Utc};
use std::{path::PathBuf, sync::OnceLock};

const SIZE: usize = 80;

fn catalog() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../data/caniuse.json"))
            .expect("valid pinned Can I Use data")
    })
}

fn targets(prefs: &Value) -> Result<Vec<(usize, Option<usize>)>, String> {
    let env = prefs["environment"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("production");
    let mut opts = browserslist::Opts {
        env: Some(env.to_owned()),
        ..Default::default()
    };
    let path = text(prefs, "path").trim();
    let targets = if path.is_empty() {
        let query = text(prefs, "defaultQuery").trim();
        browserslist::resolve(&[if query.is_empty() { "defaults" } else { query }], &opts)
    } else {
        let path = match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
            Some(tail) => dirs::home_dir()
                .ok_or("Home directory unavailable")?
                .join(tail),
            None if path == "~" => dirs::home_dir().ok_or("Home directory unavailable")?,
            None => PathBuf::from(path),
        };
        if !path.exists() {
            return Err("Browserslist project path does not exist".into());
        }
        opts.path = Some(path.to_str().ok_or("Invalid project path")?.to_owned());
        browserslist::execute(&opts)
    }
    .map_err(|e| format!("Browserslist: {e}"))?;

    let agents = &catalog()["agents"];
    Ok(targets
        .into_iter()
        .filter(|browser| browser.name() != "op_mini")
        .map(|browser| {
            let Some((index, agent)) = values(agents)
                .enumerate()
                .find(|(_, agent)| agent[0] == browser.name())
            else {
                return (usize::MAX, None);
            };
            let version = values(&agent[2]).position(|version| version[0] == browser.version());
            (index, version)
        })
        .collect())
}

fn status_label(status: &str, brief: bool) -> String {
    if brief {
        return status.to_uppercase();
    }
    match status {
        "ls" => "WHATWG living standard",
        "rec" => "W3C recommendation",
        "pr" => "W3C proposed recommendation",
        "cr" => "W3C candidate recommendation",
        "wd" => "W3C working draft",
        "other" => "Non-W3C, but reputable",
        "unoff" => "Unofficial",
        _ => "Status unknown",
    }
    .to_owned()
}

fn target_status(feature: &Value, targets: &Value) -> &'static str {
    let mut complete = true;
    for target in values(targets) {
        let browser = target[0].as_u64().unwrap_or(u64::MAX) as usize;
        let Some(version) = target[1].as_u64() else {
            complete = false;
            continue;
        };
        let flags = feature[3]
            .get(browser)
            .and_then(Value::as_str)
            .unwrap_or_default();
        match flags.as_bytes().get(version as usize) {
            Some(b'y') => {}
            Some(b'n' | b'a' | b'x' | b'p') => return "Not fully supported by targets",
            _ => complete = false,
        }
    }
    if complete {
        "Supported by targets"
    } else {
        "Target support unknown"
    }
}

pub fn handle(state: &mut Value, action: &str, data: &Value) -> CoreResult {
    match action {
        RUN => {
            let prefs = state["preferences"].clone();
            match targets(&prefs) {
                Ok(result) => state["targets"] = json!(result),
                Err(error) => state["configError"] = json!(error),
            }
        }
        SEARCH => {}
        "details" => {
            state["feature"] = data.clone();
            state["catalogQuery"] = state["query"].clone();
            state["catalogPage"] = state["page"].clone();
            state["query"] = json!("");
        }
        "back" => {
            state["feature"] = Value::Null;
            state["query"] = state["catalogQuery"].clone();
            state["page"] = state["catalogPage"].clone();
        }
        "page" => state["page"] = data.clone(),
        _ => return Err("Unsupported Can I Use action".into()),
    }
    let prefs = &state["preferences"];
    let brief = prefs["briefMode"] == true;
    let query = text(state, "query");
    let mut view = View::default();
    let mut props = json!({});
    let mut rows = Vec::new();
    if let Some(id) = state["feature"].as_str() {
        let feature = values(&catalog()["features"])
            .find(|feature| feature[0] == id)
            .ok_or("Feature is no longer available")?;
        let title = feature[1].as_str().unwrap_or(id).to_owned();
        let back = view.action("Back to Features", "back", Value::Null);
        let open = view.action(
            "Open in Browser",
            "open",
            format!("https://caniuse.com/{id}"),
        );
        props["backActionId"] = json!(back);
        props["actionIds"] = json!([open, back]);
        for (index, agent) in values(&catalog()["agents"]).enumerate() {
            let key = agent[0].as_str().unwrap_or_default();
            let name = agent[1].as_str().unwrap_or_default();
            if key == "op_mini" || !matches_query(&format!("{name} {key}"), query) {
                continue;
            }
            let flags = feature[3][index].as_str().unwrap_or_default();
            let summary = browser_summary(flags, &agent[2], prefs);
            rows.push(row(key, name, &summary, vec![open.clone(), back.clone()]));
        }
        if rows.is_empty() {
            rows.push(empty("No matching browsers"));
        }
        return Ok(view.list(state, &title, "Search browsers", props, rows));
    }

    let filtered: Vec<_> = values(&catalog()["features"])
        .filter(|feature| {
            matches_query(
                &format!(
                    "{} {}",
                    feature[0].as_str().unwrap_or_default(),
                    feature[1].as_str().unwrap_or_default()
                ),
                query,
            )
        })
        .collect();
    let index = page(state);
    let mut navigation = Vec::new();
    if index > 0 {
        navigation.push(view.action("Previous Page", "page", json!(index - 1)));
    }
    if (index + 1) * SIZE < filtered.len() {
        navigation.push(view.action("Next Page", "page", json!(index + 1)));
    }
    props["actionIds"] = json!(navigation);
    for feature in filtered.into_iter().skip(index * SIZE).take(SIZE) {
        let id = feature[0].as_str().unwrap_or_default();
        let title = feature[1].as_str().unwrap_or(id);
        let status = status_label(feature[2].as_str().unwrap_or_default(), brief);
        let details = view.action("Show Details", "details", id);
        let open = view.action(
            "Open in Browser",
            "open",
            format!("https://caniuse.com/{id}"),
        );
        let mut actions = vec![details, open];
        actions.extend(navigation.iter().cloned());
        let mut item = row(id, title, &status, actions);
        if values(&state["targets"]).next().is_some() {
            item["props"]["accessories"] =
                json!([{"text":target_status(feature, &state["targets"])}]);
        }
        rows.push(item);
    }
    if rows.is_empty() {
        rows.push(empty("No matching technologies"));
    }
    if let Some(error) = state["configError"].as_str() {
        rows = vec![section(error, rows)];
    }
    Ok(view.list(state, "Can I Use", "Search technologies", props, rows))
}

fn browser_summary(flags: &str, versions: &Value, prefs: &Value) -> String {
    let flags = flags.as_bytes();
    let (label, version) = if let Some(index) = flags.iter().position(|&c| c == b'y') {
        ("Supported since", Some(index))
    } else if let Some(index) = flags.iter().position(|c| matches!(c, b'a' | b'x')) {
        (
            "Partial support",
            (prefs["showPartialSupport"] == true).then_some(index),
        )
    } else if flags.contains(&b'u') {
        ("Support unknown", None)
    } else {
        ("Not supported", None)
    };
    let Some(index) = version else {
        return label.to_owned();
    };
    let version = &versions[index];
    let version_name = version[0].as_str().unwrap_or_default();
    let mut summary = format!("{label} {version_name}");
    if prefs["showReleaseDate"] != false {
        if let Some(date) = version[1]
            .as_i64()
            .and_then(|unix| DateTime::<Utc>::from_timestamp(unix, 0))
        {
            let format = if prefs["briefMode"] == true {
                "%b %-d, %Y"
            } else {
                "%B %-d, %Y"
            };
            summary.push_str(&format!(" ({})", date.format(format)));
        }
    }
    summary
}
