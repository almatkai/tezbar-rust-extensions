use crate::{
    oauth::{Credential, ExchangeError, Google, Pending, Token},
    *,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tezbar_extension_sdk::{BoxFuture, Extension};
use tokio::sync::Mutex;

const COMMANDS: &[&str] = &[
    "default-profile",
    "default-profile-and-refocus",
    "manual-profile",
    "manual-profile-and-refocus",
];

pub struct Meet {
    google: Google,
    pending: Arc<Mutex<Option<Pending>>>,
}

#[derive(Default, Deserialize, Serialize)]
struct AccountStore {
    credential: Option<Credential>,
    #[serde(skip)]
    shared_client: Option<Credential>,
    token_client_id: Option<String>,
    default: Option<Token>,
    profiles: BTreeMap<String, Token>,
}

impl AccountStore {
    fn load(dir: &Path) -> Result<Self, String> {
        let mut accounts: Self = storage::load(dir)?;
        accounts.shared_client = Credential::shared()?;
        let token_client_id = accounts.token_client_id.as_deref().or_else(|| {
            accounts
                .credential
                .as_ref()
                .map(|client| client.client_id.as_str())
        });
        if token_client_id.is_some_and(|id| {
            accounts
                .effective_client()
                .is_none_or(|client| client.client_id != id)
        }) {
            accounts.default = None;
            accounts.profiles.clear();
            accounts.token_client_id = None;
        }
        Ok(accounts)
    }

    fn effective_client(&self) -> Option<&Credential> {
        self.shared_client.as_ref().or(self.credential.as_ref())
    }

    fn token(&mut self, profile: Option<&str>) -> Option<&mut Token> {
        match profile {
            Some(email) => self.profiles.get_mut(email),
            None => self.default.as_mut(),
        }
    }

    fn remove(&mut self, profile: Option<&str>) {
        match profile {
            Some(email) => {
                self.profiles.remove(email);
            }
            None => self.default = None,
        }
    }
}

impl Meet {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            google: Google::new()?,
            pending: Arc::new(Mutex::new(None)),
        })
    }
}

impl Extension for Meet {
    fn id(&self) -> &'static str {
        "com.tezbar.native.google-meet"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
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
            // Serialize state transitions across commands, including token refresh and sign-out.
            let mut pending = self.pending.lock().await;
            if operation == DISPOSE {
                if clear_pending(&mut pending, state) {
                    release_blur(ctx).await;
                }
                return Ok(sdk::unchanged());
            }

