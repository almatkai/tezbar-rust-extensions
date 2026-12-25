//! Whether the command-line programs of AWS, Google Cloud and Azure are signed in.
//!
//! It only asks them; it never signs in or out. The one answer that is a token (Google's
//! application default credentials) is looked at only for being there and dropped at once.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Reading from a cloud service can take a while, starting these programs too.
const PATIENCE: Duration = Duration::from_secs(20);
/// How many AWS profiles are tried.
const PROFILES: usize = 30;

#[derive(Debug, PartialEq)]
enum Status {
    In(String),
    Out,
    Missing,
    Silent,
}

impl Status {
    fn json(self, name: &str) -> Value {
        let (word, account) = match self {
            Self::In(account) => ("Logged In", account),
            Self::Out => ("Not Logged In", String::new()),
            Self::Missing => ("Not Installed", String::new()),
            Self::Silent => ("No Answer", String::new()),
        };
        json!({"name": name, "word": word, "account": account})
    }
}

/// What a program printed; `None` when it reported a failure.
async fn ask(program: &Path, arguments: &[&str], profile: Option<&str>) -> Result<Option<String>, Status> {
    let mut command = files::command(program);
    command.args(arguments).env("AWS_PAGER", "").env("CLOUDSDK_CORE_DISABLE_PROMPTS", "1").env("AZURE_CORE_ONLY_SHOW_ERRORS", "1");
    if let Some(profile) = profile {
        command.env("AWS_PROFILE", profile);
    }
    let output = tokio::time::timeout(PATIENCE, command.output()).await.map_err(|_| Status::Silent)?.map_err(|_| Status::Silent)?;
    Ok(output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
}

async fn aws() -> Result<Status, Status> {
    const WHO: [&str; 3] = ["sts", "get-caller-identity", "--output=json"];
    let program = files::program("aws").ok_or(Status::Missing)?;
    // An unreachable default account must not hide a profile that works.
    let first = ask(&program, &WHO, None).await;
    if matches!(first, Ok(Some(_))) {
        return Ok(Status::In("default".into()));
    }
    let list = ask(&program, &["configure", "list-profiles"], None).await?.unwrap_or_default();
    let profiles: Vec<String> = list.lines().map(str::trim).filter(|p| !p.is_empty()).take(PROFILES).map(str::to_owned).collect();
    let answers = kit::fan_out(profiles, 5, |profile| {
        let program = program.clone();
        async move { matches!(ask(&program, &WHO, Some(&profile)).await, Ok(Some(_))).then_some(profile) }
    });
    match answers.await.into_iter().flatten().next() {
        Some(profile) => Ok(Status::In(profile)),
        None => first.map(|_| Status::Out),
    }
}

fn google_credentials() -> PathBuf {
    let folder = if cfg!(feature = "fixture-network") || !cfg!(windows) { files::home().join(".config") } else { dirs::config_dir().unwrap_or_default() };
    folder.join("gcloud/application_default_credentials.json")
}

async fn google() -> Result<Status, Status> {
    let program = files::program("gcloud").ok_or(Status::Missing)?;
    let accounts = ask(&program, &["auth", "list", "--filter=status:ACTIVE", "--format=value(account)"], None).await?.unwrap_or_default();
    if let Some(account) = accounts.lines().map(str::trim).find(|line| !line.is_empty()) {
        return Ok(Status::In(account.to_owned()));
    }
    if !google_credentials().is_file() {
        return Ok(Status::Out);
    }
    let works = ask(&program, &["auth", "application-default", "print-access-token"], None).await?.is_some_and(|token| !token.trim().is_empty());
    Ok(if works { Status::In("Application Default Credentials".into()) } else { Status::Out })
}

fn azure_account(printed: &str) -> String {
    let account: Value = serde_json::from_str(printed).unwrap_or_default();
    Some(text(&account["user"], "name")).filter(|name| !name.is_empty()).unwrap_or(text(&account, "name")).to_owned()
}

async fn azure() -> Result<Status, Status> {
    let program = files::program("az").ok_or(Status::Missing)?;
    let printed = ask(&program, &["account", "show", "--output=json"], None).await?;
    Ok(printed.map_or(Status::Out, |printed| Status::In(azure_account(&printed))))
}

struct Clouds;

impl App for Clouds {
    fn home(&self) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (aws, google, azure) = tokio::join!(aws(), google(), azure());
        let known = |status: Result<Status, Status>| status.unwrap_or_else(|problem| problem);
        kit::set(screen, "clouds", json!([known(aws).json("AWS"), known(google).json("Google Cloud"), known(azure).json("Azure")]));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = view.action("Refresh Status", "refresh", Value::Null);
        kit::key(view, &["cmd"], "r");
        let rows = kit::array(&screen["clouds"]).iter().map(|cloud| {
            let (name, word, account) = (text(cloud, "name"), text(cloud, "word"), kit::line(text(cloud, "account")));
            let icon = match word {
                "Logged In" => kit::tinted("raycast-checkmark", "green"),
                "Not Logged In" => kit::tinted("raycast-xmark", "red"),
                _ => kit::tinted("raycast-minus", "orange"),
            };
            let whom = if account.is_empty() { String::new() } else { format!(" as {account}") };
            let copy = kit::copy(view, "Copy Status", &format!("{name}: {word}{whom}"), "Copied the Status");
            kit::row(name, name, &account, icon, &[word], vec![copy, again.clone()])
        });
        let rows = rows.collect();
        ("Cloud CLI Login Statuses".into(), ui::node("List", json!({"searchBarPlaceholder": "Search clouds"}), rows))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Clouds, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azure_names_the_user_or_the_subscription() {
        assert_eq!(azure_account(r#"{"name": "Plan", "user": {"name": "me@example.com"}}"#), "me@example.com");
        assert_eq!(azure_account(r#"{"name": "План"}"#), "План");
        assert_eq!(azure_account("WARNING"), "");
    }

    #[test]
    fn each_status_has_its_words() {
        assert_eq!(Status::In("dev".into()).json("AWS"), json!({"name": "AWS", "word": "Logged In", "account": "dev"}));
        assert_eq!(Status::Missing.json("Azure")["word"], "Not Installed");
    }
}
