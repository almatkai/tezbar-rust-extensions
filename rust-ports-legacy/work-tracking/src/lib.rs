mod api;
mod gitlab;
mod jira;
mod storage;
mod tray;
mod ui;

use api::{Account, Api};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use ui::View;

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Jira,
    GitLab,
}

impl Provider {
    fn title(self) -> &'static str {
        match self {
            Self::Jira => "Jira",
            Self::GitLab => "GitLab",
        }
    }
}

struct Port {
    provider: Provider,
    client: reqwest::Client,
    account_version: AtomicU64,
    account_lock: tokio::sync::Mutex<()>,
    trays: tray::Trays,
}

struct Adapter(Arc<Port>);

pub async fn run(provider: Provider) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter(Arc::new(Port {
        provider,
        client: api::client()?,
        account_version: AtomicU64::new(0),
        account_lock: tokio::sync::Mutex::new(()),
        trays: tray::Trays::default(),
    })))
    .await
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.0.provider {
            Provider::Jira => "com.tezbar.native.jira",
            Provider::GitLab => "com.tezbar.native.gitlab",
        }
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.0.provider {
            Provider::Jira => jira::COMMANDS,
            Provider::GitLab => gitlab::COMMANDS,
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let _ = self.0.trays.root.set(ctx.clone());
            Ok(json!({"ready":true}))
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if tray::is_menu(command) {
                if operation == RUN {
                    self.activate_tray(ctx, command, &payload["preferences"])
                        .await?;
                    return Ok(sdk::no_view("GitLab menu enabled."));
                }
                return Ok(sdk::unchanged());
            }
            self.0
                .command(ctx, command, operation, payload, state)
                .await
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let command = text(params, "key");
            if self.0.provider == Provider::GitLab && tray::is_menu(command) {
                self.activate_tray(ctx, command, &params["data"]).await?;
            }
            Ok(json!(true))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.0.tray_event(ctx, params).await?;
            Ok(json!(true))
        })
    }
}

impl Port {
    fn api<'a>(&'a self, account: &'a Account) -> Api<'a> {
        Api {
            client: &self.client,
            provider: self.provider,
            account,
        }
    }

    async fn command(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        if !matches!(operation, RUN | ACTION | SEARCH | REFRESH) {
            return Ok(sdk::unchanged());
        }
        if operation == RUN {
            *state = json!({
                "prefs": tray::public_preferences(&payload["preferences"]),
                "args": {"scope":text(&payload["argumentValues"],"scope"),
                         "projectId":text(&payload["argumentValues"],"projectId")},
                "query":text(&payload["launchContext"],"query").chars().take(1024).collect::<String>(),
            });
        }
        let _account_lock = self.account_lock.lock().await;
        let previous = (operation == ACTION).then(|| state.clone());
        let result = self.dispatch(ctx, command, operation, payload, state).await;
        Ok(match result {
            Ok(result) => result,
            Err(error) if previous.is_some() => {
                *state = previous.expect("action state");
                ui::toast(sdk::unchanged(), false, self.provider.title(), &error)
            }
            Err(error) => {
                let mut view = View::new(state);
                view.global("Refresh", "refresh", Value::Null);
                view.global("Configure Account", "setup", Value::Null);
                view.detail(self.provider.title(), &ui::markdown(&error), false)
            }
        })
    }

    async fn dispatch(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        let binding = if operation == ACTION {
            state["actions"][text(payload, "actionId")].clone()
        } else {
            Value::Null
        };
        let verb = text(&binding, "verb");
        if operation == ACTION && verb.is_empty() {
            return Ok(sdk::unchanged());
        }
        let mut account: Option<Account> = storage::load(&ctx.paths.data_dir)?;
        let version = self.account_version.load(Ordering::Relaxed);
        if state["accountVersion"]
            .as_u64()
            .is_some_and(|old| old != version)
        {
            reset_account_state(state);
            if operation == ACTION {
                state["accountVersion"] = json!(version);
                return Ok(self.account_view(
                    state,
                    account.as_ref(),
                    "The account changed. Refresh to load it.",
                ));
            }
        }
        state["accountVersion"] = json!(version);
        if operation == RUN && payload["launchContext"]["configure"] == true {
            return Ok(self.setup(state, account.as_ref()));
        }
        match verb {
            "setup" => return Ok(self.setup(state, account.as_ref())),
            "save-account" => {
                let replacement = Account::from_form(self.provider, &payload["formValues"])?;
                self.api(&replacement).verify().await?;
                storage::save(&ctx.paths.data_dir, &Some(&replacement))?;
                account = Some(replacement);
                self.account_changed(state);
                // Complete setup independently of the command's first provider read.
                return Ok(self.account_view(
                    state,
                    account.as_ref(),
                    "Account saved. Continue to the command.",
                ));
            }
            "clear-account" => {
                if confirm(
                    ctx,
                    "Forget the saved token?",
                    "This removes the credential from this Tezbar profile.",
                )
                .await?
                {
                    storage::save(&ctx.paths.data_dir, &Option::<Account>::None)?;
                    self.account_changed(state);
                    return Ok(self.account_view(state, None, "Token removed."));
                }
                return Ok(sdk::unchanged());
            }
            "page" => state["page"] = binding["data"].clone(),
            "refresh" => {
                state["page"] = Value::Null;
                state["form"] = Value::Null;
            }
            _ => {}
        }
        if operation == SEARCH {
            let search = payload["searchText"]
                .as_str()
                .or_else(|| payload["text"].as_str())
                .unwrap_or_default();
            state["query"] = json!(search.trim().chars().take(1024).collect::<String>());
            state["page"] = Value::Null;
        }
        // Jira's optional clipboard browser route also works before account setup.
        if command == "open-from-clipboard"
            && operation == RUN
            && !text(&state["prefs"], "baseUrl").is_empty()
        {
            return jira::open_clipboard(ctx, state).await;
        }
        let Some(account) = account.as_ref() else {
            return Ok(self.account_view(state, None, "Connect your account to run this command."));
        };
        let api = self.api(account);
        let data = &binding["data"];
        let values = &payload["formValues"];
        match self.provider {
            Provider::Jira => jira::command(&api, ctx, command, verb, data, values, state).await,
            Provider::GitLab => {
                gitlab::command(&api, ctx, command, verb, data, values, state).await
            }
        }
    }

