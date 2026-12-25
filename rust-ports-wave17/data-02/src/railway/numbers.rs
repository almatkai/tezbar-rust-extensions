//! What a service uses, and what a workspace costs.
use super::{api::{self, Place, Rail}, look, services};
use crate::kit::{self, array, id, text, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};

const METRICS: &str = "query metrics($environmentId: String, $serviceId: String, $startDate: DateTime!, $measurements: [MetricMeasurement!]!, $sampleRateSeconds: Int) { \
     metrics(environmentId: $environmentId, serviceId: $serviceId, startDate: $startDate, measurements: $measurements, sampleRateSeconds: $sampleRateSeconds) { measurement values { ts value } } }";
const CONTEXT: &str = "query workspaceUsageContext($workspaceId: String!) { workspace(workspaceId: $workspaceId) { id name customer { currentUsage billingPeriod { start end } usageLimit { softLimit hardLimit isOverLimit } } } }";
const USAGE: &str = "query workspaceUsage($workspaceId: String!, $measurements: [MetricMeasurement!]!, $startDate: DateTime!, $endDate: DateTime!) { \
     usage(workspaceId: $workspaceId, measurements: $measurements, groupBy: [PROJECT_ID], startDate: $startDate, endDate: $endDate, includeDeleted: true) { measurement value tags { projectId } } \
     projects(first: 5000, includeDeleted: true, workspaceId: $workspaceId) { edges { node { id name deletedAt } } } }";
const ESTIMATE: &str = "query workspaceEstimatedUsage($workspaceId: String!, $measurements: [MetricMeasurement!]!) { \
     estimatedUsage(workspaceId: $workspaceId, measurements: $measurements, includeDeleted: true) { measurement estimatedValue } }";

/// Name, title, hours, seconds between two values.
const RANGES: [(&str, &str, i64, u32); 4] = [("1h", "Last Hour", 1, 30), ("6h", "Last 6 Hours", 6, 60), ("1d", "Last Day", 24, 240), ("7d", "Last 7 Days", 168, 3600)];

struct Metric {
    title: &'static str,
    icon: &'static str,
    color: &'static str,
    usage: &'static str,
    limit: &'static str,
    format: fn(f64) -> String,
}

const METRIC_ROWS: [Metric; 5] = [
    Metric { title: "CPU", icon: "chip", color: "#8B5CF6", usage: "CPU_USAGE", limit: "CPU_LIMIT", format: look::cpu },
    Metric { title: "Memory", icon: "layers", color: "#3B82F6", usage: "MEMORY_USAGE_GB", limit: "MEMORY_LIMIT_GB", format: look::gigabytes },
    Metric { title: "Network Egress", icon: "upload", color: "#10B981", usage: "NETWORK_TX_GB", limit: "", format: look::gigabytes },
    Metric { title: "Network Ingress", icon: "download", color: "#F59E0B", usage: "NETWORK_RX_GB", limit: "", format: look::gigabytes },
    Metric { title: "Volume", icon: "drive", color: "#EC4899", usage: "DISK_USAGE_GB", limit: "", format: look::gigabytes },
];

/// Railway's prices for one unit in one minute; for traffic, for one GB.
const MONTH: f64 = 43_200.0;
const PRICES: [(&str, &str, &str, f64); 5] = [
    ("CPU_USAGE", "CPU", "chip", 20.0 / MONTH),
    ("MEMORY_USAGE_GB", "Memory", "layers", 10.0 / MONTH),
    ("NETWORK_TX_GB", "Egress", "upload", 0.05),
    ("DISK_USAGE_GB", "Volume", "drive", 0.15 / MONTH),
    ("BACKUP_USAGE_GB", "Backup", "folder", 0.15 / MONTH),
];

fn range(screen: &Value) -> (&'static str, &'static str, i64, u32) {
    RANGES.into_iter().find(|(name, ..)| *name == text(screen, "range")).unwrap_or(RANGES[0])
}

pub async fn load_metrics(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    let place = Place::of(screen);
    let (_, _, hours, seconds) = range(screen);
    let start = chrono::Utc::now().checked_sub_signed(chrono::TimeDelta::hours(hours)).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let wanted: Vec<&str> = METRIC_ROWS.iter().flat_map(|metric| [metric.usage, metric.limit]).filter(|name| !name.is_empty()).collect();
    let ask = json!({"environmentId": place.environment, "serviceId": place.service, "startDate": start, "measurements": wanted, "sampleRateSeconds": seconds});
    screen["metrics"] = rail.ask(METRICS, ask).await?["metrics"].take();
    Ok(())
}

