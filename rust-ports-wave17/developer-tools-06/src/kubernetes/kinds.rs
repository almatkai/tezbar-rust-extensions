//! The kinds of objects: where the API lists them, which facts a row shows and what a search finds.
use crate::kit::{array, strings, text};
use chrono::{DateTime, Local, Utc};
use serde_json::{Map, Value};

pub struct Kind {
    pub command: &'static str,
    pub name: &'static str,
    /// The group and version, as in `apiVersion`.
    pub version: &'static str,
    pub plural: &'static str,
    pub namespaced: bool,
}

const fn kind(command: &'static str, name: &'static str, version: &'static str, plural: &'static str, namespaced: bool) -> Kind {
    Kind { command, name, version, plural, namespaced }
}

pub const KINDS: [Kind; 17] = [
    kind("get-pods", "Pod", "v1", "pods", true),
    kind("get-deployments", "Deployment", "apps/v1", "deployments", true),
    kind("get-statefulsets", "StatefulSet", "apps/v1", "statefulsets", true),
    kind("get-nodes", "Node", "v1", "nodes", false),
    kind("get-daemonsets", "DaemonSet", "apps/v1", "daemonsets", true),
    kind("get-services", "Service", "v1", "services", true),
    kind("get-configmaps", "ConfigMap", "v1", "configmaps", true),
    kind("get-endpoints", "Endpoints", "v1", "endpoints", true),
    kind("get-namespaces", "Namespace", "v1", "namespaces", false),
    kind("get-persistentvolumes", "PersistentVolume", "v1", "persistentvolumes", false),
    kind("get-persistentvolumeclaims", "PersistentVolumeClaim", "v1", "persistentvolumeclaims", true),
    kind("get-events", "Event", "v1", "events", true),
    kind("get-limitranges", "LimitRange", "v1", "limitranges", true),
    kind("get-podtemplates", "PodTemplate", "v1", "podtemplates", true),
    kind("get-replicationcontrollers", "ReplicationController", "v1", "replicationcontrollers", true),
    kind("get-resourcequotas", "ResourceQuota", "v1", "resourcequotas", true),
    kind("get-replicasets", "ReplicaSet", "apps/v1", "replicasets", true),
];

pub fn named(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.name == name)
}

pub fn of_command(command: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.command == command)
}

fn at<'a>(item: &'a Value, path: &str) -> &'a str {
    item.pointer(path).and_then(Value::as_str).unwrap_or_default()
}

fn or<'a>(value: &'a str, other: &'a str) -> &'a str {
    if value.is_empty() { other } else { value }
}

fn count(item: &Value, path: &str) -> i64 {
    item.pointer(path).and_then(Value::as_i64).unwrap_or(0)
}

/// An age the way kubectl writes it: precise while it is short, rough later.
fn duration(seconds: i64) -> String {
    let (minutes, hours) = (seconds / 60, seconds / 3600);
    let (days, years) = (hours / 24, hours / (24 * 365));
    let pair = |big: i64, unit: &str, small: i64, part: &str| if small == 0 { format!("{big}{unit}") } else { format!("{big}{unit}{small}{part}") };
    match seconds {
        ..-1 => "<invalid>".into(),
        -1 => "0s".into(),
        _ if seconds < 120 => format!("{seconds}s"),
        _ if minutes < 10 => pair(minutes, "m", seconds % 60, "s"),
        _ if minutes < 180 => format!("{minutes}m"),
        _ if hours < 8 => pair(hours, "h", minutes % 60, "m"),
        _ if hours < 48 => format!("{hours}h"),
        _ if hours < 24 * 8 => pair(days, "d", hours % 24, "h"),
        _ if years < 2 => format!("{days}d"),
        _ if years < 8 => pair(years, "y", days % 365, "d"),
        _ => format!("{years}y"),
    }
}

fn created(item: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(at(item, "/metadata/creationTimestamp")).ok().map(|when| when.to_utc())
}

fn age(item: &Value, now: DateTime<Utc>) -> String {
    created(item).map_or_else(|| "<invalid>".into(), |when| duration(now.signed_duration_since(when).num_seconds()))
}

fn port(port: &Value) -> String {
    let number = port["port"].as_u64().map(|number| number.to_string()).unwrap_or_default();
    match text(port, "protocol") {
        "" | "TCP" => number,
        other => format!("{number}/{other}"),
    }
}

fn ports(list: &Value) -> String {
    array(list).iter().map(port).collect::<Vec<_>>().join(", ")
}

