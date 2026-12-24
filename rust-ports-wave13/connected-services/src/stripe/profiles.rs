//! Several Stripe accounts, each with a live and a test key. The default one comes from the
//! settings, the others are stored encrypted. Keys are never shown, only copied on request.
use super::{Api, KEYS_PAGE};
use crate::{
    secrets,
    shared::{choice, confirm, dot, field, finish, first, form_bool, form_text, list, message, note, notify, open_settings, preference, random_hex},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "profiles";
const DEFAULT: &str = "default";
const COLOURS: [(&str, &str); 7] = [
    ("#635BFF", "Purple"),
    ("#0A84FF", "Blue"),
    ("#2E9E5B", "Green"),
    ("#E0A100", "Yellow"),
    ("#E8730C", "Orange"),
    ("#D64545", "Red"),
    ("#808080", "Gray"),
];

#[derive(Clone)]
struct Profile {
    id: String,
    name: String,
    live: String,
    test: String,
    account: String,
    colour: String,
}

impl Profile {
    fn key(&self, live: bool) -> &str {
        if live { &self.live } else { &self.test }
    }

    fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| ui::text(value, key).to_owned();
        Some(Self {
            id: value["id"].as_str().filter(|id| !id.is_empty())?.to_owned(),
            name: ui::clean_line(first(&[ui::text(value, "name")], "Unnamed account"), 100),
            live: text("live"),
            test: text("test"),
            account: text("account"),
            colour: text("colour"),
        })
    }
}

/// Secret (`sk_`) and restricted (`rk_`) keys say themselves which mode they are for.
fn check_key(key: &str, live: bool) -> Result<(), String> {
    let mode = if live { "live" } else { "test" };
    let rest = [format!("sk_{mode}_"), format!("rk_{mode}_")].iter().find_map(|p| key.strip_prefix(p.as_str()));
    if rest.is_some_and(|r| (8..=300).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
        return Ok(());
    }
    Err(format!("The {mode} API key must start with sk_{mode}_ or rk_{mode}_."))
}

struct Profiles {
    all: Vec<Profile>,
    active: String,
    /// "live", "test", or empty while nothing was chosen.
    mode: String,
}

impl Profiles {
    async fn load(ctx: &ExtensionContext, payload: &Value) -> Result<Self, String> {
        let saved = secrets::load(ctx, STORE).await?;
        Ok(Self::build(&saved, preference(payload, "stripeLiveApiKey"), preference(payload, "stripeTestApiKey")))
    }

    fn build(saved: &Value, live: &str, test: &str) -> Self {
        let mut all: Vec<Profile> = list(&saved["profiles"]).iter().filter_map(Profile::read).collect();
        if !live.is_empty() || !test.is_empty() || all.is_empty() {
            all.insert(0, Profile {
                id: DEFAULT.into(),
                name: "Default".into(),
                live: live.into(),
                test: test.into(),
                account: String::new(),
                colour: COLOURS[0].0.into(),
            });
        }
        let wanted = ui::text(saved, "active");
        let active = all.iter().find(|p| p.id == wanted).or(all.first()).map(|p| p.id.clone()).unwrap_or_default();
        // A mode chosen for a profile that is gone does not carry over to another one.
        let mode = if active == wanted { ui::text(saved, "mode").to_owned() } else { String::new() };
        Self { all, active, mode }
    }

    fn current(&self) -> Option<(&Profile, bool)> {
        let profile = self.all.iter().find(|p| p.id == self.active)?;
        let live = match self.mode.as_str() {
            "live" => true,
            "test" => false,
            // Nothing chosen yet: live, unless there is only a test key.
            _ => !profile.live.is_empty() || profile.test.is_empty(),
        };
        Some((profile, live))
    }

    /// Every account and mode that has a key, as `profile|mode` and a title.
    fn options(&self) -> Vec<(String, String)> {
        let mut options = vec![];
        for profile in &self.all {
            for (live, mode, title) in [(true, "live", "Live"), (false, "test", "Test")] {
                if !profile.key(live).is_empty() {
                    options.push((format!("{}|{mode}", profile.id), format!("{} ({title})", profile.name)));
                }
            }
        }
        options
    }
}

/// The account and mode in use.
pub struct Session {
    pub api: Api,
    /// "Work (Live)"
    pub label: String,
    pub dashboard: String,
    selected: String,
    options: Vec<(String, String)>,
}

/// Why there is no session, and what can be done about it.
pub struct Missing {
    text: String,
    options: Vec<(String, String)>,
}

impl Missing {
    pub fn show(self, state: &mut Value) -> Value {
        let mut view = ui::View::default();
        view.action("Open Settings", "settings", Value::Null);
        switches(&self.options, "", &mut view);
        view.action("Get API Keys from Stripe", "open", KEYS_PAGE);
        view.action("Try Again", "refresh", Value::Null);
        message(view, state, "Stripe", &format!("# Add a Stripe API key\n\n{}", ui::escape_markdown(&self.text)), None)
    }
}

