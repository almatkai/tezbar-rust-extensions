use crate::{
    checked, hide_window, list, opt_text, pref_bool, pref_str, row, run_osascript, section, text,
    View, ACTION, REFRESH, RUN,
};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &["list"];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct MacroTrigger {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(rename = "type", default)]
    pub trigger_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Macro {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub created: Option<f64>,
    #[serde(default)]
    pub used: Option<f64>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub lastused: Option<f64>,
    #[serde(default)]
    pub modified: Option<f64>,
    #[serde(default)]
    pub saved: Option<f64>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub triggers: Vec<MacroTrigger>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct MacroGroup {
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub macros: Vec<Macro>,
}

pub fn parse_macros_plist(bytes: &[u8]) -> Result<Vec<MacroGroup>, String> {
    plist::from_bytes::<Vec<MacroGroup>>(bytes)
        .map_err(|e| format!("Unable to parse Keyboard Maestro macros plist: {e}"))
}

pub fn filter_macro_groups(
    groups: Vec<MacroGroup>,
    filter_pattern: &str,
    use_regex: bool,
    show_disabled: bool,
) -> Result<Vec<MacroGroup>, String> {
    let trimmed = filter_pattern.trim();
    let regex = if !trimmed.is_empty()
        && !(trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        && use_regex
    {
        Some(
            RegexBuilder::new(trimmed)
                .case_insensitive(true)
                .build()
                .map_err(|_| "Invalid regular expression".to_string())?,
        )
    } else {
        None
    };

    let matches_group = |name: &str| -> bool {
        if trimmed.is_empty() {
            return true;
        }
        if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            let exact = &trimmed[1..trimmed.len() - 1];
            return name.eq_ignore_ascii_case(exact);
        }
        if let Some(re) = &regex {
            return re.is_match(name);
        }
        name.to_lowercase().contains(&trimmed.to_lowercase())
    };

    Ok(groups
        .into_iter()
        .filter(|g| g.enabled == Some(true))
        .filter(|g| {
            g.name
                .as_deref()
                .is_some_and(|n| !n.is_empty() && matches_group(n))
        })
        .map(|mut g| {
            if !show_disabled {
                g.macros.retain(|m| m.enabled == Some(true));
            }
            g
        })
        .collect())
}

fn fuzzy_score(haystack: &str, needle: &str) -> Option<i64> {
    let h = haystack.to_lowercase();
    let n = needle.trim().to_lowercase();
    if n.is_empty() {
        return Some(0);
    }
    if h == n {
        return Some(10_000);
    }
    if let Some(pos) = h.find(&n) {
        return Some(5_000 - pos as i64);
    }
    // Subsequence fallback matching Fuse.js tolerance on macro names.
    let mut chars = n.chars();
    let mut current = chars.next()?;
    let mut matched = 0usize;
    let mut gaps = 0i64;
    let mut started = false;
    for ch in h.chars() {
        if ch == current {
            matched += 1;
            started = true;
            match chars.next() {
                Some(next) => current = next,
                None => return Some(1_000 - gaps - h.len() as i64 + matched as i64),
            }
        } else if started {
            gaps += 1;
        }
    }
    None
}

async fn fetch_macros_raw() -> Result<Vec<u8>, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        let path =
            std::env::var_os("TEZBAR_KM_FIXTURE_PLIST").ok_or("Missing synthetic macro plist")?;
        return std::fs::read(&path)
            .map_err(|e| format!("Failed to read Keyboard Maestro fixture plist: {e}"));
    }

    let xml = run_osascript(
        None,
        "tell application \"Keyboard Maestro Engine\"\nset macroList to getmacros with asstring\nend tell\nreturn macroList",
        &[],
        15,
    )
    .await
    .map_err(|e| format!("Unable to list Macros: {e}"))?;
    Ok(xml.into_bytes())
}

async fn edit_macro(uid: &str) -> Result<(), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        return crate::fixture_log(&json!({
            "kind": "km_edit_macro",
            "uid": uid,
        }));
    }

    run_osascript(
        None,
        "on run argv\ntell application \"Keyboard Maestro\"\neditMacro (item 1 of argv)\nactivate\nend tell\nend run",
        &[uid],
        15,
    )
    .await?;
    Ok(())
}

