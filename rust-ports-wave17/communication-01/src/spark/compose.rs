//! Writing e-mail. Everything becomes a draft in Spark first; sending is a second, confirmed step.
use super::{cli, expect, keep, or, saved, words, Spark};
use crate::kit::{self, addresses, text,After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub fn new(to: &str, subject: &str) -> Value {
    json!({"page": "compose", "how": "", "to": to, "subject": subject})
}

/// `how` is the option of `spark draft`: reply-to, reply-all or forward.
pub fn answer(how: &str, id: &str, subject: &str) -> Value {
    json!({"page": "compose", "how": how, "id": id, "subject": subject})
}

fn title(how: &str) -> &'static str {
    match how {
        "reply-to" => "Reply",
        "reply-all" => "Reply All",
        "forward" => "Forward",
        _ => "New E-mail",
    }
}

/// The addresses a draft can be written from: accounts, their aliases and shared inboxes.
fn senders(accounts: &[Value]) -> Vec<(String, String)> {
    let may = |holder: &Value| ["triage", "send"].contains(&text(holder, "access"));
    let named = |address: &Value, name: &str| match text(address, name).trim() {
        "" => text(address, "email").to_owned(),
        name => format!("{} <{}>", ui::clean_line(name, 200), text(address, "email")),
    };
    let mut found: Vec<(String, String)> = vec![];
    let mut add = |email: &Value, title: String| {
        let email = kit::id(email);
        if !email.is_empty() && !found.iter().any(|known| known.0 == email) {
            found.push((email, title));
        }
    };
    for account in accounts {
        if may(account) {
            add(&account["email"], named(account, "title"));
            kit::array(&account["aliases"]).iter().for_each(|alias| add(&alias["email"], named(alias, "name")));
        }
        for team in kit::array(&account["teams"]) {
            for inbox in kit::array(&team["shared_inboxes"]).iter().filter(|inbox| may(inbox)) {
                add(&inbox["email"], format!("{} ({})", text(inbox, "email"), ui::clean_line(text(team, "name"), 100)));
            }
        }
    }
    found
}

/// What was filled in, checked.
#[derive(Debug, Default)]
struct Letter {
    args: Vec<String>,
    /// Who gets it, in words for the confirmation.
    recipients: String,
}

/// The arguments of `spark draft`, or the fields that are wrong.
fn letter(screen: &Value, form: &Value) -> Result<Letter, Vec<(&'static str, String)>> {
    let how = text(screen, "how");
    let template = text(form, "template");
    let mut letter = Letter { args: vec!["draft".into()], ..Letter::default() };
    let mut errors = vec![];
    if !how.is_empty() {
        letter.args.push(cli::option(how, text(screen, "id")));
    }
    if !text(form, "from").is_empty() {
        letter.args.push(cli::option("account", text(form, "from")));
    }
    let mut lines = vec![];
    for (name, title) in [("to", "To"), ("cc", "Cc"), ("bcc", "Bcc")] {
        if (how.starts_with("reply")) || (how == "forward" && name != "to") {
            continue;
        }
        match addresses(text(form, name)) {
            Ok(list) if list.is_empty() && name == "to" && template.is_empty() => errors.push((name, "Add at least one recipient".to_owned())),
            Ok(list) => {
                letter.args.extend(list.iter().map(|address| cli::option(name, address)));
                if !list.is_empty() {
                    lines.push(format!("{title}: {}", list.join(", ")));
                }
            }
            Err(error) => errors.push((name, error)),
        }
    }
    let body = text(form, "body");
    if how.is_empty() {
        let subject = ui::clean_line(text(form, "subject"), 900);
        if !subject.is_empty() {
            lines.push(format!("Subject: {subject}"));
            letter.args.push(cli::option("subject", &subject));
        }
        if body.trim().is_empty() && template.is_empty() {
            errors.push(("body", "Write a message or choose a template".to_owned()));
        }
    }
    if !body.trim().is_empty() {
        letter.args.push(cli::option("body", body));
    }
    if !template.is_empty() {
        letter.args.push(cli::option("template", template));
        // Only the fields of this template: another one may have been chosen since.
        for (index, blank) in kit::array(&screen["blanks"]).iter().enumerate().filter(|_| template == text(screen, "template")) {
            let value = ui::clean_line(text(form, &format!("blank{index}")), 2000);
            if !value.is_empty() {
                letter.args.push(cli::option("placeholder", &format!("{}={value}", text(blank, "name"))));
            }
        }
    }
    if form["noSignature"] == true {
        letter.args.push("--no-signature".into());
    }
    letter.recipients = lines.join("\n");
    if errors.is_empty() { Ok(letter) } else { Err(errors) }
}