fn switches(options: &[(String, String)], selected: &str, view: &mut ui::View) {
    for (value, title) in options.iter().filter(|o| o.0 != selected).take(20) {
        view.action(&format!("Switch to {title}"), "switch-to", value.as_str());
    }
}

impl Session {
    pub async fn open(ctx: &ExtensionContext, payload: &Value) -> Result<Self, Missing> {
        let profiles = Profiles::load(ctx, payload).await.map_err(|text| Missing { text, options: vec![] })?;
        let options = profiles.options();
        let missing = |text: String| Missing { text, options: profiles.options() };
        let Some((profile, live)) = profiles.current() else {
            return Err(missing("No account is set up.".into()));
        };
        let mode = if live { "live" } else { "test" };
        let key = profile.key(live).trim();
        if key.is_empty() {
            return Err(missing(format!(
                "The account \"{}\" has no {mode} key. Add it in the extension settings, or in Manage Stripe Accounts for other accounts.",
                profile.name
            )));
        }
        check_key(key, live).map_err(missing)?;
        let account = if profile.account.is_empty() { String::new() } else { format!("/{}", profile.account) };
        Ok(Self {
            label: format!("{} ({})", profile.name, if live { "Live" } else { "Test" }),
            dashboard: format!("https://dashboard.stripe.com{account}{}", if live { "" } else { "/test" }),
            selected: format!("{}|{mode}", profile.id),
            api: Api { key: key.to_owned(), live },
            options,
        })
    }

    pub fn dropdown(&self, view: &mut ui::View) -> Value {
        let options = self.options.iter().map(|(value, title)| (value.as_str(), title.as_str()));
        view.dropdown("Account and mode", &self.selected, "switch", options)
    }

    pub fn switches(&self, view: &mut ui::View) {
        switches(&self.options, &self.selected, view);
    }

    /// A line for confirmations, so nobody changes the live account by mistake.
    pub fn place(&self) -> String {
        match self.api.live {
            true => format!("This happens in the LIVE account {}.", self.label),
            false => format!("This happens in test mode, in {}.", self.label),
        }
    }
}

/// Makes `profile|mode` the account in use everywhere.
pub async fn choose(ctx: &ExtensionContext, value: &str) -> Result<(), String> {
    let (id, mode) = value.split_once('|').filter(|(_, mode)| matches!(*mode, "live" | "test")).ok_or("Choose an account")?;
    let (id, mode) = (id.to_owned(), mode.to_owned());
    secrets::update(ctx, STORE, move |saved| {
        saved["active"] = json!(id);
        saved["mode"] = json!(mode);
        Ok(())
    })
    .await
}

fn show(profiles: &Profiles, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let add = view.action("Add New Profile", "add", Value::Null);
    let current = profiles.current().map(|(p, live)| (p.id.clone(), live));
    let rows = profiles
        .all
        .iter()
        .map(|profile| {
            let mut ids = vec![];
            for (live, title, mode, copy) in [
                (true, "Use in Live Mode", "live", "Copy Live API Key"),
                (false, "Use in Test Mode", "test", "Copy Test API Key"),
            ] {
                if !profile.key(live).is_empty() {
                    if current != Some((profile.id.clone(), live)) {
                        ids.push(view.action(title, "use", format!("{}|{mode}", profile.id)));
                    }
                    ids.push(view.action(copy, "copy-key", json!({"id": profile.id, "live": live})));
                }
            }
            if profile.id == DEFAULT {
                ids.push(view.action("Edit in Settings", "settings", Value::Null));
            } else {
                ids.push(view.action("Edit Profile", "edit", &*profile.id));
                ids.push(view.action("Delete Profile", "delete", &*profile.id));
            }
            ids.push(add.clone());
            let keys = match (profile.live.is_empty(), profile.test.is_empty()) {
                (false, false) => "Live and test key",
                (false, true) => "Live key only",
                (true, false) => "Test key only",
                (true, true) => "No keys",
            };
            let note = current.as_ref().filter(|c| c.0 == profile.id).map(|c| if c.1 { "Active, live" } else { "Active, test" });
            dot(ui::list_item(&profile.id, &profile.name, keys, note, ids), &profile.colour)
        })
        .collect();
    let new = ui::list_item("add", "Add another account", "", None, vec![add]);
    let sections = vec![ui::section("Accounts", rows), ui::section("New", vec![new])];
    finish(view, state, "Stripe Accounts", ui::node("List", json!({"searchBarPlaceholder": "Search accounts"}), sections))
}

