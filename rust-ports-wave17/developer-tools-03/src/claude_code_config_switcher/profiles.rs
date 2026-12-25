//! The Claude Code profiles in the database of CC Switch.
use super::json_file;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const APP: &str = "claude";
/// What CC Switch calls the chosen profile in its own settings, which it trusts more than the
/// column `is_current`.
const CURRENT: &str = "currentProviderClaude";
const KEYS: [&str; 2] = ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"];

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub notes: String,
    /// `None` when the saved settings are damaged.
    pub config: Option<Value>,
    pub created: Option<i64>,
    pub active: bool,
}

/// What the form can change. An empty `key` keeps the saved one.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub name: String,
    pub notes: String,
    pub key: String,
    pub key_name: String,
    pub forget_key: bool,
    pub address: String,
    pub model: String,
}

impl Profile {
    fn env(&self, name: &str) -> &str {
        self.config.as_ref().and_then(|config| config["env"][name].as_str()).unwrap_or_default()
    }

    pub fn address(&self) -> &str {
        self.env("ANTHROPIC_BASE_URL")
    }

    pub fn model(&self) -> &str {
        let own = self.config.as_ref().and_then(|config| config["model"].as_str()).unwrap_or_default();
        if own.is_empty() { self.env("ANTHROPIC_MODEL") } else { own }
    }

    /// The variable that holds the key, if there is one.
    pub fn key_name(&self) -> Option<&'static str> {
        KEYS.into_iter().find(|name| !self.env(name).is_empty())
    }
}

fn put(map: &mut Map<String, Value>, key: &str, value: &str) {
    if value.is_empty() {
        map.shift_remove(key);
    } else {
        map.insert(key.into(), json!(value));
    }
}

impl Draft {
    /// The settings of a profile after the changes of the form. Everything else in them stays.
    fn apply(&self, old: &Value) -> Result<Value, String> {
        let mut config = old.as_object().cloned().unwrap_or_default();
        let mut env = match config.get("env") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(env)) => env.clone(),
            Some(_) => return Err("The saved settings of this profile are damaged".into()),
        };
        put(&mut env, "ANTHROPIC_BASE_URL", &self.address);
        let own_place = config.get("model").and_then(Value::as_str).is_some_and(|m| !m.is_empty());
        if env.contains_key("ANTHROPIC_MODEL") && !own_place {
            put(&mut env, "ANTHROPIC_MODEL", &self.model);
        } else {
            put(&mut config, "model", &self.model);
        }
        let name = KEYS.into_iter().find(|name| *name == self.key_name).unwrap_or(KEYS[1]);
        let saved = KEYS.iter().find_map(|name| env.get(*name).and_then(Value::as_str).filter(|key| !key.is_empty())).unwrap_or_default().to_owned();
        let key = match (self.forget_key, self.key.is_empty()) {
            (true, _) => String::new(),
            (false, true) => saved,
            (false, false) => self.key.clone(),
        };
        for other in KEYS {
            if other != name {
                env.shift_remove(other);
            }
        }
        put(&mut env, name, &key);
        config.insert("env".into(), Value::Object(env));
        Ok(Value::Object(config))
    }
}

pub struct Store {
    database: PathBuf,
    settings: PathBuf,
}

fn trouble(error: rusqlite::Error) -> String {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    match error.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => "CC Switch is using its database right now. Try again.".into(),
        _ => "The database of CC Switch could not be used. Update CC Switch and try again.".into(),
    }
}

impl Store {
    pub fn new(home: &Path) -> Self {
        let folder = home.join(".cc-switch");
        Self { database: folder.join("cc-switch.db"), settings: folder.join("settings.json") }
    }

    pub fn exists(&self) -> bool {
        self.database.is_file()
    }

    fn open(&self) -> Result<Connection, String> {
        let db = Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(trouble)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(trouble)?;
        db.execute_batch("PRAGMA foreign_keys = ON;").map_err(trouble)?;
        Ok(db)
    }

