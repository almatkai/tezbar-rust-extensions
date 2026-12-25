//! Opens GitHub repositories, branches, pull requests and issues in Gitpod, and starts, stops and
//! opens workspaces. Gitpod is called Ona today and has a new API; the old one is switched off.
mod contexts;
mod feedback;
mod github;
pub mod menu;
mod ona;
mod recent;
mod workspaces;

use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Gitpod<'a> {
    prefs: &'a Value,
    command: &'a str,
}

impl App for Gitpod<'_> {
    fn home(&self) -> Value {
        match self.command {
            "feedback_form" => feedback::home(),
            "gitpod_dashboard" => workspaces::home(),
            _ => contexts::home(),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "repositories" => contexts::load_repositories(ctx, self.prefs, screen).await,
            "repository" => contexts::load_repository(ctx, self.prefs, screen).await,
            "workspaces" => workspaces::load(self.prefs, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "repositories" => contexts::draw_repositories(self.prefs, screen, view),
            "repository" => contexts::draw_repository(self.prefs, screen, view),
            "configure" => contexts::draw_configure(self.prefs, screen, view),
            "workspaces" => workspaces::draw(screen, view),
            _ => feedback::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match text(screen, "kind") {
            "workspaces" => workspaces::act(ctx, self.prefs, verb, &data, screen).await,
            "feedback" => feedback::act(ctx, payload, screen).await,
            _ => contexts::act(ctx, self.prefs, verb, &data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let prefs = &payload["preferences"];
    menu::learn_account(prefs);
    kit::serve(&Gitpod { prefs, command }, ctx, op, payload, state).await
}

/// How long ago something was, such as "3 days ago".
fn since(time: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(time) else { return String::new() };
    let minutes = chrono::Utc::now().signed_duration_since(then).num_minutes();
    let (count, unit) = match minutes {
        ..1 => return "just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..43_200 => (minutes / 1440, "day"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    format!("{} ago", kit::plural(usize::try_from(count).unwrap_or(0), unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_become_words() {
        let ago = |minutes: i64| (chrono::Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339();
        let found = [0, 1, 59, 60, 1500, 50_000, 1_100_000].map(|minutes| since(&ago(minutes)));
        assert_eq!(found, ["just now", "1 minute ago", "59 minutes ago", "1 hour ago", "1 day ago", "1 month ago", "2 years ago"]);
        assert_eq!((since("nonsense"), since(&ago(-90))), (String::new(), "just now".into()));
    }
}