    fn account_changed(&self, state: &mut Value) {
        let new = self
            .account_version
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        state["accountVersion"] = json!(new);
        reset_account_state(state);
        self.trays.wake.notify_waiters();
    }

    fn account_view(&self, state: &mut Value, account: Option<&Account>, message: &str) -> Value {
        let mut view = View::new(state);
        view.global("Configure Account", "setup", Value::Null);
        if account.is_some() {
            view.global("Continue to Command", "refresh", Value::Null);
            view.global("Forget Saved Token", "clear-account", Value::Null);
        }
        view.detail(
            &format!("{} Account", self.provider.title()),
            &ui::markdown(message),
            false,
        )
    }

    fn setup(&self, state: &mut Value, account: Option<&Account>) -> Value {
        let site = account
            .map(|a| a.site.as_str())
            .unwrap_or(match self.provider {
                Provider::Jira => "",
                Provider::GitLab => "https://gitlab.com/",
            });
        let instructions = match self.provider {
            Provider::Jira => "Use a scoped Atlassian API token. Get your Cloud ID from your Jira site's /_edge/tenant_info page. Choose scopes for the Jira features you use.",
            Provider::GitLab => "Create a personal access token on your GitLab instance. Use read_api for browsing or api if you need to make changes.",
        };
        let mut fields = vec![
            ui::node("Form.Description", json!({"text":instructions}), vec![]),
            ui::input("site", "HTTPS Site URL", site, true),
        ];
        if self.provider == Provider::Jira {
            fields.push(ui::input(
                "email",
                "Atlassian Account Email",
                account.map(|a| a.email.as_str()).unwrap_or(""),
                true,
            ));
            fields.push(ui::input(
                "cloud",
                "Jira Cloud ID",
                account.map(|a| a.cloud.as_str()).unwrap_or(""),
                true,
            ));
        }
        fields.push(ui::field(
            "token",
            "API Token",
            "",
            "Form.PasswordField",
            true,
        ));
        let mut view = View::new(state);
        if account.is_some() {
            view.global("Forget Saved Token", "clear-account", Value::Null);
        }
        view.form(
            &format!("Configure {}", self.provider.title()),
            fields,
            "Verify and Save",
            "save-account",
        )
    }
}

fn reset_account_state(state: &mut Value) {
    for key in [
        "selected",
        "scope",
        "page",
        "form",
        "filter",
        "actions",
        "createProject",
        "createType",
        "createFields",
        "assignees",
        "choices",
        "subview",
        "picker",
        "previousIssue",
    ] {
        state[key] = Value::Null;
    }
    state["query"] = json!("");
}

fn array<'a>(object: &'a Value, key: &str) -> &'a [Value] {
    object[key]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    object[key].as_str().unwrap_or_default()
}

fn number(object: &Value, key: &str) -> Option<u64> {
    object[key]
        .as_u64()
        .or_else(|| text(object, key).parse().ok())
        .filter(|x| *x > 0)
}

fn required<'a>(values: &'a Value, key: &str, max: usize) -> Result<&'a str, String> {
    let value = text(values, key).trim();
    if value.is_empty() || value.len() > max {
        return Err(format!("Enter a valid {key}."));
    }
    Ok(value)
}

async fn host(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let value = ctx.host(method, params).await?;
    if value == false || value["ok"] == false || value["success"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(value)
}

async fn open(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    host(ctx, "host.shell.open", json!({"target":target})).await?;
    Ok(())
}

async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    host(ctx, "host.clipboard.write", json!({"text":value})).await?;
    Ok(ui::toast(sdk::unchanged(), true, "Copied", ""))
}

async fn confirm(ctx: &ExtensionContext, title: &str, message: &str) -> Result<bool, String> {
    let value = ctx
        .host(
            "host.dialog.confirm",
            json!({"title":title,"message":message,
        "buttons":["Cancel","Confirm"],"defaultId":0,"cancelId":0,"type":"warning"}),
        )
        .await?;
    Ok(value["response"] == 1)
}
