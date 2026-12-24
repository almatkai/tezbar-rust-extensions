use super::*;

const SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Contacts";
const AUTOMATION: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation";
const CONTACTS: &str = r#"
on cleanField(fieldValue)
    if fieldValue is missing value then return ""
    set resultText to fieldValue as text
    repeat with badCharacter in {ASCII character 31, ASCII character 13, linefeed}
        set AppleScript's text item delimiters to (contents of badCharacter)
        set parts to text items of resultText
        set AppleScript's text item delimiters to " "
        set resultText to parts as text
    end repeat
    return resultText
end cleanField

on run argv
    set fieldSeparator to ASCII character 31
    set contactRows to {}
    with timeout of 12 seconds
        tell application id "com.apple.AddressBook"
            repeat with oneContact in people
                set contactID to my cleanField(id of oneContact)
                set displayName to my cleanField(name of oneContact)
                set aliasName to my cleanField(nickname of oneContact)
                repeat with onePhone in phones of oneContact
                    set addressText to value of onePhone
                    if addressText is not missing value and my cleanField(addressText) is addressText then
                        set end of contactRows to contactID & fieldSeparator & displayName & fieldSeparator & aliasName & fieldSeparator & addressText
                    end if
                end repeat
                repeat with oneEmail in emails of oneContact
                    set addressText to value of oneEmail
                    if addressText is not missing value and my cleanField(addressText) is addressText then
                        set end of contactRows to contactID & fieldSeparator & displayName & fieldSeparator & aliasName & fieldSeparator & addressText
                    end if
                end repeat
            end repeat
        end tell
    end timeout
    set AppleScript's text item delimiters to linefeed
    return contactRows as text
end run
"#;

#[derive(Clone)]
struct Recipient<'a> {
    id: &'a str,
    name: &'a str,
    alias: &'a str,
    address: &'a str,
}

fn valid_address(address: &str) -> bool {
    if address.len() > 254 || address.is_empty() || address.chars().any(char::is_control) {
        return false;
    }
    if let Some((user, domain)) = address.split_once('@') {
        !user.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !address.chars().any(char::is_whitespace)
    } else {
        address.chars().any(|c| c.is_ascii_digit())
            && address
                .chars()
                .all(|c| c.is_ascii_digit() || "+- ().".contains(c))
    }
}

async fn contact_data() -> Result<String, String> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(file) = fixture("contacts.txt") {
        return std::fs::read_to_string(file).map_err(|e| e.to_string());
    }
    applescript(CONTACTS, &[], 15).await
}

fn recipients(data: &str) -> Vec<Recipient<'_>> {
    let mut seen = HashSet::new();
    data.lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split('\u{1f}').collect();
            let [id, name, alias, address] = fields.as_slice() else {
                return None;
            };
            let address = address.trim();
            if !valid_address(address) || !seen.insert((*id, address)) {
                return None;
            }
            Some(Recipient {
                id,
                name,
                alias,
                address,
            })
        })
        .collect()
}