fn addresses(endpoints: &Value) -> String {
    let mut all = array(&endpoints["subsets"])
        .iter()
        .flat_map(|subset| array(&subset["addresses"]).iter().map(move |address| (text(address, "ip"), subset)))
        .filter(|(ip, _)| !ip.is_empty())
        .map(|(ip, subset)| format!("{ip}:{}", ports(&subset["ports"])));
    let shown: Vec<String> = all.by_ref().take(5).collect();
    match (shown.is_empty(), all.next()) {
        (true, _) => "<none>".into(),
        (_, None) => shown.join(", "),
        (_, Some(_)) => format!("{}, …", shown.join(", ")),
    }
}

fn containers(template: &Value, field: &str) -> String {
    let list = template.pointer("/template/spec/containers").map(array).unwrap_or_default();
    list.iter().map(|container| text(container, field)).collect::<Vec<_>>().join(", ")
}

fn quota(item: &Value, resource: &str) -> String {
    if item["spec"]["hard"][resource].is_null() {
        return "<unlimited>".into();
    }
    format!("{}/{}", or(text(&item["status"]["used"], resource), "0"), or(text(&item["status"]["hard"], resource), text(&item["spec"]["hard"], resource)))
}

fn involved(event: &Value) -> String {
    format!("{}/{}", at(event, "/involvedObject/kind"), at(event, "/involvedObject/name"))
}

fn node_state(node: &Value) -> String {
    let on: Vec<&str> = node.pointer("/status/conditions").map(array).unwrap_or_default().iter().filter(|one| one["status"] == "True").map(|one| text(one, "type")).collect();
    or(&on.join(", "), "<unknown>").to_owned()
}

/// The facts of a row, in the order they are shown.
pub fn facts(kind: &str, item: &Value, now: DateTime<Utc>) -> Vec<String> {
    let old = || format!("Age: {}", age(item, now));
    let n = |path: &str| count(item, path);
    let phase = or(at(item, "/status/phase"), "Unknown");
    let class = or(at(item, "/spec/storageClassName"), "<StorageClass>");
    match kind {
        "Pod" => {
            let all = item.pointer("/status/containerStatuses").map(array).unwrap_or_default();
            let ready = all.iter().filter(|one| one["ready"] == true).count();
            vec![phase.into(), format!("Ready: {ready}/{}", all.len()), format!("IP: {}", or(at(item, "/status/podIP"), "<unknown>")), old()]
        }
        "Deployment" => {
            let all = n("/status/replicas");
            let of = |name: &str, path: &str| format!("{name}: {}/{all}", n(path));
            vec![of("Ready", "/status/readyReplicas"), of("Up-To-Date", "/status/updatedReplicas"), of("Available", "/status/availableReplicas"), old()]
        }
        "StatefulSet" => vec![format!("Ready: {}/{}", n("/status/readyReplicas"), n("/spec/replicas")), old()],
        "ReplicaSet" | "ReplicationController" => {
            vec![format!("Desired: {}", n("/spec/replicas")), format!("Current: {}", n("/status/replicas")), format!("Ready: {}", n("/status/readyReplicas")), old()]
        }
        "DaemonSet" => vec![
            format!("Desired: {}", n("/status/desiredNumberScheduled")),
            format!("Current: {}", n("/status/currentNumberScheduled")),
            format!("Ready: {}", n("/status/numberReady")),
            old(),
        ],
        "Node" => {
            let control = !item["metadata"]["labels"]["node-role.kubernetes.io/control-plane"].is_null();
            vec![format!("Status: {}", node_state(item)), format!("Roles: {}", if control { "Control Plane" } else { "Worker" }), old()]
        }
        "Service" => {
            vec![or(at(item, "/spec/type"), "ClusterIP").into(), format!("Cluster IP: {}", or(at(item, "/spec/clusterIP"), "<none>")), format!("Ports: {}", or(&ports(&item["spec"]["ports"]), "<none>")), old()]
        }
        "ConfigMap" => vec![format!("Data: {}", item["data"].as_object().map_or(0, Map::len)), old()],
        "Endpoints" => vec![addresses(item), old()],
        "Namespace" => vec![phase.into(), age(item, now)],
        "PersistentVolume" => vec![or(at(item, "/spec/claimRef/name"), "<none>").into(), or(at(item, "/spec/capacity/storage"), "<Capacity>").into(), phase.into(), class.into(), old()],
        "PersistentVolumeClaim" => {
            vec![or(at(item, "/spec/volumeName"), "<VolumeName>").into(), or(at(item, "/spec/resources/requests/storage"), "<Capacity>").into(), phase.into(), class.into(), old()]
        }
        "Event" => vec![or(text(item, "type"), "<unknown type>").into(), or(text(item, "reason"), "<unknown reason>").into(), involved(item)],
        "LimitRange" => {
            let when = created(item).map_or_else(|| "<unknown>".into(), |when| when.with_timezone(&Local).format("%b %-d, %Y %H:%M:%S").to_string());
            vec![format!("Created At: {when}")]
        }
        "PodTemplate" => vec![format!("Containers: {}", containers(item, "name")), format!("Images: {}", containers(item, "image")), old()],
        "ResourceQuota" => [("CPU(R)", "requests.cpu"), ("Mem(R)", "requests.memory"), ("CPU(L)", "limits.cpu"), ("Mem(L)", "limits.memory")]
            .map(|(name, resource)| format!("{name}: {}", quota(item, resource)))
            .into(),
        _ => vec![],
    }
}