    pub fn list(&self) -> Result<Vec<Profile>, String> {
        let db = self.open()?;
        let mut query = db
            .prepare("SELECT id, name, notes, settings_config, created_at, is_current FROM providers WHERE app_type = ?1 ORDER BY COALESCE(sort_index, 999999), name, id")
            .map_err(trouble)?;
        let rows = query
            .query_map([APP], |row| {
                let config: String = row.get(3)?;
                Ok(Profile {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    notes: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    config: serde_json::from_str::<Value>(&config).ok().filter(Value::is_object),
                    created: row.get::<_, rusqlite::types::Value>(4).map(|v| if let rusqlite::types::Value::Integer(at) = v { Some(at) } else { None })?,
                    active: row.get(5)?,
                })
            })
            .map_err(trouble)?;
        let mut all = rows.collect::<Result<Vec<_>, _>>().map_err(trouble)?;
        let chosen = json_file::read(&self.settings).ok().and_then(|s| s[CURRENT].as_str().map(str::to_owned));
        if let Some(chosen) = chosen.filter(|id| all.iter().any(|p| p.id == *id)) {
            all.iter_mut().for_each(|profile| profile.active = profile.id == chosen);
        }
        // CC Switch creates an empty profile by itself on its first start.
        let empty = |config: &Value| config.as_object().is_some_and(|map| map.keys().all(|key| key == "model" || key == "includeCoAuthoredBy"));
        all.retain(|profile| profile.active || profile.name != "default" || !profile.config.as_ref().is_some_and(empty));
        Ok(all)
    }

    pub fn find(&self, id: &str) -> Result<Profile, String> {
        self.list()?.into_iter().find(|profile| profile.id == id).ok_or_else(|| "This profile no longer exists".into())
    }

    fn insert(&self, name: &str, notes: &str, config: &Value) -> Result<(), String> {
        let sql = "INSERT INTO providers (id, app_type, name, settings_config, notes, created_at, sort_index, is_current, meta) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 999, 0, '{}')";
        self.open()?.execute(sql, params![new_uuid()?, APP, name, config.to_string(), notes, crate::kit::now_ms()]).map_err(trouble)?;
        Ok(())
    }

    pub fn create(&self, draft: &Draft) -> Result<(), String> {
        self.insert(&draft.name, &draft.notes, &draft.apply(&json!({}))?)
    }

    pub fn duplicate(&self, id: &str) -> Result<(), String> {
        let old = self.find(id)?;
        let config = old.config.ok_or("The saved settings of this profile are damaged")?;
        self.insert(&format!("{} (Copy)", old.name), &old.notes, &config)
    }

    pub fn update(&self, id: &str, draft: &Draft) -> Result<(), String> {
        let mut db = self.open()?;
        let step = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(trouble)?;
        let old: Option<String> = step
            .query_row("SELECT settings_config FROM providers WHERE id = ?1 AND app_type = ?2", [id, APP], |row| row.get(0))
            .optional()
            .map_err(trouble)?;
        let old = old.ok_or("This profile no longer exists")?;
        let old = serde_json::from_str::<Value>(&old).ok().filter(Value::is_object).ok_or("The saved settings of this profile are damaged")?;
        let config = draft.apply(&old)?.to_string();
        step.execute("UPDATE providers SET name = ?1, notes = ?2, settings_config = ?3 WHERE id = ?4 AND app_type = ?5", params![draft.name, draft.notes, config, id, APP])
            .map_err(trouble)?;
        step.commit().map_err(trouble)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        if self.find(id)?.active {
            return Err("This profile is in use. Switch to another one first.".into());
        }
        let gone = self.open()?.execute("DELETE FROM providers WHERE id = ?1 AND app_type = ?2", [id, APP]).map_err(trouble)?;
        if gone == 1 { Ok(()) } else { Err("This profile no longer exists".into()) }
    }