fn recipient_row(
    view: &mut View,
    recipient: &Recipient<'_>,
    prefer_audio: bool,
    ordinal: usize,
) -> Value {
    let id = recipient.id;
    let address = recipient.address;
    let video = view.action(
        "Set Up FaceTime Video Call",
        "call",
        json!({"id":id,"address":address,"audio":false}),
    );
    let audio = view.action(
        "Set Up FaceTime Audio Call",
        "call",
        json!({"id":id,"address":address,"audio":true}),
    );
    let order = if prefer_audio {
        vec![audio, video]
    } else {
        vec![video, audio]
    };
    let title = if !recipient.alias.is_empty() {
        recipient.alias
    } else if !recipient.name.is_empty() {
        recipient.name
    } else {
        address
    };
    row(&format!("recipient-{ordinal}"), title, address, order)
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if text(route, "verb") == "call" {
        let value = &route["value"];
        let address = text(value, "address");
        if !valid_address(address) {
            return Err("Invalid FaceTime recipient".into());
        }
        let audio = value["audio"] == true;
        let kind = if audio { "Audio" } else { "Video" };
        if !confirm(
            ctx,
            &format!("Set Up FaceTime {kind} Call"),
            address,
            "Open FaceTime",
        )
        .await?
        {
            return Ok(sdk::unchanged());
        }
        dispatch.claim()?;
        let scheme = if audio { "facetime-audio" } else { "facetime" };
        open(ctx, &format!("{scheme}:{}", sdk::encode_component(address))).await?;
        let id = text(value, "id").to_owned();
        let history = sdk::update_store(ctx, "facetime-history", move |data| {
            let mut history = data["recent"].as_array().cloned().unwrap_or_default();
            if !id.is_empty() {
                history.retain(|entry| entry.as_str().is_some_and(|entry| entry != id));
                history.insert(0, json!(id));
                history.truncate(5);
            }
            *data = json!({"recent":history,"audio":audio});
            Ok(())
        })
        .await;
        return Ok(sdk::no_view(if history.is_ok() {
            "Opened FaceTime"
        } else {
            "Opened FaceTime. Recent calls could not be saved."
        }));
    }

    let mut view = View::default();
    if matches!(operation, RUN | REFRESH) {
        state["installed"] = json!(apps(ctx)
            .await?
            .iter()
            .any(|app| text(app, "bundleId").eq_ignore_ascii_case("com.apple.facetime")));
        if state["installed"] == true {
            match contact_data().await {
                Ok(data) => {
                    state["contacts"] = json!(data);
                    state["contact_error"] = json!(false);
                }
                Err(_) => {
                    state["contacts"] = json!("");
                    state["contact_error"] = json!(true);
                }
            }
        }
    }
    if state["installed"] != true {
        return Ok(view.list(
            "FaceTime",
            "Search contacts",
            vec![empty(
                "FaceTime is unavailable",
                "FaceTime must be installed on this Mac.",
                vec![],
            )],
            state,
        ));
    }
    let query = text(state, "query").trim();
    let storage = sdk::read_store(ctx, "facetime-history")
        .await
        .unwrap_or(Value::Null);
    let recent = storage["recent"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let prefer_audio = storage["audio"] == true;
    let mut contacts = recipients(text(state, "contacts"));
    contacts.sort_by_cached_key(|r| {
        (
            recent
                .iter()
                .position(|id| id == r.id)
                .unwrap_or(usize::MAX),
            if r.alias.is_empty() { r.name } else { r.alias }.to_lowercase(),
            !r.address.to_lowercase().ends_with("@icloud.com"),
            r.address,
        )
    });
    let mut rows: Vec<_> = contacts
        .iter()
        .filter(|r| matches_query(query, &[r.name, r.alias, r.address]))
        .take(100)
        .enumerate()
        .map(|(i, r)| recipient_row(&mut view, r, prefer_audio, i))
        .collect();
    if valid_address(query)
        && !contacts
            .iter()
            .any(|r| r.address.eq_ignore_ascii_case(query))
    {
        rows.insert(
            0,
            recipient_row(
                &mut view,
                &Recipient {
                    id: "",
                    name: query,
                    alias: "",
                    address: query,
                },
                prefer_audio,
                100,
            ),
        );
    }
    if state["contact_error"] == true {
        let privacy = view.action("Open Contacts Privacy Settings", "open", SETTINGS);
        let automation = view.action("Open Automation Settings", "open", AUTOMATION);
        rows.push(row(
            "contacts-privacy",
            "Contacts unavailable",
            "You can still enter a phone number or email address.",
            vec![privacy, automation],
        ));
    }
    if rows.is_empty() {
        rows.push(empty(
            "No matching contacts",
            "Search by name or enter a phone number or email address.",
            vec![],
        ));
    }
    Ok(view.list(
        "FaceTime",
        "Search contacts or enter a number or email",
        rows,
        state,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_a_phone_or_email() {
        assert!(valid_address("+1 (555) 010-1000"));
        assert!(valid_address("fixture+test@example.test"));
        assert!(!valid_address("facetime:123"));
        assert!(!valid_address("a@@example.test"));
        assert!(!valid_address("a\n@example.test"));
    }
}