async fn set_macro_enable(uid: &str, enable: bool) -> Result<(), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        if let Some(path) = std::env::var_os("TEZBAR_KM_FIXTURE_PLIST") {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let mut val: plist::Value = plist::from_bytes(&bytes).map_err(|e| e.to_string())?;
            if let Some(groups) = val.as_array_mut() {
                for group in groups {
                    if let Some(macros) = group
                        .as_dictionary_mut()
                        .and_then(|d| d.get_mut("macros"))
                        .and_then(plist::Value::as_array_mut)
                    {
                        for m in macros {
                            if let Some(dict) = m.as_dictionary_mut() {
                                if dict.get("uid").and_then(plist::Value::as_string) == Some(uid) {
                                    dict.insert("enabled".into(), plist::Value::Boolean(enable));
                                }
                            }
                        }
                    }
                }
            }
            let mut out = Vec::new();
            plist::to_writer_xml(&mut out, &val).map_err(|e| e.to_string())?;
            std::fs::write(&path, out).map_err(|e| e.to_string())?;
        }
        return crate::fixture_log(&json!({
            "kind": "km_set_macro_enable",
            "uid": uid,
            "enabled": enable,
        }));
    }

    let script = if enable {
        "on run argv\ntell application \"Keyboard Maestro\"\nsetMacroEnable (item 1 of argv) with enable\nend tell\nend run"
    } else {
        "on run argv\ntell application \"Keyboard Maestro\"\nsetMacroEnable (item 1 of argv) without enable\nend tell\nend run"
    };
    run_osascript(None, script, &[uid], 15).await?;
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Keyboard Maestro requires macOS".into());
    }
    if command != "list" {
        return Err("Unknown Keyboard Maestro command".into());
    }

    if operation == RUN {
        if let Some(initial) = opt_text(&payload["argumentValues"], "name") {
            state["query"] = json!(initial);
        }
    }

    let mut notice: Option<(String, String)> = None;
    if operation == ACTION {
        let verb = text(route, "verb");
        let val = &route["value"];
        match verb {
            "run" => {
                let uid = val.as_str().ok_or("Missing macro UID")?;
                hide_window(ctx).await;
                let reply = ctx
                    .host(
                        "host.shell.open",
                        json!({"target": format!("kmtrigger://macro={uid}")}),
                    )
                    .await?;
                checked(reply, "Unable to trigger Keyboard Maestro macro")?;
                return Ok(sdk::no_view(&format!("Triggered macro {uid}")));
            }
            "edit" => {
                let uid = val.as_str().ok_or("Missing macro UID")?;
                edit_macro(uid).await?;
                return Ok(sdk::unchanged());
            }
            "toggle" => {
                let uid = val["uid"].as_str().ok_or("Missing macro UID")?;
                let enable = val["enable"].as_bool().ok_or("Missing enable flag")?;
                set_macro_enable(uid, enable).await?;
                notice = Some((
                    if enable {
                        "Macro Enabled".to_string()
                    } else {
                        "Macro Disabled".to_string()
                    },
                    String::new(),
                ));
            }
            "copy-uid" => {
                let uid = val.as_str().ok_or("Missing macro UID")?;
                let reply = sdk::copy(ctx, uid).await?;
                checked(reply, "Failed to copy macro UID")?;
                let mut res = sdk::unchanged();
                crate::toast(&mut res, "success", "Copied Macro UID", uid);
                return Ok(res);
            }
            "refetch" => {
                notice = Some(("Refetched Macros".to_string(), String::new()));
            }
            _ => return Err("Unsupported Keyboard Maestro action".into()),
        }
    }

    if operation == RUN
        || operation == REFRESH
        || matches!(text(route, "verb"), "toggle" | "refetch")
    {
        let bytes = fetch_macros_raw().await?;
        let parsed = parse_macros_plist(&bytes)?;
        state["groups"] = serde_json::to_value(parsed).map_err(|e| e.to_string())?;
    }

    let groups: Vec<MacroGroup> =
        serde_json::from_value(state["groups"].clone()).unwrap_or_default();
    let display_shortcuts = pref_bool(state, "displayShortcuts");
    let display_triggers = pref_bool(state, "displayTriggers");
    let display_icon = pref_bool(state, "displayIcon");
    let filter_pattern = pref_str(state, "filterPattern");
    let use_regex = pref_bool(state, "useRegex");
    let show_disabled = pref_bool(state, "showDisabled");
    let query = text(state, "query");

    let filtered_groups = filter_macro_groups(groups, filter_pattern, use_regex, show_disabled)?;

    let mut display_types = Vec::new();
    if display_triggers {
        display_types.push("Typed String Trigger");
    }
    if display_shortcuts {
        display_types.push("Hot Key Trigger");
    }

    let mut view = View::default();
    let refetch_id = view.action("Refetch Macros", "refetch", Value::Null);
    view.shortcut("r", &["cmd"]);

    let mut sections = Vec::new();
    for (g_idx, group) in filtered_groups.into_iter().enumerate() {
        let group_name = group.name.unwrap_or_default();
        let mut matched: Vec<(i64, usize, Macro)> = group
            .macros
            .into_iter()
            .enumerate()
            .filter_map(|(m_idx, m)| {
                let name = m.name.as_deref().unwrap_or_default();
                fuzzy_score(name, query).map(|score| (score, m_idx, m))
            })
            .collect();
        if !query.trim().is_empty() {
            matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        }

        let mut rows = Vec::with_capacity(matched.len());
        for (_, m_idx, macro_item) in matched {
            let uid = macro_item.uid.clone().unwrap_or_default();
            let enabled = macro_item.enabled.unwrap_or(false);
            let name = macro_item.name.clone().unwrap_or_default();
            let title = if enabled { name.as_str() } else { "" };
            let subtitle = if enabled { "" } else { name.as_str() };

            let accessories: Vec<Value> = macro_item
                .triggers
                .iter()
                .filter(|t| {
                    t.trigger_type
                        .as_deref()
                        .is_some_and(|tt| display_types.contains(&tt))
                })
                .filter_map(|t| t.short.as_deref())
                .map(|short| json!({"tag": {"value": short}}))
                .collect();

            let mut action_ids = Vec::new();
            if !uid.is_empty() {
                action_ids.push(view.action("Run Macro", "run", json!(uid)));
                action_ids.push(view.action("Edit Macro", "edit", json!(uid)));
                view.shortcut("e", &["cmd"]);

                if enabled {
                    action_ids.push(view.action(
                        "Disable Macro",
                        "toggle",
                        json!({"uid": uid, "enable": false}),
                    ));
                    view.shortcut("d", &["cmd", "shift"]);
                } else {
                    action_ids.push(view.action(
                        "Enable Macro",
                        "toggle",
                        json!({"uid": uid, "enable": true}),
                    ));
                    view.shortcut("e", &["cmd", "shift"]);
                }
                action_ids.push(view.action("Copy Macro UID", "copy-uid", json!(uid)));
                view.shortcut("c", &["cmd", "shift"]);
            }
            action_ids.push(refetch_id.clone());

            let icon = display_icon.then(|| json!("resources/kmicon_32.png"));
            let row_id = if uid.is_empty() {
                format!("macro-{g_idx}-{m_idx}")
            } else {
                uid
            };
            rows.push(row(
                &row_id,
                title,
                subtitle,
                action_ids,
                accessories,
                None,
                icon,
            ));
        }

        if !rows.is_empty() || query.trim().is_empty() {
            sections.push(section(&group_name, &rows.len().to_string(), rows));
        }
    }

    let root = list(
        "Search Macros...",
        query,
        sections,
        "No Macros Found",
        Some("Check Keyboard Maestro Engine or filter preferences."),
        None,
        Some("Keyboard Maestro - List Macros"),
        false,
        true,
    );
    let mut reply = view.finish(state, "List Macros", root);
    if let Some((title, message)) = notice {
        crate::toast(&mut reply, "success", &title, &message);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<array>
  <dict>
    <key>enabled</key><true/>
    <key>name</key><string>Global Macro Group</string>
    <key>uid</key><string>G1</string>
    <key>macros</key>
    <array>
      <dict>
        <key>enabled</key><true/>
        <key>name</key><string>Open Notes</string>
        <key>uid</key><string>M1</string>
        <key>triggers</key>
        <array>
          <dict>
            <key>short</key><string>^⌥N</string>
            <key>type</key><string>Hot Key Trigger</string>
          </dict>
        </array>
      </dict>
      <dict>
        <key>enabled</key><false/>
        <key>name</key><string>Legacy Macro</string>
        <key>uid</key><string>M2</string>
      </dict>
    </array>
  </dict>
  <dict>
    <key>enabled</key><false/>
    <key>name</key><string>Disabled Group</string>
    <key>uid</key><string>G2</string>
  </dict>
</array>
</plist>"#;

    #[test]
    fn parses_and_filters_groups_and_disabled_macros() {
        let parsed = parse_macros_plist(SAMPLE_PLIST.as_bytes()).unwrap();
        assert_eq!(parsed.len(), 2);

        let default_filtered = filter_macro_groups(parsed.clone(), "", false, false).unwrap();
        assert_eq!(default_filtered.len(), 1);
        assert_eq!(default_filtered[0].macros.len(), 1);
        assert_eq!(default_filtered[0].macros[0].uid.as_deref(), Some("M1"));

        let exact =
            filter_macro_groups(parsed.clone(), "\"global macro group\"", false, true).unwrap();
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].macros.len(), 2);

        let regex_match = filter_macro_groups(parsed.clone(), "^global.*", true, false).unwrap();
        assert_eq!(regex_match.len(), 1);

        assert!(filter_macro_groups(parsed, "[unclosed", true, false).is_err());
    }
}
