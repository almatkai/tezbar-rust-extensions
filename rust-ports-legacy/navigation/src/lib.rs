pub mod quick_event;
pub mod raindrop;

use serde_json::Value;
use std::{collections::HashMap, sync::Mutex};

#[derive(Default)]
struct Submissions(Mutex<HashMap<String, String>>);

impl Submissions {
    // The SDK rolls back staged UI state on cancellation. Track dispatched writes separately.
    fn claim(&self, session: &str, revision: &str) -> bool {
        let mut attempts = self.0.lock().unwrap();
        if attempts.get(session).is_some_and(|prior| prior == revision) {
            return false;
        }
        attempts.insert(session.into(), revision.into());
        true
    }

    fn dispose(&self, session: &str) {
        self.0.lock().unwrap().remove(session);
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn acknowledged(value: &Value) -> bool {
    value == true || value["ok"] == true
}