    fn mark(&self, id: &str) -> Result<(), String> {
        let mut db = self.open()?;
        let step = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(trouble)?;
        step.execute("UPDATE providers SET is_current = (id = ?1) WHERE app_type = ?2", [id, APP]).map_err(trouble)?;
        step.commit().map_err(trouble)?;
        if self.settings.is_file() {
            json_file::change(&self.settings, |settings| {
                settings[CURRENT] = json!(id);
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Writes the profile into the settings of Claude Code and makes it the current one.
    pub fn switch(&self, id: &str, target: &Path, backup: bool) -> Result<String, String> {
        let all = self.list()?;
        let new = all.iter().find(|profile| profile.id == id).ok_or("This profile no longer exists")?;
        let config = new.config.as_ref().ok_or("The saved settings of this profile are damaged")?;
        let old = all.iter().find(|profile| profile.active).and_then(|profile| profile.config.clone());
        // Fails before the backup if the file is damaged.
        json_file::read(target)?;
        if backup {
            json_file::back_up(target)?;
        }
        json_file::change(target, |live| {
            *live = merged(live, old.as_ref(), config);
            Ok(())
        })?;
        self.mark(id).map_err(|reason| format!("Claude Code now uses {}, but CC Switch does not know it: {reason}", new.name))?;
        Ok(new.name.clone())
    }
}

/// Settings that say which service answers, and with which model and key. They never survive a
/// switch: the key of one service must not be sent to another.
fn belongs_to_service(key: &str, in_env: bool) -> bool {
    if in_env {
        return key.starts_with("ANTHROPIC_") || key.starts_with("CLAUDE_CODE_USE_") || ["AWS_BEARER_TOKEN_BEDROCK", "CLAUDE_CODE_SUBAGENT_MODEL"].contains(&key);
    }
    ["model", "apiKey", "apiKeyHelper"].contains(&key)
}

/// The settings of Claude Code after a switch. CC Switch keeps only the settings of the service
/// in newer profiles, so hooks, permissions and other settings of the person have to stay.
fn merged(live: &Value, old: Option<&Value>, new: &Value) -> Value {
    let mut result = live.as_object().cloned().unwrap_or_default();
    result.retain(|key, _| !belongs_to_service(key, false));
    let mut env = result.get("env").and_then(Value::as_object).cloned().unwrap_or_default();
    let came_with_old = |key: &str, value: &Value| old.is_some_and(|old| old["env"].get(key) == Some(value));
    env.retain(|key, value| !belongs_to_service(key, true) && !came_with_old(key, value));
    for (key, value) in new["env"].as_object().into_iter().flatten() {
        env.insert(key.clone(), value.clone());
    }
    for (key, value) in new.as_object().into_iter().flatten().filter(|(key, _)| *key != "env") {
        result.insert(key.clone(), value.clone());
    }
    if env.is_empty() {
        result.shift_remove("env");
    } else {
        result.insert("env".into(), Value::Object(env));
    }
    Value::Object(result)
}

fn new_uuid() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "No random numbers are available")?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft { name: "Новый 👋".into(), key: "synthetic-key".into(), key_name: "ANTHROPIC_API_KEY".into(), model: "claude-opus-5-6".into(), ..Draft::default() }
    }

    fn store(home: &Path) -> Store {
        std::fs::create_dir_all(home.join(".cc-switch")).unwrap();
        let store = Store::new(home);
        Connection::open(&store.database)
            .unwrap()
            .execute_batch(
                "CREATE TABLE providers (id TEXT NOT NULL, app_type TEXT NOT NULL, name TEXT NOT NULL, settings_config TEXT NOT NULL, notes TEXT, created_at INTEGER, sort_index INTEGER, meta TEXT NOT NULL DEFAULT '{}', is_current BOOLEAN NOT NULL DEFAULT 0, in_failover_queue BOOLEAN NOT NULL DEFAULT 0, PRIMARY KEY (id, app_type));
                 INSERT INTO providers VALUES ('one', 'claude', 'One', '{\"env\":{\"ANTHROPIC_AUTH_TOKEN\":\"k1\",\"EXTRA\":\"1\"}}', NULL, 1700000000000, 1, '{}', 1, 0),
                 ('one', 'codex', 'Other app', '{}', NULL, NULL, 0, '{}', 1, 0), ('bad', 'claude', 'Bad', 'oops', '', NULL, NULL, '{}', 0, 0), ('d', 'claude', 'default', '{\"model\":\"x\"}', '', NULL, 0, '{}', 0, 0);",
            )
            .unwrap();
        store
    }

    #[test]
    fn profiles_can_be_created_changed_and_removed() {
        let home = tempfile::tempdir().unwrap();
        assert!(!Store::new(home.path()).exists());
        let store = store(home.path());
        store.create(&draft()).unwrap();
        let names = |store: &Store| store.list().unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(&store), ["One", "Новый 👋", "Bad"]);
        let id = store.list().unwrap()[1].id.clone();
        assert_eq!((id.len(), id.as_bytes()[14]), (36, b'4'));
        store.duplicate(&id).unwrap();
        store.update(&id, &Draft { key: String::new(), name: "Changed".into(), key_name: "ANTHROPIC_AUTH_TOKEN".into(), ..draft() }).unwrap();
        let changed = store.find(&id).unwrap();
        assert_eq!(changed.config.unwrap(), json!({"model": "claude-opus-5-6", "env": {"ANTHROPIC_AUTH_TOKEN": "synthetic-key"}}));
        store.delete(&id).unwrap();
        assert_eq!(names(&store), ["One", "Новый 👋 (Copy)", "Bad"]);
        assert!(store.delete("one").unwrap_err().contains("in use"));
        assert!(store.duplicate("bad").is_err() && store.update("bad", &draft()).is_err() && store.find("x").is_err());
    }