            let dir = &ctx.paths.data_dir;
            let mut accounts = AccountStore::load(dir)?;
            let manual = command.starts_with("manual-");
            if operation == RUN {
                *state = json!({"preferences":payload["preferences"]});
                if !manual && accounts.default.is_some() {
                    return self
                        .create(ctx, dir, command, &mut accounts, None, state)
                        .await;
                }
                return Ok(account_view(&accounts, manual, state));
            }
            if operation != ACTION {
                return Ok(sdk::unchanged());
            }
            let id = text(payload, "actionId");
            let reply = match id {
                "account-list" => account_view(&accounts, manual, state),
                "setup" | "save-client" if accounts.shared_client.is_some() => {
                    account_view(&accounts, manual, state)
                }
                "setup" => setup_form(accounts.credential.is_some()),
                "save-client" => {
                    let form = &payload["formValues"];
                    let credential =
                        match Credential::validate(text(form, "clientId"), text(form, "secret")) {
                            Ok(credential) => credential,
                            Err(message) => {
                                return Ok(toast(
                                    setup_form(accounts.credential.is_some()),
                                    false,
                                    "Check your Google Cloud client",
                                    &message,
                                ))
                            }
                        };
                    let unchanged = accounts.credential.as_ref().is_some_and(|old| {
                        old.client_id == credential.client_id && old.secret == credential.secret
                    });
                    if !unchanged {
                        let replacement = AccountStore {
                            credential: Some(credential),
                            shared_client: accounts.shared_client.take(),
                            ..AccountStore::default()
                        };
                        storage::save(dir, &replacement)?;
                        accounts = replacement;
                        if pending.take().is_some() {
                            release_blur(ctx).await;
                        }
                    }
                    toast(
                        account_view(&accounts, manual, state),
                        true,
                        "Cloud client saved",
                        "Choose Sign In to authorize your Google account.",
                    )
                }
                "sign-in-default" | "sign-in-profile" => {
                    let credential = accounts
                        .effective_client()
                        .ok_or("Configure your Google Cloud Desktop OAuth client first.")?;
                    let (url, mut login) = self
                        .google
                        .begin(credential, id == "sign-in-profile")
                        .await?;
                    let login_id = login.id;
                    state["login"] = json!(login_id.to_string());
                    let pending_ref = Arc::downgrade(&self.pending);
                    let release_ctx = ctx.clone();
                    login.blur_timer = Some(tokio::spawn(async move {
                        tokio::time::sleep(oauth::LOGIN_TIMEOUT).await;
                        if let Some(pending_ref) = pending_ref.upgrade() {
                            let current = pending_ref.lock().await;
                            if current.as_ref().is_some_and(|flow| flow.id == login_id) {
                                release_blur(&release_ctx).await;
                            }
                        }
                    }));
                    *pending = Some(login);
                    let launch = async {
                        host(ctx, "host.window.suppressBlur", json!({"suppress":true})).await?;
                        host(ctx, "host.shell.open", json!({"target":url.as_str()})).await
                    }
                    .await;
                    if launch.is_err() {
                        clear_pending(&mut pending, state);
                        release_blur(ctx).await;
                        return Err("Could not open Google sign-in in your browser.".into());
                    }
                    waiting()
                }
                "finish-login" => {
                    let Some(login) = pending.as_mut().filter(|login| owns_login(login, state))
                    else {
                        return Ok(toast(
                            account_view(&accounts, manual, state),
                            false,
                            "Google sign-in ended",
                            "Start sign-in again.",
                        ));
                    };
                    if !login.callback.is_finished() {
                        return Ok(waiting());
                    }
                    let mut login = pending.take().unwrap();
                    state["login"] = Value::Null;
                    release_blur(ctx).await;
                    let code = match (&mut login.callback).await {
                        Ok(Ok(code)) => code,
                        Ok(Err(message)) => {
                            return Ok(toast(
                                account_view(&accounts, manual, state),
                                false,
                                "Google sign-in ended",
                                &message,
                            ))
                        }
                        Err(_) => {
                            return Ok(toast(
                                account_view(&accounts, manual, state),
                                false,
                                "Google sign-in ended",
                                "Start sign-in again.",
                            ))
                        }
                    };
                    let result = async {
                        let credential = accounts
                            .effective_client()
                            .ok_or("Configure your Google Cloud Desktop OAuth client first.")?;
                        let token = self.google.exchange(credential, &login, &code).await?;
                        accounts.token_client_id = Some(credential.client_id.clone());
                        if login.profile {
                            let email = self.google.email(&token.access).await?;
                            if accounts.profiles.len() >= 24
                                && !accounts.profiles.contains_key(&email)
                            {
                                return Err("Sign out of a saved profile before adding another."
                                    .to_string());
                            }
                            accounts.profiles.insert(email, token);
                        } else {
                            accounts.default = Some(token);
                        }
                        storage::save(dir, &accounts)
                    }
                    .await;
                    match result {
                        Ok(()) => toast(
                            account_view(&accounts, manual, state),
                            true,
                            "Signed in",
                            "Choose Create Meet when you are ready.",
                        ),
                        Err(message) => {
                            let stored = AccountStore::load(dir)?;
                            toast(
                                account_view(&stored, manual, state),
                                false,
                                "Google sign-in failed",
                                &message,
                            )
                        }
                    }
                }
                "cancel-login" => {
                    if clear_pending(&mut pending, state) {
                        release_blur(ctx).await;
                    }
                    toast(
                        account_view(&accounts, manual, state),
                        true,
                        "Sign-in canceled",
                        "",
                    )
                }
                "create-default" => {
                    return self
                        .create(ctx, dir, command, &mut accounts, None, state)
                        .await
                }
                "sign-out-default" | "sign-out-all" => {
                    accounts.default = None;
                    if id == "sign-out-all" {
                        accounts.profiles.clear();
                    }
                    if pending.take().is_some() {
                        release_blur(ctx).await;
                    }
                    storage::save(dir, &accounts)?;
                    toast(
                        account_view(&accounts, manual, state),
                        true,
                        "Signed out",
                        "Google Meet credentials for these accounts were removed from this device.",
                    )
                }
                _ => {
                    let (verb, index) = id.split_once(':').ok_or("This action has expired.")?;
                    let (revision, index) = index
                        .split_once(':')
                        .ok_or("This profile action has expired.")?;
                    if text(state, "profileRevision") != revision {
                        return Err("This profile action has expired.".into());
                    }
                    let index = index
                        .parse::<usize>()
                        .map_err(|_| "This profile action has expired.")?;
                    let email = state["profiles"]
                        .get(index)
                        .and_then(Value::as_str)
                        .ok_or("This profile action has expired.")?
                        .to_owned();
                    match verb {
                        "create" => {
                            return self
                                .create(ctx, dir, command, &mut accounts, Some(&email), state)
                                .await
                        }
                        "sign-out" => {
                            accounts.remove(Some(&email));
                            if pending.take().is_some() {
                                release_blur(ctx).await;
                            }
                            storage::save(dir, &accounts)?;
                            toast(
                                account_view(&accounts, manual, state),
                                true,
                                "Signed out",
                                "This Meet profile was removed from this device.",
                            )
                        }
                        _ => return Err("Unknown Google Meet action.".into()),
                    }
                }
            };
            Ok(reply)
        })
    }
}