/// The values of a measurement in the order of time.
fn points(metrics: &Value, name: &str) -> Vec<(f64, f64)> {
    let values = array(metrics).iter().find(|metric| metric["measurement"] == name).map(|metric| array(&metric["values"])).unwrap_or_default();
    let mut points: Vec<(f64, f64)> = values.iter().filter_map(|one| Some((kit::number(&one["ts"])?, kit::number(&one["value"])?))).collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points
}

pub fn draw_metrics(screen: &Value, view: &mut View) -> Page {
    let place = Place::of(screen);
    let (name, title, ..) = range(screen);
    let actions = vec![view.action("Open in Railway", "open", place.url()), kit::refresh(view)];
    let mut rows = vec![];
    for metric in METRIC_ROWS.iter().filter(|metric| kit::matches(text(screen, "query"), metric.title)) {
        let points = points(&screen["metrics"], metric.usage);
        let Some((_, current)) = points.last().copied() else { continue };
        let max = points.iter().map(|(_, value)| *value).fold(0.0, f64::max);
        // A service without a volume reports zeros.
        if metric.title == "Volume" && max <= 0.0 {
            continue;
        }
        let average = points.iter().map(|(_, value)| value).sum::<f64>() / f64::from(u32::try_from(points.len()).unwrap_or(u32::MAX));
        let limit = self::points(&screen["metrics"], metric.limit).last().map(|(_, value)| *value);
        let used = limit.filter(|limit| *limit > 0.0).map(|limit| current / limit * 100.0);
        let color = used.map_or("secondary-text", look::load_color);
        let format = metric.format;
        let facts = vec![
            kit::fact("Current", format(current)), kit::fact("Average", format(average)), kit::fact("Max", format(max)), kit::fact("Limit", limit.map(format).unwrap_or_default()),
            kit::tagged("Utilization", used.map(look::percent).unwrap_or_default(), color), Fact::Line, kit::fact("Time Range", title),
        ];
        let accessories = vec![kit::tag(format(current), color)];
        let mut row = Row { id: metric.usage, title: metric.title, icon: kit::icon(metric.icon, metric.color), accessories, actions: actions.clone(), ..Row::default() }.build();
        kit::aside(&mut row, &look::chart(&points, metric.color, format, limit), facts);
        rows.push(row);
    }
    let empty = rows.is_empty();
    if empty {
        rows.push(kit::nothing(screen, "No Metrics", &format!("{} has no metrics for the {}", place.service_name, title.to_lowercase()), &actions));
    }
    rows.push(view.dropdown("Time Range", name, "range", RANGES.iter().map(|(name, title, ..)| (*name, *title))));
    let mut root = kit::searchable(screen, "Search metrics", false, rows);
    root["props"]["isShowingDetail"] = json!(!empty);
    Page::new(format!("{} · Metrics", place.service_name), root)
}

pub async fn load_usage(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    if rail.of_project {
        return Err(Fault::setup("Usage Needs an Account or Workspace Token", "Project tokens can't read billing information. Enter another token and change its type in the extension settings.", None));
    }
    if screen["workspaces"].is_null() {
        screen["workspaces"] = json!(rail.workspaces().await?);
    }
    let all = array(&screen["workspaces"]);
    let Some(workspace) = all.iter().find(|one| one["id"] == screen["workspace"]).or(all.first()).map(|one| id(&one["id"])) else { return Ok(()) };
    let data = rail.ask(CONTEXT, json!({"workspaceId": workspace})).await?;
    let customer = &data["workspace"]["customer"];
    let period = &customer["billingPeriod"];
    let names: Vec<&str> = PRICES.iter().map(|(name, ..)| *name).collect();
    let (usage, estimate) = tokio::join!(
        rail.ask(USAGE, json!({"workspaceId": workspace, "measurements": names, "startDate": period["start"], "endDate": period["end"]})),
        rail.ask(ESTIMATE, json!({"workspaceId": workspace, "measurements": names})),
    );
    // Without the estimate, the rest is still worth showing.
    screen["bill"] = bill(customer, &usage?, estimate.ok().as_ref());
    screen["workspace"] = json!(workspace);
    Ok(())
}

fn price(sample: &Value, field: &str) -> f64 {
    let price = PRICES.iter().find(|(name, ..)| *name == text(sample, "measurement")).map_or(0.0, |(.., price)| *price);
    kit::number(&sample[field]).unwrap_or(0.0) * price
}