/// The text that a search looks through.
pub fn words(kind: &str, item: &Value) -> String {
    let paths: &[&str] = match kind {
        "Pod" => &["/metadata/name", "/status/podIP", "/spec/nodeName", "/status/phase"],
        "Service" => &["/metadata/name", "/spec/type", "/spec/clusterIP"],
        "PersistentVolume" => &["/metadata/name", "/spec/storageClassName", "/status/phase", "/spec/claimRef/name"],
        "PersistentVolumeClaim" => &["/metadata/name", "/spec/volumeName", "/status/phase", "/spec/storageClassName"],
        "Event" => &["/type", "/reason"],
        _ => &["/metadata/name"],
    };
    let mut found: Vec<String> = paths.iter().map(|path| at(item, path).to_owned()).collect();
    match kind {
        "Event" => found.push(involved(item)),
        "Endpoints" => {
            let all = array(&item["subsets"]).iter().flat_map(|subset| array(&subset["addresses"]));
            found.extend(all.map(|address| text(address, "ip").to_owned()));
        }
        _ => {}
    }
    found.join("\n")
}

fn labels(map: &Value) -> Vec<String> {
    map.as_object().into_iter().flatten().filter_map(|(name, value)| Some(format!("{name}={}", value.as_str()?))).collect()
}

/// A selector of a workload as the API takes it. An empty one matches every object.
fn selector(selector: &Value) -> String {
    let mut parts = labels(&selector["matchLabels"]);
    for rule in array(&selector["matchExpressions"]) {
        let (name, values) = (text(rule, "key"), strings(&rule["values"]).join(","));
        match text(rule, "operator") {
            "In" => parts.push(format!("{name} in ({values})")),
            "NotIn" => parts.push(format!("{name} notin ({values})")),
            "Exists" => parts.push(name.to_owned()),
            "DoesNotExist" => parts.push(format!("!{name}")),
            _ => {}
        }
    }
    parts.join(",")
}