fn owns_login(login: &Pending, state: &Value) -> bool {
    text(state, "login") == login.id.to_string()
}

async fn release_blur(ctx: &ExtensionContext) {
    // Restore the launcher's normal focus behavior after the browser handoff.
    let _ = host(ctx, "host.window.suppressBlur", json!({"suppress":false})).await;
}

fn clear_pending(pending: &mut Option<Pending>, state: &mut Value) -> bool {
    let owned = pending
        .as_ref()
        .is_some_and(|login| owns_login(login, state));
    if owned {
        *pending = None;
    }
    state["login"] = Value::Null;
    owned
}

fn waiting() -> Value {
    detail("Google Meet Sign-In",
        "Choose your Google account and grant access in your browser. Return here and select Finish Sign-In. Sign-in expires after three minutes.",
        vec![action("finish-login","Finish Sign-In"), action("cancel-login","Cancel Sign-In")])
}

fn setup_form(configured: bool) -> Value {
    let fields = vec![
        node(
            "Form.Description",
            json!({"text":if configured {
                "Replacing the client clears saved Meet sign-ins. In Google Cloud, enable the Google Meet API and use a Desktop app OAuth client."
            } else {
                "In your Google Cloud project, enable the Google Meet API, configure the consent screen, and create a Desktop app OAuth client. If the OAuth app is in Testing, add your Google account as a test user."
            }}),
            vec![],
        ),
        node(
            "Form.TextField",
            json!({"id":"clientId","title":"Desktop OAuth Client ID","value":"","required":true}),
            vec![],
        ),
        node(
            "Form.PasswordField",
            json!({"id":"secret","title":"Desktop Client Secret (if issued)","value":"","required":false}),
            vec![],
        ),
    ];
    sdk::view(
        "Configure Google Meet",
        node("Form", json!({}), fields),
        vec![
            json!({"id":"save-client","title":"Save Cloud Client","kind":"submit-form"}),
            action("account-list", "Back"),
        ],
    )
}

fn account_view(accounts: &AccountStore, manual: bool, state: &mut Value) -> Value {
    if accounts.effective_client().is_none() {
        return detail("Set Up Google Meet",
            "Connect a Google Cloud Desktop OAuth client you own. You can then sign in with a Google account and create a meeting.",
            vec![action("setup","Configure Cloud Client")]);
    }
    let mut actions = Vec::new();
    if accounts.shared_client.is_none() {
        actions.push(action("setup", "Change Cloud Client"));
    }
    let mut rows = Vec::new();
    if manual {
        actions.push(action("sign-in-profile", "Add Google Account"));
        rows.push(row(
            "add",
            "Add Google Account",
            "Choose an account in your browser",
            vec!["sign-in-profile".into()],
        ));
        if accounts.default.is_some() {
            actions.push(action("sign-out-default", "Sign Out of Default Account"));
        } else {
            actions.push(action("sign-in-default", "Connect Default Account"));
        }
        let revision = uuid::Uuid::new_v4().simple().to_string();
        state["profileRevision"] = json!(revision);
        let profiles: Vec<_> = accounts.profiles.keys().cloned().collect();
        for (index, email) in profiles.iter().enumerate() {
            let create = format!("create:{revision}:{index}");
            let sign_out = format!("sign-out:{revision}:{index}");
            actions.push(action(&create, "Create Meet"));
            actions.push(action(&sign_out, "Sign Out of This Account"));
            rows.push(row(
                &format!("profile:{index}"),
                email,
                "",
                vec![create, sign_out],
            ));
        }
        state["profiles"] = json!(profiles);
    } else if accounts.default.is_some() {
        actions.push(action("create-default", "Create Meet"));
        actions.push(action("sign-out-default", "Sign Out of Default Account"));
        rows.push(row(
            "default",
            "Default Account",
            "Ready to create meetings",
            vec!["create-default".into(), "sign-out-default".into()],
        ));
    } else {
        actions.push(action("sign-in-default", "Sign In to Google"));
        rows.push(row(
            "default",
            "Sign In to Google",
            "Connect the account for Create Meet",
            vec!["sign-in-default".into()],
        ));
    }
    if accounts.default.is_some() || !accounts.profiles.is_empty() {
        actions.push(action("sign-out-all", "Sign Out of All Meet Accounts"));
    }
    actions.sort_by_key(|a| a["id"] == "setup");
    sdk::view(
        "Google Meet Accounts",
        node(
            "List",
            json!({"searchBarPlaceholder":"Search accounts"}),
            rows,
        ),
        actions,
    )
}

