//! The targeting of a flag in words.
use crate::kit::{array, show, text};
use serde_json::{json, Map, Value};
use tezbar_port_kit::ui;

pub fn variation(flag: &Value, index: &Value) -> String {
    let found = index.as_u64().and_then(|i| flag["variations"].get(i as usize));
    let Some(found) = found else { return "nothing".into() };
    let name = show(&found["name"]);
    if name.is_empty() { ui::clean_line(&found["value"].to_string(), 200) } else { name }
}

/// Weights are thousandths of a percent.
fn percent(weight: &Value) -> String {
    let shown = format!("{:.2}", weight.as_f64().unwrap_or(0.0) / 1000.0);
    format!("{} %", shown.trim_end_matches('0').trim_end_matches('.'))
}

/// What a rule or the default gives: one variation or a split.
pub fn outcome(flag: &Value, rule: &Value) -> String {
    if !rule["rollout"].is_object() {
        return variation(flag, &rule["variation"]);
    }
    let parts: Vec<String> = array(&rule["rollout"]["variations"])
        .iter()
        .filter(|v| v["weight"].as_f64().is_some_and(|w| w > 0.0))
        .map(|v| format!("{} {}", percent(&v["weight"]), variation(flag, &v["variation"])))
        .collect();
    format!("split: {}", parts.join(", "))
}

pub fn served(flag: &Value, env: &Value) -> String {
    if env["on"] == true { outcome(flag, &env["fallthrough"]) } else { variation(flag, &env["offVariation"]) }
}

fn operator(op: &str) -> &str {
    match op {
        "in" => "is one of",
        "endsWith" => "ends with",
        "startsWith" => "starts with",
        "matches" => "matches the pattern",
        "contains" => "contains",
        "lessThan" => "is less than",
        "lessThanOrEqual" => "is at most",
        "greaterThan" => "is more than",
        "greaterThanOrEqual" => "is at least",
        "before" => "is before",
        "after" => "is after",
        "semVerEqual" => "is version",
        "semVerLessThan" => "is older than version",
        "semVerGreaterThan" => "is newer than version",
        "segmentMatch" => "is in segment",
        other => other,
    }
}

fn few(values: &[Value], names: &Map<String, Value>) -> String {
    let word = |v: &Value| {
        let raw = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        ui::clean_line(&names.get(&raw).map_or(raw, show), 100)
    };
    let shown: Vec<String> = values.iter().take(6).map(word).collect();
    let more = if values.len() > 6 { format!(" and {} more", values.len() - 6) } else { String::new() };
    format!("{}{more}", shown.join(", "))
}

pub fn clause(clause: &Value, segments: &Map<String, Value>) -> String {
    let op = text(clause, "op");
    let values = array(&clause["values"]);
    let not = if clause["negate"] == true { "not: " } else { "" };
    if op == "segmentMatch" {
        return format!("{not}context {} {}", operator(op), few(values, segments));
    }
    let kind = if text(clause, "contextKind").is_empty() { "user" } else { text(clause, "contextKind") };
    format!("{not}{kind} {} {} {}", text(clause, "attribute"), operator(op), few(values, &Map::new()))
}

pub fn has_segments(env: &Value) -> bool {
    array(&env["rules"]).iter().any(|r| array(&r["clauses"]).iter().any(|c| c["op"] == "segmentMatch"))
}

pub fn targets(env: &Value) -> Vec<&Value> {
    array(&env["targets"]).iter().chain(array(&env["contextTargets"])).filter(|t| !array(&t["values"]).is_empty()).collect()
}

pub fn markdown(flag: &Value, env: &Value, segments: &Value) -> String {
    let safe = ui::escape_markdown;
    let state = if env["on"] == true { "On" } else { "Off" };
    let mut out = format!("### {state}\n\nServes **{}**\n", safe(&served(flag, env)));
    let (targets, rules) = (targets(env), array(&env["rules"]));
    if targets.is_empty() && rules.is_empty() {
        out.push_str("\nNo targets or rules. Everyone gets the same.\n");
        return out;
    }
    let (none, nothing) = (Map::new(), json!({}));
    let names = segments.as_object().or(nothing.as_object()).unwrap_or(&none);
    if !targets.is_empty() {
        out.push_str("\n#### Named Targets\n\n");
        for t in targets.iter().take(50) {
            let kind = if text(t, "contextKind").is_empty() { "user" } else { text(t, "contextKind") };
            out.push_str(&format!("- {} {}: **{}**\n", safe(kind), safe(&few(array(&t["values"]), &none)), safe(&variation(flag, &t["variation"]))));
        }
    }
    if !rules.is_empty() {
        out.push_str("\n#### Rules\n\nThe first rule that fits decides.\n\n");
        for (i, rule) in rules.iter().enumerate().take(50) {
            let conditions: Vec<String> = array(&rule["clauses"]).iter().map(|c| clause(c, names)).collect();
            let about = show(&rule["description"]);
            let about = if about.is_empty() { about } else { format!("{}: ", safe(&about)) };
            out.push_str(&format!("{}. {about}IF {} → **{}**\n", i + 1, safe(&conditions.join(" AND ")), safe(&outcome(flag, rule))));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targeting_reads_as_sentences() {
        let flag = json!({"variations": [{"value": true, "name": "Новый 🛒"}, {"value": {"a": 1}}]});
        let env = json!({"on": true, "offVariation": 1, "fallthrough": {"rollout": {"variations": [{"variation": 0, "weight": 12500}, {"variation": 1, "weight": 87500}, {"variation": 9, "weight": 0}]}},
            "targets": [{"values": ["a", "b", "c", "d", "e", "f", "g", "h"], "variation": 0}, {"values": []}],
            "contextTargets": [{"contextKind": "org", "values": ["x"], "variation": 1}],
            "rules": [{"variation": 0, "clauses": [{"attribute": "email", "op": "endsWith", "values": ["@x.com"], "negate": true}, {"op": "segmentMatch", "values": ["beta", "gone"]}]}]});
        assert_eq!(served(&flag, &env), "split: 12.5 % Новый 🛒, 87.5 % {\"a\":1}");
        assert_eq!(served(&flag, &json!({"on": false})), "nothing");
        let rules = array(&env["rules"][0]["clauses"]);
        assert_eq!(clause(&rules[0], &Map::new()), "not: user email ends with @x.com");
        let names = json!({"beta": "Beta testers"});
        assert_eq!(clause(&rules[1], names.as_object().unwrap()), "context is in segment Beta testers, gone");
        let shown = markdown(&flag, &env, &names);
        assert!(shown.contains("and 2 more") && shown.contains("- org x") && shown.contains("AND context is in segment Beta testers"), "{shown}");
        assert!(has_segments(&env) && !has_segments(&Value::Null));
        assert!(markdown(&Value::Null, &Value::Null, &Value::Null).contains("Everyone gets the same"));
    }
}
