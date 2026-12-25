//! Slack for the two Slack extensions. Both work with the user's own Slack app: its token is in the
//! extension settings, and no app of somebody else is involved.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_port_kit::{ui, web::{Reply, Request}};

const API: &str = "https://slack.com/api";
pub const TOKEN: &str = "slackToken";
/// Workspaces can have more channels than a menu can show.
pub const MOST_CHANNELS: usize = 5000;

/// The Slack app an extension needs.
pub struct Needs {
    pub app: &'static str,
    pub scopes: &'static [&'static str],
}

impl Needs {
    /// The page on which Slack creates an app with exactly these rights.
    fn page(&self) -> String {
        let manifest = json!({"display_information": {"name": self.app}, "oauth_config": {"scopes": {"user": self.scopes}}});
        kit::address("https://api.slack.com/apps", &[("new_app", "1"), ("manifest_json", &manifest.to_string())])
    }

    fn setup(&self, title: &str, reason: &str) -> Fault {
        let steps = "Create your own Slack app with the button below, install it to your workspace, copy the User OAuth Token from “OAuth & Permissions” and paste it into the extension settings.";
        Fault::setup(title, format!("{reason} {steps}").trim()).link("Create Slack App", &self.page()).link("Open My Slack Apps", "https://api.slack.com/apps")
    }
}

pub struct Slack {
    token: String,
    needs: &'static Needs,
    /// How many seconds of waiting Slack may ask for.
    patience: u64,
}

impl Slack {
    pub fn new(preferences: &Value, needs: &'static Needs, patience: u64) -> Result<Self, Fault> {
        let token = text(preferences, TOKEN).trim().to_owned();
        if token.is_empty() {
            return Err(needs.setup("Connect Slack", ""));
        }
        let plausible = token.starts_with("xox") && token.len() < 1000 && token.bytes().all(|b| b.is_ascii_graphic());
        if !plausible {
            return Err(needs.setup("This Is Not a Slack Token", "A Slack user token starts with xoxp-."));
        }
        Ok(Self { token, needs, patience })
    }

    /// Tells the accounts apart in saved data, without saying anything about the token.
    pub fn account(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        ("tezbar-slack", &self.token).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    /// What Slack's reason means for the user.
    fn refusal(&self, reason: &str) -> Fault {
        match reason {
            "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive" => self.needs.setup("Slack Did Not Accept the Token", "It may have been revoked."),
            "missing_scope" | "not_allowed_token_type" | "no_permission" => {
                self.needs.setup("The Token Lacks Permissions", &format!("It needs these user scopes: {}.", self.needs.scopes.join(", ")))
            }
            "ratelimited" | "rate_limited" => Fault::titled("Too Many Requests", "Slack limits how often it can be asked. Wait a minute, then try again."),
            "not_in_channel" => Fault::titled("Not in This Channel", "Join the channel in Slack first."),
            "channel_not_found" => Fault::titled("Channel Not Found", "Slack does not know this channel, or your account cannot see it."),
            "thread_not_found" | "message_not_found" => Fault::titled("Thread Not Found", "This thread does not exist in the channel."),
            "is_archived" => Fault::titled("Channel Is Archived", "Nobody can write in an archived channel."),
            "msg_too_long" => Fault::titled("Message Too Long", "Slack does not take a message of this length. Shorten it."),
            "restricted_action" | "access_denied" | "team_access_not_granted" => Fault::titled("Not Allowed", "The rules of this workspace do not allow it."),
            reason => {
                let name: String = reason.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect();
                Fault::titled("Slack Refused", if name.is_empty() { "Slack gave no reason. Try again later.".into() } else { format!("Slack gave the reason “{name}”.") })
            }
        }
    }

    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        let answer = kit::judge(reply, "Slack")?;
        match answer["ok"].as_bool() {
            Some(true) => Ok(answer),
            Some(false) => Err(self.refusal(text(&answer, "error"))),
            None => Err(Fault::titled("Unreadable Answer", "Slack sent something unexpected. Try again later.")),
        }
    }

    /// A question that changes nothing in Slack. It waits as often as Slack asks for it, within reason.
    pub async fn ask(&self, method: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
        let url = kit::address(&format!("{API}/{method}"), pairs);
        let mut waits = 0;
        loop {
            let reply = kit::read(|| Request::get(&url).bearer(&self.token).limit(32 * 1024 * 1024)).await?;
            let limited = reply.status == 429;
            let seconds = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(5).max(1);
            if !limited || seconds > self.patience || waits > 20 {
                return self.judge(reply);
            }
            waits += 1;
            tokio::time::sleep(Duration::from_secs(seconds)).await;
        }
    }