fn show_form(state: &mut Value, profile: Option<&Profile>) -> Value {
    let mut view = ui::View::default();
    let title = if profile.is_some() { "Save Profile" } else { "Create Profile" };
    let ids = [view.submit(title, "save", profile.map(|p| p.id.clone()))];
    let back = view.callback("list", Value::Null);
    let saved = |live: bool| profile.is_some_and(|p| !p.key(live).is_empty());
    let hint = |live: bool, prefix: &str| match saved(live) {
        true => "Saved. Leave empty to keep it".to_owned(),
        false => format!("sk_{prefix}_... or rk_{prefix}_..."),
    };
    let name = profile.map(|p| p.name.as_str()).unwrap_or_default();
    let account = profile.map(|p| p.account.as_str()).unwrap_or_default();
    let mut fields = vec![
        field("TextField", "name", "Profile name", json!({"placeholder": "Company or project", "required": true, "defaultValue": name})),
        field("PasswordField", "testApiKey", "Test API key", json!({"placeholder": hint(false, "test")})),
        field("PasswordField", "liveApiKey", "Live API key", json!({"placeholder": hint(true, "live")})),
    ];
    for (live, id, label) in [(false, "removeTest", "Remove the saved test key"), (true, "removeLive", "Remove the saved live key")] {
        if saved(live) {
            fields.push(field("Checkbox", id, "", json!({"label": label, "defaultValue": false})));
        }
    }
    fields.push(field("TextField", "accountId", "Account ID", json!({"placeholder": "acct_... (optional, for dashboard links)", "defaultValue": account})));
    let colour = profile.map(|p| p.colour.as_str()).filter(|c| COLOURS.iter().any(|k| k.0 == *c)).unwrap_or(COLOURS[0].0);
    fields.push(choice("color", "Color", colour, &COLOURS));
    fields.push(note("Keys are stored encrypted on this computer. A restricted key with only the permissions you need is safest."));
    let root = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields);
    finish(view, state, if profile.is_some() { "Edit Profile" } else { "New Profile" }, root)
}

/// Checks the form and merges it with what was saved. An empty key field keeps the old key.
fn merged(payload: &Value, id: String, old: Option<&Profile>) -> Result<Profile, String> {
    let name = ui::clean_line(form_text(payload, "name"), 100);
    if name.is_empty() {
        return Err("Give the profile a name.".into());
    }
    let key = |field: &str, remove: &str, live: bool| -> Result<String, String> {
        let typed = form_text(payload, field).trim();
        if !typed.is_empty() {
            return check_key(typed, live).map(|()| typed.to_owned());
        }
        let keep = !form_bool(payload, remove);
        Ok(old.filter(|_| keep).map(|p| p.key(live).to_owned()).unwrap_or_default())
    };
    let (test, live) = (key("testApiKey", "removeTest", false)?, key("liveApiKey", "removeLive", true)?);
    if test.is_empty() && live.is_empty() {
        return Err("Enter at least one API key.".into());
    }
    let account = form_text(payload, "accountId").trim();
    let valid = account.strip_prefix("acct_").is_some_and(|r| !r.is_empty() && r.len() < 60 && r.bytes().all(|b| b.is_ascii_alphanumeric()));
    if !account.is_empty() && !valid {
        return Err("The account ID must look like acct_123.".into());
    }
    let colour = form_text(payload, "color");
    let colour = COLOURS.iter().find(|c| c.0 == colour).unwrap_or(&COLOURS[0]).0;
    Ok(Profile { id, name, live, test, account: account.into(), colour: colour.into() })
}