fn bill(customer: &Value, usage: &Value, estimate: Option<&Value>) -> Value {
    let samples = array(&usage["usage"]);
    let sum = |fits: &dyn Fn(&Value) -> bool| samples.iter().filter(|sample| fits(sample)).map(|sample| price(sample, "value")).sum::<f64>();
    let measured = sum(&|_| true);
    let current = kit::number(&customer["currentUsage"]).unwrap_or(measured);
    // What Railway charges beyond the measured use, such as seats, comes on top of the estimate.
    let estimate = estimate.map(|data| array(&data["estimatedUsage"]).iter().map(|one| price(one, "estimatedValue")).sum::<f64>() + (current - measured).max(0.0));
    let items: Vec<Value> = PRICES.iter().map(|(name, label, icon, _)| json!({"label": label, "icon": icon, "cost": sum(&|sample| sample["measurement"] == *name)})).collect();
    let mut projects = std::collections::HashMap::new();
    for sample in samples {
        *projects.entry(id(&sample["tags"]["projectId"])).or_insert(0.0) += price(sample, "value");
    }
    let projects = api::nodes(&usage["projects"]).into_iter().map(|one| json!({"id": one["id"], "name": one["name"], "deleted": !one["deletedAt"].is_null(), "cost": projects.get(&id(&one["id"])).copied().unwrap_or(0.0)}));
    let costs = |one: &Value| one["cost"].as_f64().unwrap_or(0.0);
    let mut projects: Vec<Value> = projects.filter(|one| costs(one) > 0.0).collect();
    projects.sort_by(|a, b| costs(b).total_cmp(&costs(a)));
    let limit = &customer["usageLimit"];
    json!({
        "start": customer["billingPeriod"]["start"], "end": customer["billingPeriod"]["end"], "current": current, "estimate": estimate, "limit": limit,
        "items": items.into_iter().filter(|one| costs(one) > 0.0).collect::<Vec<_>>(), "projects": projects,
    })
}