    /// Something that others will see. It is sent once and never repeated here.
    pub async fn tell(&self, method: &str, body: Value) -> Result<Value, Fault> {
        let reply = kit::write(Request::post(format!("{API}/{method}"), body).bearer(&self.token).timeout(20)).await?;
        self.judge(reply)
    }

    /// All entries of a list that comes in pages, up to `most`. The flag says that there are more.
    pub async fn all(&self, method: &str, pairs: &[(&str, &str)], list: &str, most: usize) -> Result<(Vec<Value>, bool), Fault> {
        let (mut found, mut cursor) = (vec![], String::new());
        loop {
            let mut pairs = pairs.to_vec();
            if !cursor.is_empty() {
                pairs.push(("cursor", &cursor));
            }
            let answer = self.ask(method, &pairs).await?;
            found.extend(kit::objects(&answer[list]));
            let next = text(&answer["response_metadata"], "next_cursor").to_owned();
            if found.len() >= most {
                let more = found.len() > most || !next.is_empty();
                found.truncate(most);
                return Ok((found, more));
            }
            // The same cursor again would never end.
            if next.is_empty() || next == cursor {
                return Ok((found, false));
            }
            cursor = next;
        }
    }

    /// Id and name of every channel the user can choose, by name.
    pub async fn channels(&self) -> Result<(Vec<Value>, bool), Fault> {
        let pairs = [("exclude_archived", "true"), ("limit", "1000"), ("types", "public_channel,private_channel")];
        let (found, more) = self.all("conversations.list", &pairs, "channels", MOST_CHANNELS).await?;
        let mut channels: Vec<Value> = found
            .iter()
            .filter(|channel| channel["is_archived"] != true && !text(channel, "id").is_empty() && !text(channel, "name").is_empty())
            .map(|channel| json!({"id": ui::clean_line(text(channel, "id"), 40), "name": ui::clean_line(text(channel, "name"), 200)}))
            .collect();
        channels.sort_by_key(|channel| text(channel, "name").to_lowercase());
        Ok((channels, more))
    }
}

/// The options of a channel menu.
pub fn options(channels: &Value) -> Value {
    kit::array(channels).iter().map(|channel| json!([channel["id"], format!("#{}", text(channel, "name"))])).collect()
}

/// `1234567890.123456` from the forms in which Slack shows a message id.
pub fn timestamp(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('p').unwrap_or(raw);
    let digits = |part: &str| !part.is_empty() && part.len() <= 20 && part.bytes().all(|b| b.is_ascii_digit());
    if let Some((seconds, rest)) = raw.split_once('.') {
        return (digits(seconds) && digits(rest)).then(|| raw.to_owned());
    }
    let (seconds, rest) = raw.split_at_checked(raw.len().checked_sub(6)?)?;
    (digits(seconds) && digits(rest)).then(|| format!("{seconds}.{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEEDS: Needs = Needs { app: "Test", scopes: &["chat:write"] };

    #[test]
    fn message_ids_have_one_form() {
        for raw in ["1234567890.123456", "p1234567890123456", " 1234567890123456 "] {
            assert_eq!(timestamp(raw).as_deref(), Some("1234567890.123456"), "{raw}");
        }
        for bad in ["", "p", "123456", "12a4567890", "1.2.3", "я1234567", "1234567890.", "https://x"] {
            assert_eq!(timestamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_missing_token_explains_the_setup() {
        let fault = Slack::new(&json!({}), &NEEDS, 1).err().unwrap();
        assert!(fault.settings && fault.links[0].1.starts_with("https://api.slack.com/apps?new_app=1&manifest_json=%7B") && fault.links[0].1.contains("chat%3Awrite"));
        assert!(Slack::new(&json!({"slackToken": "secret"}), &NEEDS, 1).is_err());
        let slack = Slack::new(&json!({"slackToken": " xoxp-1 "}), &NEEDS, 1).unwrap();
        assert!(!slack.account().contains("xoxp") && slack.account().len() == 16);
        for (reason, settings) in [("invalid_auth", true), ("missing_scope", true), ("not_in_channel", false), ("<b>odd</b>", false), ("", false)] {
            let fault = slack.refusal(reason);
            assert!(fault.settings == settings && !fault.message.contains('<'), "{fault:?}");
        }
    }
}