    #[test]
    fn a_switch_tells_cc_switch_and_keeps_a_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        std::fs::write(&store.settings, "{\"currentProviderClaude\":\"one\",\"language\":\"en\"}").unwrap();
        store.create(&draft()).unwrap();
        let id = store.list().unwrap()[1].id.clone();
        let target = home.path().join(".claude/settings.json");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "{\"hooks\":{\"Stop\":[]},\"env\":{\"ANTHROPIC_AUTH_TOKEN\":\"k1\",\"EXTRA\":\"1\",\"OWN\":\"2\"}}").unwrap();
        store.switch(&id, &target, true).unwrap();
        assert_eq!(json_file::read(&target).unwrap(), json!({"hooks": {"Stop": []}, "model": "claude-opus-5-6", "env": {"OWN": "2", "ANTHROPIC_API_KEY": "synthetic-key"}}));
        assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 2);
        assert_eq!(json_file::read(&store.settings).unwrap(), json!({"currentProviderClaude": id, "language": "en"}));
        assert!(store.find(&id).unwrap().active && !store.find("one").unwrap().active);
        let other: bool = store.open().unwrap().query_row("SELECT is_current FROM providers WHERE app_type = 'codex'", [], |row| row.get(0)).unwrap();
        assert!(other, "profiles of other programs are left alone");
        std::fs::write(&target, "{broken").unwrap();
        assert!(store.switch("one", &target, true).is_err() && store.find(&id).unwrap().active);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{broken");
    }

    #[test]
    fn the_key_of_one_service_never_reaches_another() {
        let live = json!({"model": "a", "apiKeyHelper": "x", "env": {"ANTHROPIC_BASE_URL": "https://a", "ANTHROPIC_AUTH_TOKEN": "k", "CLAUDE_CODE_USE_BEDROCK": "1"}});
        assert_eq!(merged(&live, None, &json!({"env": {}})), json!({}));
        let edited = json!({"env": {"EXTRA": "changed"}});
        assert_eq!(merged(&edited, Some(&json!({"env": {"EXTRA": "1"}})), &json!({})), edited);
    }

    #[test]
    fn the_form_changes_only_its_own_settings() {
        let old = json!({"hooks": {}, "env": {"ANTHROPIC_MODEL": "kimi", "ANTHROPIC_AUTH_TOKEN": "k", "X": "1"}});
        let change = Draft { model: "other".into(), key_name: "ANTHROPIC_AUTH_TOKEN".into(), address: "https://a.example".into(), ..Draft::default() };
        assert_eq!(change.apply(&old).unwrap(), json!({"hooks": {}, "env": {"ANTHROPIC_MODEL": "other", "ANTHROPIC_AUTH_TOKEN": "k", "X": "1", "ANTHROPIC_BASE_URL": "https://a.example"}}));
        let forget = Draft { forget_key: true, ..change };
        assert!(forget.apply(&old).unwrap()["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
        assert!(draft().apply(&json!({"env": 5})).is_err());
    }
}