pub fn draw_usage(screen: &Value, view: &mut View) -> Page {
    let workspaces = array(&screen["workspaces"]);
    let Some(workspace) = workspaces.iter().find(|one| one["id"] == screen["workspace"]) else {
        let ids = [kit::refresh(view)];
        return Page::new("Usage", kit::searchable(screen, "Search usage", false, vec![kit::nothing(screen, "No Workspaces", "Your token does not reach a workspace.", &ids)]));
    };
    let address = kit::address(&format!("{}/workspace/usage", api::WEB), &[("workspaceId", text(workspace, "id"))]);
    let mut common = vec![view.action("Open Usage in Railway", "open", address)];
    kit::key(view, &["cmd"], "o");
    common.push(kit::refresh(view));

    let bill = &screen["bill"];
    let amount = |value: &Value| value.as_f64().unwrap_or(0.0);
    let (current, limit) = (amount(&bill["current"]), &bill["limit"]);
    let day = |name: &str| kit::moment(text(bill, name), "%b %-d");
    let period = format!("Current Billing Period: {} – {}", day("start"), day("end"));
    let money = |value: &Value| kit::note(look::usd(amount(value)));
    let share = |one: &Value, all: &Value| {
        let total: f64 = array(all).iter().map(|one| amount(&one["cost"])).sum();
        kit::note(if total > 0.0 { look::percent(amount(&one["cost"]) / total * 100.0) } else { String::new() })
    };
    let mut rows: Vec<(String, Value)> = vec![];
    let mut add = |heading: &str, row: Row| {
        if kit::matches(text(screen, "query"), row.title) {
            rows.push((heading.to_owned(), row.build()));
        }
    };
    let mut actions = vec![kit::copy(view, "Copy Amount", &look::usd(current), "Copied Amount")];
    actions.extend(common.iter().cloned());
    add(&period, Row { id: "current", title: "Current Usage", icon: kit::icon("coins", "green"), accessories: vec![money(&bill["current"])], actions, ..Row::default() });
    if bill["estimate"].is_number() {
        add(&period, Row { id: "estimate", title: "Estimated Bill", subtitle: "Projected for the end of the period", icon: kit::icon("line-chart", "blue"), accessories: vec![money(&bill["estimate"])], actions: common.clone() });
    }
    if limit.is_object() {
        let soft = kit::number(&limit["softLimit"]).map(|soft| format!("Soft {}", look::usd(soft)));
        let hard = kit::number(&limit["hardLimit"]).filter(|hard| *hard > 0.0);
        let subtitle: Vec<String> = soft.into_iter().chain(hard.map(|hard| format!("Hard {}", look::usd(hard)))).collect();
        let used = hard.map(|hard| current / hard * 100.0);
        let accessories = match used {
            _ if limit["isOverLimit"] == true => vec![kit::tag("Over Limit", "red")],
            Some(used) => vec![kit::tag(format!("{} used", look::percent(used)), look::load_color(used))],
            None => vec![],
        };
        add(&period, Row { id: "limit", title: "Usage Limit", subtitle: &subtitle.join(" · "), icon: kit::icon("warning", "secondary-text"), accessories, actions: common.clone() });
    }
    for item in array(&bill["items"]) {
        let accessories = vec![share(item, &bill["items"]), money(&item["cost"])];
        add("Cost Breakdown", Row { id: text(item, "label"), title: text(item, "label"), icon: kit::icon(text(item, "icon"), "secondary-text"), accessories, actions: common.clone(), ..Row::default() });
    }
    let (projects, hidden) = kit::window(screen, array(&bill["projects"]).iter(), |project| text(project, "name").to_owned());
    for project in projects {
        let (id, name, deleted) = (text(project, "id"), text(project, "name"), project["deleted"] == true);
        let mut actions = vec![];
        if !deleted {
            actions.extend([view.action("Show Services", "push", services::screen(id, name)), view.action("Open Project in Railway", "open", api::project_url(id, ""))]);
        }
        actions.extend(common.iter().cloned());
        let accessories = vec![kit::tag(if deleted { "Deleted" } else { "" }, "secondary-text"), share(project, &bill["projects"]), money(&project["cost"])];
        add("Projects", Row { id, title: name, icon: kit::icon("folder", "secondary-text"), accessories, actions, ..Row::default() });
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Usage", "", &common));
    }
    if workspaces.len() > 1 {
        children.push(view.dropdown("Select Workspace", text(workspace, "id"), "workspace", workspaces.iter().map(|one| (text(one, "id"), text(one, "name")))));
    }
    Page::new(format!("Usage · {}", text(workspace, "name")), kit::searchable(screen, "Search usage", hidden, children))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bill_adds_up() {
        let usage = json!({
            "usage": [
                {"measurement": "CPU_USAGE", "value": 4320, "tags": {"projectId": "a"}}, {"measurement": "NETWORK_TX_GB", "value": "20", "tags": {"projectId": "b"}},
                {"measurement": "UNKNOWN", "value": 9, "tags": {"projectId": "b"}}, {"measurement": "CPU_USAGE", "value": null, "tags": null},
            ],
            "projects": {"edges": [{"node": {"id": "b", "name": "Б", "deletedAt": "x"}}, {"node": {"id": "a", "name": "A", "deletedAt": null}}, {"node": {"id": "c", "name": "C"}}]},
        });
        let estimate = json!({"estimatedUsage": [{"measurement": "CPU_USAGE", "estimatedValue": 8640}]});
        let bill = bill(&json!({"currentUsage": 5}), &usage, Some(&estimate));
        let near = |value: &Value, wanted: f64| (value.as_f64().unwrap() - wanted).abs() < 1e-9;
        // 2 $ of CPU and 1 $ of traffic are measured; 2 $ more were charged.
        assert!(near(&bill["estimate"], 6.0) && near(&bill["items"][0]["cost"], 2.0) && near(&bill["items"][1]["cost"], 1.0), "{bill}");
        let names: Vec<&str> = array(&bill["projects"]).iter().map(|one| text(one, "name")).collect();
        assert_eq!((names, &bill["projects"][1]["deleted"]), (vec!["A", "Б"], &json!(true)));
        let without = super::bill(&json!({}), &usage, None);
        assert!(near(&without["current"], 3.0) && without["estimate"].is_null());
    }

    #[test]
    fn values_are_in_order() {
        let metrics = json!([{"measurement": "CPU_USAGE", "values": [{"ts": 2, "value": 1}, {"ts": 1, "value": 0.5}, {"ts": null, "value": 1}]}]);
        assert_eq!(points(&metrics, "CPU_USAGE"), [(1.0, 0.5), (2.0, 1.0)]);
        assert!(points(&metrics, "X").is_empty() && points(&Value::Null, "").is_empty());
        assert_eq!((range(&json!({"range": "7d"})).3, range(&json!({})).0), (3600, "1h"));
    }
}