impl Spark<'_> {
    pub async fn load_compose(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let fresh = text(screen, "how").is_empty();
        let ask_templates = async {
            if fresh { self.ask(&words(&["templates", "--page-size", "200"])).await.ok() } else { None }
        };
        let ask_accounts = words(&["accounts"]);
        let (accounts, templates) = tokio::join!(self.ask(&ask_accounts), ask_templates);
        screen["senders"] = json!(senders(expect(&accounts?, "accounts")?));
        // Without templates an e-mail can still be written.
        let templates = templates.unwrap_or_default();
        let named = kit::array(&templates["templates"]).iter().map(|entry| (kit::id(&entry["id"]), ui::clean_line(text(entry, "name"), 200)));
        screen["templates"] = json!(named.filter(|entry| !entry.0.is_empty()).collect::<Vec<_>>());
        screen["from"] = saved(ctx, "from").await;
        Ok(())
    }

    /// Shows the blanks of a template as fields.
    pub async fn choose_template(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let id = text(&payload["formValues"], "template").to_owned();
        screen["template"] = json!(id);
        screen["blanks"] = json!([]);
        if id.is_empty() {
            return Err(Fault::titled("No Template", "Choose a template first."));
        }
        let template = self.ask(&words(&["template", &id])).await?;
        let blanks: Vec<&Value> = kit::array(&template["placeholders"]).iter().filter(|blank| text(blank, "kind") == "manual" && !text(blank, "name").is_empty()).take(50).collect();
        let none = blanks.is_empty();
        screen["blanks"] = json!(blanks);
        let subject = ui::clean_line(text(&template, "subject"), 300);
        Ok(if none { After::Said("Nothing to Fill In".into(), or(subject, "This template is ready to use.")) } else { After::Redraw })
    }

    pub async fn save_draft(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value, send: bool) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let fresh = text(screen, "how").is_empty();
        let letter = letter(screen, form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        kit::typed(screen, payload);
        keep(ctx, "from", form["from"].clone()).await;
        // After a failed attempt to send, the same text must not become a second draft.
        if screen["drafted"] != json!(letter.args) || !screen["draft"].is_object() {
            screen["draft"] = self.ask(&letter.args).await?;
            screen["drafted"] = json!(letter.args);
        }
        let draft = screen["draft"].clone();
        let id = kit::id(&draft["id"]);
        let blanks: Vec<&str> = kit::array(&draft["unresolved_placeholders"]).iter().filter_map(Value::as_str).collect();
        let open = if blanks.is_empty() { String::new() } else { format!("Not filled in: {}", ui::clean_line(&blanks.join(", "), 300)) };
        let mut done = |title: &str, message: &str| {
            *screen = json!({"page": "sent", "title": title, "message": message, "link": draft["link"]});
            Ok(After::Said(title.to_owned(), message.to_owned()))
        };
        if !send {
            return done("Draft Saved in Spark", &open);
        }
        if id.is_empty() {
            return Err(Fault::titled("Not Sent", "Spark saved the draft but did not say which one it is. Send it in Spark."));
        }
        let to = or(letter.recipients, if fresh { "The template names the recipients." } else { "It goes to the people of this conversation." });
        let question = [to, open, "It cannot be taken back from here.".into()];
        let question = question.iter().filter(|line| !line.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
        if !kit::confirm(ctx, "Send This E-mail?", &question, "Send").await? {
            return done("Draft Saved in Spark", "It was not sent.");
        }
        let failed = |fault: Fault| Fault { title: "Draft Saved, but Not Sent".into(), ..fault };
        let answer = self.ask(&words(&["action", "send", &id])).await.map_err(failed)?;
        if let Some(message) = cli::held(&answer) {
            return done("Handed to Spark", &message);
        }
        cli::outcome(&answer, "messages").map_err(failed)?;
        done("E-mail Sent", "")
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let how = text(screen, "how");
    let mut fields = vec![];
    if !how.is_empty() {
        fields.push(kit::describe(title(how), &or(ui::clean_line(text(screen, "subject"), 300), "No subject")));
    }
    let pairs = |list: &Value, first: &str| {
        let mut options = vec![json!(["", first])];
        options.extend(kit::array(list).iter().cloned());
        json!({"options": options})
    };
    // An address that is gone since the last time is no choice any more.
    let from = Some(&screen["from"]).filter(|from| kit::array(&screen["senders"]).iter().any(|sender| sender[0] == **from)).cloned().unwrap_or(json!(""));
    fields.push(kit::field("Dropdown", "from", "From", screen, from, pairs(&screen["senders"], "Default Account")));
    let templates = !kit::array(&screen["templates"]).is_empty();
    if templates {
        fields.push(kit::field("Dropdown", "template", "Template", screen, json!(""), pairs(&screen["templates"], "None")));
        for (index, blank) in kit::array(&screen["blanks"]).iter().enumerate() {
            let hint = if blank["is_required"] == true { "Required by the template" } else { "Optional" };
            let name = ui::clean_line(text(blank, "name"), 100);
            fields.push(kit::field("TextField", &format!("blank{index}"), &name, screen, json!(text(blank, "current_value")), json!({"placeholder": hint})));
        }
    }
    if !how.starts_with("reply") {
        fields.push(kit::field("TextField", "to", "To", screen, json!(text(screen, "to")), json!({"placeholder": "ann@example.com, Bob <bob@example.com>"})));
    }
    if how.is_empty() {
        fields.push(kit::field("TextField", "cc", "Cc", screen, json!(""), json!({})));
        fields.push(kit::field("TextField", "bcc", "Bcc", screen, json!(""), json!({})));
        fields.push(kit::field("TextField", "subject", "Subject", screen, json!(text(screen, "subject")), json!({})));
    }
    fields.push(kit::field("TextArea", "body", "Message", screen, json!(""), json!({"placeholder": "Markdown is allowed. Spark adds your signature."})));
    fields.push(kit::field("Checkbox", "noSignature", "", screen, json!(false), json!({"label": "Leave out my signature"})));
    let mut actions = vec![view.submit("Send…", "draft", json!(true)), view.submit("Save Draft", "draft", json!(false))];
    if templates {
        actions.push(view.submit("Load Template Fields", "template", Value::Null));
    }
    Page::new(title(how), kit::form(fields, actions))
}

/// What became of the e-mail, with the way to it in Spark.
pub fn draw_sent(screen: &Value, view: &mut View) -> Page {
    let title = text(screen, "title");
    let mut ids = vec![];
    if !text(screen, "link").is_empty() {
        ids.push(view.action("Open in Spark", "in-spark", json!({"link": screen["link"]})));
    }
    ids.push(view.action("Write Another E-mail", "push", new("", "")));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(text(screen, "message")));
    Page::new(title, kit::detail(&markdown, &[], ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_letter_is_checked() {
        let screen = new("", "");
        let form = json!({"from": "me@a.example", "to": "Ann <ann@a.example>, bob@b.example", "cc": "c@c.example", "subject": " Hi\nBcc: x ", "body": "- one\n- two", "noSignature": true});
        let good = letter(&screen, &form).unwrap();
        let expected = ["draft", "--account=me@a.example", "--to=ann@a.example", "--to=bob@b.example", "--cc=c@c.example", "--subject=Hi Bcc: x", "--body=- one\n- two", "--no-signature"];
        assert_eq!(good.args, expected);
        assert_eq!(good.recipients, "To: ann@a.example, bob@b.example\nCc: c@c.example\nSubject: Hi Bcc: x");
        let wrong = letter(&screen, &json!({"to": "", "bcc": "nobody"})).unwrap_err();
        assert_eq!(wrong.iter().map(|error| error.0).collect::<Vec<_>>(), ["to", "bcc", "body"]);
    }

    #[test]
    fn answers_need_no_recipients() {
        assert_eq!(letter(&answer("reply-all", "7", "x"), &json!({"to": "ignored", "body": ""})).unwrap().args, ["draft", "--reply-all=7"]);
        assert_eq!(letter(&answer("forward", "7", "x"), &json!({"to": "a@b.example"})).unwrap().args, ["draft", "--forward=7", "--to=a@b.example"]);
        assert!(letter(&answer("forward", "7", "x"), &json!({})).is_err());
    }

    #[test]
    fn blanks_belong_to_their_template() {
        let mut screen = new("", "");
        screen["template"] = json!("5");
        screen["blanks"] = json!([{"name": "client"}, {"name": "date"}]);
        assert_eq!(letter(&screen, &json!({"template": "5", "blank0": "Ann = Co"})).unwrap().args, ["draft", "--template=5", "--placeholder=client=Ann = Co"]);
        assert_eq!(letter(&screen, &json!({"template": "6", "blank0": "Ann"})).unwrap().args, ["draft", "--template=6"]);
    }

    #[test]
    fn only_addresses_with_access_can_write() {
        let accounts = json!([
            {"email": "a@a.example", "title": "Work", "access": "send", "aliases": [{"email": "b@a.example"}, {"email": "a@a.example"}], "teams": []},
            {"email": "c@a.example", "access": "read-only", "aliases": [{"email": "d@a.example"}], "teams": [{"name": "Help", "shared_inboxes": [{"email": "help@a.example", "access": "triage"}, {"email": "x@a.example", "access": "read-only"}]}]},
        ]);
        let found = senders(kit::array(&accounts));
        let expected = [("a@a.example", "Work <a@a.example>"), ("b@a.example", "b@a.example"), ("help@a.example", "help@a.example (Help)")];
        assert_eq!(found.iter().map(|entry| (entry.0.as_str(), entry.1.as_str())).collect::<Vec<_>>(), expected);
    }
}