async fn save(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: Option<&str>) -> CoreResult {
    let profiles = Profiles::load(ctx, payload).await?;
    let old = id.and_then(|id| profiles.all.iter().find(|p| p.id == id));
    let new_id = match id {
        Some(id) => id.to_owned(),
        None => random_hex()?,
    };
    let profile = match merged(payload, new_id, old) {
        Ok(profile) => profile,
        Err(reason) => return Ok(ui::toast("Profile not saved", &reason, false)),
    };
    let saved = secrets::update(ctx, STORE, move |saved| {
        let mut all = list(&saved["profiles"]).to_vec();
        if all.iter().any(|p| p["name"] == profile.name.as_str() && p["id"] != profile.id.as_str()) {
            return Err("Another profile already has this name.".into());
        }
        let entry = json!({"id": profile.id, "name": profile.name, "live": profile.live, "test": profile.test,
                           "account": profile.account, "colour": profile.colour});
        match all.iter_mut().find(|p| p["id"] == profile.id.as_str()) {
            Some(known) => *known = entry,
            None => all.push(entry),
        }
        saved["profiles"] = json!(all);
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => Ok(notify(show(&Profiles::load(ctx, payload).await?, state), "Profile saved", "", true)),
        Err(reason) => Ok(ui::toast("Profile not saved", &reason, false)),
    }
}

/// The Manage Stripe Accounts command.
pub async fn handle(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    if verb == "reset" {
        if confirm(ctx, "Delete all saved profiles?", "The keys saved in Tezbar are forgotten. Stripe is not changed.", "Delete").await? {
            secrets::remove(ctx, STORE).await?;
        } else {
            return Ok(sdk::unchanged());
        }
    }
    let profiles = match Profiles::load(ctx, payload).await {
        Ok(profiles) => profiles,
        Err(reason) => {
            let mut view = ui::View::default();
            view.action("Try Again", "list", Value::Null);
            view.action("Delete Saved Profiles", "reset", Value::Null);
            let text = format!("# Saved accounts cannot be read\n\n{}", ui::escape_markdown(&reason));
            return Ok(message(view, state, "Stripe Accounts", &text, None));
        }
    };
    let find = |id: &Value| profiles.all.iter().find(|p| id.as_str() == Some(&p.id));
    match verb {
        "settings" => open_settings(ctx).await,
        "add" => Ok(show_form(state, None)),
        "edit" => Ok(show_form(state, find(data))),
        "save" => save(ctx, payload, state, data.as_str()).await,
        "use" => {
            choose(ctx, data.as_str().unwrap_or_default()).await?;
            Ok(notify(show(&Profiles::load(ctx, payload).await?, state), "Account switched", "", true))
        }
        "copy-key" => match find(&data["id"]) {
            Some(profile) => ui::copy_text(ctx, profile.key(data["live"] == true), "API key copied").await,
            None => Ok(show(&profiles, state)),
        },
        "delete" => {
            let Some(profile) = find(data) else { return Ok(show(&profiles, state)) };
            let text = "Its keys are removed from Tezbar. The Stripe account itself is not changed.";
            if !confirm(ctx, &format!("Delete \"{}\"?", profile.name), text, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let gone = profile.id.clone();
            secrets::update(ctx, STORE, move |saved| {
                let mut all = list(&saved["profiles"]).to_vec();
                all.retain(|p| p["id"] != gone.as_str());
                saved["profiles"] = json!(all);
                if saved["active"] == gone.as_str() {
                    saved["active"] = Value::Null;
                    saved["mode"] = Value::Null;
                }
                Ok(())
            })
            .await?;
            Ok(notify(show(&Profiles::load(ctx, payload).await?, state), "Profile deleted", "", true))
        }
        _ => Ok(show(&profiles, state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = "sk_live_12345678";
    const TEST: &str = "sk_test_12345678";

    #[test]
    fn keys_must_match_their_mode() {
        assert!(check_key(LIVE, true).is_ok() && check_key("rk_test_12345678", false).is_ok());
        for (key, live) in [(LIVE, false), (TEST, true), ("pk_live_12345678", true), ("sk_live_", true), ("sk_live_1234567\n8", true)] {
            assert!(check_key(key, live).is_err(), "{key}");
        }
    }

    #[test]
    fn live_is_first_and_a_missing_key_never_changes_the_mode() {
        let mode = |saved: Value, live: &str, test: &str| Profiles::build(&saved, live, test).current().map(|c| c.1);
        assert_eq!(mode(json!({}), LIVE, TEST), Some(true));
        assert_eq!(mode(json!({}), "", TEST), Some(false));
        assert_eq!(mode(json!({"active": "default", "mode": "test"}), LIVE, ""), Some(false));
        assert_eq!(mode(json!({"active": "default", "mode": "live"}), "", TEST), Some(true));
        // The mode belonged to a deleted profile.
        assert_eq!(mode(json!({"active": "gone", "mode": "live"}), "", TEST), Some(false));
    }

    #[test]
    fn forms_keep_or_remove_saved_keys() {
        let old = Profile::read(&json!({"id": "a", "name": "A", "live": LIVE, "test": TEST})).unwrap();
        let form = |values: Value| merged(&json!({"formValues": values}), "a".into(), Some(&old));
        let kept = form(json!({"name": " \u{41a}\u{43e}\u{43c}\u{43f}\u{430}\u{43d}\u{438}\u{44f} "})).unwrap();
        assert_eq!((kept.live.as_str(), kept.test.as_str(), kept.name.chars().count()), (LIVE, TEST, 8));
        assert_eq!(form(json!({"name": "A", "removeLive": true})).unwrap().live, "");
        assert!(form(json!({"name": "A", "removeLive": true, "removeTest": true})).is_err());
        assert!(form(json!({"name": "A", "liveApiKey": TEST})).is_err());
        assert!(form(json!({"name": "A", "accountId": "acct_1/../x"})).is_err());
        assert!(form(json!({"name": ""})).is_err());
    }
}