/// What an object manages, and the labels to find it by. `None` as labels: it manages nothing.
pub fn related(kind: &str, item: &Value) -> Option<(&'static str, Option<String>)> {
    let rule = &item["spec"]["selector"];
    match kind {
        "Deployment" => Some(("ReplicaSet", rule.is_object().then(|| selector(rule)))),
        "ReplicaSet" | "StatefulSet" | "DaemonSet" => Some(("Pod", rule.is_object().then(|| selector(rule)))),
        // Here an empty selector means that somebody else looks after the endpoints.
        "Service" => Some(("Pod", Some(labels(rule).join(",")).filter(|labels| !labels.is_empty()))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        "2026-06-10T12:00:00Z".parse().unwrap()
    }

    #[test]
    fn ages_look_like_those_of_kubectl() {
        let (minute, hour, day) = (60, 3600, 86400);
        for (seconds, said) in [
            (-5, "<invalid>"), (-1, "0s"), (0, "0s"), (119, "119s"), (2 * minute, "2m"), (9 * minute + 5, "9m5s"), (179 * minute, "179m"),
            (3 * hour, "3h"), (7 * hour + 59 * minute, "7h59m"), (47 * hour, "47h"), (2 * day, "2d"), (7 * day + hour, "7d1h"), (8 * day, "8d"),
            (729 * day, "729d"), (730 * day, "2y"), (740 * day, "2y10d"), (3000 * day, "8y"),
        ] {
            assert_eq!(duration(seconds), said, "{seconds}");
        }
        assert_eq!(age(&json!({"metadata": {"creationTimestamp": "2026-06-10T11:58:00Z"}}), now()), "2m");
        assert_eq!(age(&json!({}), now()), "<invalid>");
    }

    #[test]
    fn rows_show_the_state() {
        let born = json!({"creationTimestamp": "2026-06-10T11:59:00Z"});
        let pod = json!({"metadata": born, "status": {"phase": "Running", "podIP": "10.1.0.4", "containerStatuses": [{"ready": true}, {"ready": false}]}});
        assert_eq!(facts("Pod", &pod, now()), ["Running", "Ready: 1/2", "IP: 10.1.0.4", "Age: 60s"]);
        let deployment = json!({"metadata": born, "status": {"replicas": 3, "readyReplicas": 2, "updatedReplicas": 3}});
        assert_eq!(facts("Deployment", &deployment, now()), ["Ready: 2/3", "Up-To-Date: 3/3", "Available: 0/3", "Age: 60s"]);
        let service = json!({"metadata": born, "spec": {"type": "NodePort", "clusterIP": "10.0.0.1", "ports": [{"port": 80, "protocol": "TCP"}, {"port": 53, "protocol": "UDP"}]}});
        assert_eq!(facts("Service", &service, now())[2], "Ports: 80, 53/UDP");
        let ip = |n: u32| json!({"ip": format!("10.0.0.{n}")});
        let endpoints = |count: u32| json!({"subsets": [{"addresses": (1..=count).map(ip).collect::<Vec<_>>(), "ports": [{"port": 80}]}]});
        assert_eq!((addresses(&endpoints(0)), addresses(&endpoints(2))), ("<none>".into(), "10.0.0.1:80, 10.0.0.2:80".into()));
        assert!(addresses(&endpoints(5)).ends_with("5:80") && addresses(&endpoints(6)).ends_with("5:80, …"));
        let quota = json!({"spec": {"hard": {"requests.cpu": "4"}}, "status": {"used": {"requests.cpu": "500m"}, "hard": {"requests.cpu": "4"}}});
        assert_eq!(facts("ResourceQuota", &quota, now())[..2], ["CPU(R): 500m/4", "Mem(R): <unlimited>"]);
        let node = json!({"metadata": {"labels": {"node-role.kubernetes.io/control-plane": ""}}, "status": {"conditions": [{"type": "Ready", "status": "True"}, {"type": "DiskPressure", "status": "False"}]}});
        assert_eq!(facts("Node", &node, now())[..2], ["Status: Ready", "Roles: Control Plane"]);
    }

    #[test]
    fn odd_objects_never_panic() {
        for kind in &KINDS {
            for item in [json!(null), json!([]), json!("x"), json!({"metadata": 1, "spec": "a", "status": [], "subsets": [[1]], "data": 3}), json!({"spec": {"ports": [1], "selector": 5, "hard": []}})] {
                assert!(!facts(kind.name, &item, now()).is_empty());
                words(kind.name, &item);
                related(kind.name, &item);
            }
        }
    }

    #[test]
    fn selectors_lose_nothing() {
        let rule = json!({"matchLabels": {"app": "shop"}, "matchExpressions": [
            {"key": "tier", "operator": "In", "values": ["a", "b"]}, {"key": "x", "operator": "NotIn", "values": ["c"]},
            {"key": "y", "operator": "Exists"}, {"key": "z", "operator": "DoesNotExist"}]});
        assert_eq!(selector(&rule), "app=shop,tier in (a,b),x notin (c),y,!z");
        assert_eq!(related("Service", &json!({"spec": {"selector": {"a": "b"}}})), Some(("Pod", Some("a=b".into()))));
        for none in [json!({"spec": {}}), json!({"spec": {"selector": {}}})] {
            assert_eq!(related("Service", &none), Some(("Pod", None)));
        }
        assert_eq!(related("Deployment", &json!({"spec": {"selector": {}}})), Some(("ReplicaSet", Some(String::new()))));
        assert_eq!(related("Node", &json!({})), None);
    }

    #[test]
    fn a_search_finds_more_than_the_name() {
        let event = json!({"metadata": {"name": "a.17"}, "type": "Warning", "reason": "BackOff", "involvedObject": {"kind": "Pod", "name": "web-1"}});
        assert_eq!(words("Event", &event), "Warning\nBackOff\nPod/web-1");
        assert!(words("Endpoints", &json!({"metadata": {"name": "e"}, "subsets": [{"addresses": [{"ip": "10.9.9.9"}]}]})).contains("10.9.9.9"));
    }
}