impl Meet {
    async fn refresh(
        &self,
        dir: &Path,
        accounts: &mut AccountStore,
        profile: Option<&str>,
    ) -> Result<(), ExchangeError> {
        let refresh = accounts
            .token(profile)
            .ok_or(ExchangeError::Reconnect)?
            .refresh
            .clone();
        let credential = accounts
            .effective_client()
            .ok_or(ExchangeError::Reconnect)?;
        match self
            .google
            .refresh(credential, &refresh, profile.is_some())
            .await
        {
            Ok(token) => {
                *accounts.token(profile).unwrap() = token;
                storage::save(dir, accounts).map_err(ExchangeError::Message)
            }
            Err(ExchangeError::Reconnect) => {
                accounts.remove(profile);
                storage::save(dir, accounts).map_err(ExchangeError::Message)?;
                Err(ExchangeError::Reconnect)
            }
            Err(error) => Err(error),
        }
    }

    async fn create(
        &self,
        ctx: &ExtensionContext,
        dir: &Path,
        command: &str,
        accounts: &mut AccountStore,
        profile: Option<&str>,
        state: &mut Value,
    ) -> CoreResult {
        let manual = command.starts_with("manual-");
        let space = async {
            if accounts
                .token(profile)
                .ok_or(ExchangeError::Reconnect)?
                .expires_soon()
            {
                self.refresh(dir, accounts, profile).await?;
            }
            let token = accounts.token(profile).ok_or(ExchangeError::Reconnect)?;
            match self.google.create(&token.access).await {
                Err(ExchangeError::Reconnect) => {
                    // A 401 rejects the original operation, so it is safe to refresh and retry once.
                    self.refresh(dir, accounts, profile).await?;
                    let token = accounts.token(profile).ok_or(ExchangeError::Reconnect)?;
                    let result = self.google.create(&token.access).await;
                    if matches!(result, Err(ExchangeError::Reconnect)) {
                        accounts.remove(profile);
                        storage::save(dir, accounts).map_err(ExchangeError::Message)?;
                    }
                    result
                }
                result => result,
            }
        }
        .await;
        let url = match space {
            Ok(url) => url,
            Err(error) => {
                return Ok(toast(
                    account_view(accounts, manual, state),
                    false,
                    "Could not create Meet",
                    &String::from(error),
                ))
            }
        };
        let copied = host(ctx, "host.clipboard.write", json!({"text":url}))
            .await
            .is_ok();
        if !copied {
            return Ok(detail(
                "Meeting Created",
                &url,
                vec![action("account-list", "Back to Accounts")],
            ));
        }
        let refocus = command.ends_with("-and-refocus");
        let result = if refocus {
            host(ctx, "host.window.visibility", json!({"visible":false})).await
        } else {
            let mut target = url::Url::parse(&url).unwrap();
            if let Some(email) = profile {
                target.query_pairs_mut().append_pair("authuser", email);
            }
            let preference = &state["preferences"]["preferredBrowser"];
            let app = preference["path"]
                .as_str()
                .or_else(|| preference.as_str())
                .filter(|path| Path::new(path).is_absolute());
            match app {
                Some(app) => {
                    host(
                        ctx,
                        "host.shell.openWithApp",
                        json!({"path":target.as_str(),"appPath":app}),
                    )
                    .await
                }
                None => host(ctx, "host.shell.open", json!({"target":target.as_str()})).await,
            }
        };
        let message = match (refocus, result.is_ok()) {
            (true, false) => {
                "Meeting link copied. Tezbar could not return focus to your previous app."
            }
            (false, false) => "Meeting link copied. Tezbar could not open your browser.",
            _ => "Meeting link copied to the clipboard.",
        };
        Ok(toast(
            sdk::no_view(message),
            true,
            "Google Meet Created",
            message,
        ))
    }
}
