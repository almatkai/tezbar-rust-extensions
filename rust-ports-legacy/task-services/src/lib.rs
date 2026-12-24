mod api;
mod asana;
mod clickup;
mod storage;
mod trello;
mod ui;

use api::{web_url, Account, Api};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MORE: &str = "extension:load-more";
const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    Trello,
    Asana,
    ClickUp,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trello => "Trello",
            Self::Asana => "Asana",
            Self::ClickUp => "ClickUp",
        }
    }

    fn setup_url(self) -> &'static str {
        match self {
            Self::Trello => "https://trello.com/power-ups/admin",
            Self::Asana => "https://app.asana.com/0/my-apps",
            Self::ClickUp => "https://app.clickup.com/settings/apps",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    Back,
    Refresh,
    ConnectSubmit,
    Disconnect,
    OpenSetupUrl,
    OpenUrl(String),
    CopyText {
        label: String,
        content: String,
    },

    // Trello actions
    TrelloOpenCard(String),
    TrelloOpenBoardLists(String),
    TrelloOpenListCards {
        list_id: String,
        list_name: String,
    },
    TrelloSelectBoard,
    TrelloToggleClosedBoards,
    TrelloSubmitCreateCard,
    TrelloSelectSourceList,
    TrelloOpenMoveCard {
        card_id: String,
        board_id: String,
        card_name: String,
    },
    TrelloSubmitMoveCard {
        preset_card_id: Option<String>,
    },
    TrelloDeleteCard {
        card_id: String,
        card_name: String,
    },
    TrelloSubmitDeleteCardForm,

    // Asana actions
    AsanaSelectWorkspace,
    AsanaSelectProject,
    AsanaSubmitCreateTask,
    AsanaToggleShowCompleted,
    AsanaOpenCreateTask,
    AsanaOpenTaskDetail(String),
    AsanaToggleComplete {
        task_id: String,
        completed: bool,
    },
    AsanaDeleteTask {
        task_id: String,
        task_name: String,
    },
    AsanaOpenRenameForm {
        task_id: String,
        current_name: String,
    },
    AsanaSubmitRename(String),
    AsanaOpenAssigneeForm {
        task_id: String,
    },
    AsanaSubmitAssignee(String),
    AsanaOpenDueDateForm {
        task_id: String,
        current_due: String,
    },
    AsanaSubmitDueDate(String),
    AsanaOpenProjectForm {
        task_id: String,
    },
    AsanaSubmitAddProject(String),
    AsanaOpenSectionForm {
        task_id: String,
        project_id: String,
    },
    AsanaSubmitSection(String),
    AsanaOpenTagForm {
        task_id: String,
    },
    AsanaSubmitAddTag(String),
    AsanaOpenSubtaskForm {
        parent_id: String,
    },
    AsanaSubmitSubtask(String),

    // ClickUp actions
    ClickUpOpenSpaces {
        team_id: String,
        team_name: String,
    },
    ClickUpOpenFoldersAndLists {
        space_id: String,
        space_name: String,
    },
    ClickUpOpenFolderLists {
        folder_id: String,
        folder_name: String,
    },
    ClickUpOpenListTasks {
        list_id: String,
        list_name: String,
    },
    ClickUpOpenTaskDetail {
        task_id: String,
        list_id: String,
    },
    ClickUpOpenCreateTaskForm {
        list_id: String,
        list_name: String,
    },
    ClickUpSubmitCreateTask {
        list_id: String,
    },
    ClickUpOpenEditTaskForm {
        task_id: String,
        list_id: String,
    },
    ClickUpSubmitEditTask {
        task_id: String,
        list_id: String,
    },
    ClickUpOpenStatusForm {
        task_id: String,
        list_id: String,
        current_status: String,
    },
    ClickUpSubmitStatus {
        task_id: String,
        list_id: String,
    },
    ClickUpSetDefaultList {
        list_id: String,
        list_name: String,
    },
    ClickUpOpenChooseDefaultList,
    ClickUpOpenDocs {
        team_id: String,
        team_name: String,
    },
    ClickUpOpenDocPages {
        team_id: String,
        doc_id: String,
        doc_name: String,
    },
    ClickUpOpenPageDetail {
        title: String,
        content: String,
        url: Option<String>,
        page_id: String,
    },
    ClickUpMyTasksSelectScope,
    ClickUpMyTasksToggleDueOnly,
}

impl Action {
    fn mutation_recovery(&self) -> Option<Recovery> {
        match self {
            Self::ConnectSubmit
            | Self::Disconnect
            | Self::TrelloDeleteCard { .. }
            | Self::AsanaDeleteTask { .. }
            | Self::ClickUpSetDefaultList { .. } => Some(Recovery::Reopen),
            Self::TrelloSubmitCreateCard
            | Self::TrelloSubmitMoveCard { .. }
            | Self::TrelloSubmitDeleteCardForm
            | Self::AsanaSubmitCreateTask
            | Self::AsanaToggleComplete { .. }
            | Self::AsanaSubmitRename(_)
            | Self::AsanaSubmitAssignee(_)
            | Self::AsanaSubmitDueDate(_)
            | Self::AsanaSubmitAddProject(_)
            | Self::AsanaSubmitSection(_)
            | Self::AsanaSubmitAddTag(_)
            | Self::ClickUpSubmitCreateTask { .. }
            | Self::ClickUpSubmitEditTask { .. }
            | Self::ClickUpSubmitStatus { .. } => Some(Recovery::Current),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Recovery {
    Current,
    Reopen,
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not generate an account or session identifier.")?;
    Ok(bytes)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) enum Screen {
    #[default]
    Connect,
    Trello(trello::TrelloScreen),
    Asana(asana::AsanaScreen),
    ClickUp(clickup::ClickUpScreen),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct SessionState {
    pub command: String,
    pub preferences: Value,
    pub generation: u64,
    pub revision: u64,
    pub account_binding: Option<[u8; 16]>,
    pub recovery: Option<Recovery>,
    pub query: String,
    pub screen: Screen,
    pub history: Vec<Screen>,
    pub bindings: Vec<Action>,
}

impl SessionState {
    pub fn push(&mut self, next: Screen) {
        if self.history.len() >= 16 {
            self.history.remove(0);
        }
        let current = std::mem::replace(&mut self.screen, next);
        self.history.push(current);
        self.query.clear();
    }

    pub fn pop(&mut self) -> bool {
        if let Some(prev) = self.history.pop() {
            self.screen = prev;
            self.query.clear();
            true
        } else {
            false
        }
    }
}

pub fn id(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 128
        && segment != "."
        && segment != ".."
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn item_id(value: &Value, key: &str) -> Option<String> {
    let raw = match value.get(key)? {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    id(&raw).then_some(raw)
}

pub fn validate_date(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let date_part = trimmed.split('T').next().unwrap_or(trimmed);
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("Enter a valid date as YYYY-MM-DD.".into());
    };
    if [y, m, d]
        .into_iter()
        .zip([4, 2, 2])
        .any(|(part, len)| part.len() != len || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err("Enter a valid date as YYYY-MM-DD.".into());
    }
    let year: i32 = y
        .parse()
        .map_err(|_| "Enter a valid date as YYYY-MM-DD.".to_string())?;
    let month: u32 = m
        .parse()
        .map_err(|_| "Enter a valid date as YYYY-MM-DD.".to_string())?;
    let day: u32 = d
        .parse()
        .map_err(|_| "Enter a valid date as YYYY-MM-DD.".to_string())?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if !(1900..=2100).contains(&year) || !(1..=days).contains(&day) {
        return Err("Enter a valid calendar date.".into());
    }
    Ok(Some(format!("{year:04}-{month:02}-{day:02}")))
}

pub fn date_to_unix_ms(raw: &str) -> Result<Option<i64>, String> {
    let Some(date) = validate_date(raw)? else {
        return Ok(None);
    };
    let mut parts = date.split('-');
    let y: i64 = parts.next().unwrap().parse().unwrap();
    let m: i64 = parts.next().unwrap().parse().unwrap();
    let d: i64 = parts.next().unwrap().parse().unwrap();
    // Howard Hinnant civil-from-days inverse for UTC midnight.
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok(Some(days * 86_400_000))
}

pub(crate) fn load_account(
    ctx: &ExtensionContext,
    provider: Provider,
) -> Result<Option<Account>, String> {
    let stored: Option<Account> = storage::load(&ctx.paths.data_dir)?;
    Ok(stored.filter(|acc| acc.provider() == provider))
}

pub(crate) fn save_account(ctx: &ExtensionContext, account: &Account) -> Result<(), String> {
    storage::save(&ctx.paths.data_dir, &Some(account))
}

pub(crate) async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    detail: &str,
    confirm_label: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": title,
                "detail": detail,
                "type": "warning",
                "buttons": ["Cancel", confirm_label]
            }),
        )
        .await?;
    Ok(reply["response"].as_i64() == Some(1) || reply["confirmed"].as_bool() == Some(true))
}

pub(crate) fn open_copy_actions(
    provider: Provider,
    url: &str,
    open_label: &str,
    copy_label: &str,
    copy_text_label: &str,
) -> Vec<(String, Action)> {
    let mut actions = Vec::new();
    if let Some(safe) = web_url(provider, url) {
        actions.push((open_label.to_owned(), Action::OpenUrl(safe.clone())));
        actions.push((
            copy_label.to_owned(),
            Action::CopyText {
                label: copy_text_label.to_owned(),
                content: safe,
            },
        ));
    }
    actions
}

pub(crate) fn checked_host_reply(reply: Value) -> Result<(), String> {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action.".into());
    }
    Ok(())
}

pub(crate) fn render_connect_view(provider: Provider, session: &mut SessionState) -> Value {
    let mut view = ui::View::new(session, false);
    let setup_label = match provider {
        Provider::Trello => "Open Trello Power-Ups Admin",
        Provider::Asana => "Open Asana Developer Console",
        Provider::ClickUp => "Open ClickUp App Settings",
    };
    view.global(setup_label, Action::OpenSetupUrl);
    let mut fields = vec![ui::description(&format!(
        "Connect your own {} account. Credentials are encrypted with Windows DPAPI for your user.",
        provider.label()
    ))];
    if provider == Provider::Trello {
        fields.push(ui::field_with(
            "key",
            "Trello API Key",
            "Form.PasswordField",
            "Enter your Trello API key",
            true,
            None,
        ));
    }
    fields.push(ui::field_with(
        "token",
        if provider == Provider::Trello {
            "Trello Personal Token"
        } else {
            "Personal API Token"
        },
        "Form.PasswordField",
        "Enter your personal token",
        true,
        None,
    ));
    let title = format!("Connect {}", provider.label());
    let (rendered, bindings) =
        view.form_with_bindings(&title, fields, "Connect Account", Action::ConnectSubmit);
    session.bindings = bindings;
    rendered
}

fn render_recovery(session: &mut SessionState, message: &str) -> Value {
    let mut view = ui::View::new(session, false);
    view.global("Refresh", Action::Refresh);
    let (rendered, bindings) =
        view.detail_markdown_bindings("Refresh Required", &ui::markdown(message));
    session.bindings = bindings;
    rendered
}

pub(crate) fn acknowledge(
    session: &mut SessionState,
    view: CoreResult,
    recovery: Recovery,
    title: &str,
    message: &str,
) -> Value {
    match view {
        Ok(view) => ui::with_toast(view, title, message, true),
        Err(_) => {
            session.recovery = Some(recovery);
            let note = "The change was saved. Refresh to load the latest view.";
            let view = render_recovery(session, note);
            ui::with_toast(view, title, note, true)
        }
    }
}

pub(crate) struct Adapter {
    provider: Provider,
    client: reqwest::Client,
    // The SDK stages JSON state and rolls it back on cancellation. A write may
    // already have reached the provider, so its callback fence lives here.
    consumed: Mutex<BTreeMap<u64, (u64, Recovery)>>,
    mutations: tokio::sync::Mutex<()>,
}

impl Adapter {
    pub fn new(provider: Provider) -> Result<Self, String> {
        Ok(Self {
            provider,
            client: api::client()?,
            consumed: Mutex::default(),
            mutations: tokio::sync::Mutex::new(()),
        })
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.provider {
            Provider::Trello => "com.tezbar.native.trello",
            Provider::Asana => "com.tezbar.native.asana",
            Provider::ClickUp => "com.tezbar.native.manage-clickup-tasks",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.provider {
            Provider::Trello => &[
                "searchTodos",
                "searchBoards",
                "createTodo",
                "index",
                "listCards",
                "moveCard",
                "deleteCard",
            ],
            Provider::Asana => &["create-task", "my-tasks"],
            Provider::ClickUp => &[
                "explore",
                "capture",
                "view-default-list",
                "explore-docs",
                "my-tasks",
                "lists",
            ],
        }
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
            if operation == DISPOSE {
                if let Some(generation) = state["generation"].as_u64() {
                    self.consumed.lock().unwrap().remove(&generation);
                }
                return Ok(sdk::unchanged());
            }
            let mut session: SessionState = if operation == RUN {
                SessionState {
                    command: command.to_owned(),
                    preferences: payload["preferences"].clone(),
                    generation: u64::from_ne_bytes(random_bytes()?),
                    ..SessionState::default()
                }
            } else {
                serde_json::from_value(state.clone())
                    .map_err(|_| "Session state is corrupted.".to_string())?
            };

            let result = self.dispatch(ctx, operation, payload, &mut session).await?;
            *state = serde_json::to_value(&session)
                .map_err(|_| "Could not store session state.".to_string())?;
            Ok(result)
        })
    }
}

impl Adapter {
    async fn dispatch(
        &self,
        ctx: &ExtensionContext,
        operation: &str,
        payload: &Value,
        session: &mut SessionState,
    ) -> CoreResult {
        let fence = {
            let mut consumed = self.consumed.lock().unwrap();
            match consumed.get(&session.generation).copied() {
                Some((revision, recovery)) if session.revision <= revision => Some(recovery),
                Some(_) => {
                    consumed.remove(&session.generation);
                    None
                }
                None => None,
            }
        };
        if let Some(recovery) = fence {
            if operation == ACTION {
                return Err("Action is no longer available. Refresh to continue.".into());
            }
            session.recovery = Some(recovery);
        }

        let action = if operation == ACTION {
            Some(resolve_action(session, text(payload, "actionId"))?)
        } else {
            None
        };
        let mutation = action.as_ref().and_then(Action::mutation_recovery);
        let _guard = match mutation {
            Some(_) => Some(self.mutations.lock().await),
            None => None,
        };
        let account = load_account(ctx, self.provider)?;
        let binding = account.as_ref().map(|a| a.binding);
        if operation == RUN {
            return self.open_command(account.as_ref(), session).await;
        }
        if session.account_binding != binding {
            let opened = self.open_command(account.as_ref(), session).await;
            let message = "The active account changed. Choose the action again.";
            let view = opened.unwrap_or_else(|_| {
                session.recovery = Some(Recovery::Reopen);
                render_recovery(session, "Refresh to load the current account.")
            });
            return Ok(ui::with_toast(view, "Account Changed", message, false));
        }

        if let Some(recovery) = session.recovery {
            let updated = match recovery {
                Recovery::Current => self.refresh(account.as_ref(), session).await,
                Recovery::Reopen => self.open_command(account.as_ref(), session).await,
            };
            return Ok(match updated {
                Ok(view) => {
                    session.recovery = None;
                    view
                }
                Err(error) => {
                    session.recovery = Some(recovery);
                    let view = render_recovery(session, "Refresh to load the latest view.");
                    ui::with_toast(view, "Refresh Failed", &error, false)
                }
            });
        }

        match operation {
            SEARCH => {
                let query = text(payload, "searchText");
                if query.len() > 512 {
                    return Err("Search text exceeds 512 bytes.".into());
                }
                session.query = query.to_owned();
                match account.as_ref() {
                    Some(account) if self.provider == Provider::Trello => {
                        trello::search(
                            &Api {
                                client: &self.client,
                                account,
                            },
                            session,
                        )
                        .await
                    }
                    _ => Ok(self.render_cached(session)),
                }
            }
            REFRESH | MORE => self.refresh(account.as_ref(), session).await,
            ACTION => {
                let action = action.unwrap();
                if let Some(recovery) = mutation {
                    // Invalidate every binding from this view before dispatch.
                    self.consumed
                        .lock()
                        .unwrap()
                        .insert(session.generation, (session.revision, recovery));
                    let revision = session.revision;
                    session.bindings.clear();
                    let result = self
                        .on_action(ctx, session, account, action, &payload["formValues"])
                        .await;
                    return Ok(match result {
                        Ok(view) if session.revision > revision => view,
                        Ok(mut reply) => {
                            let mut view = self.render_cached(session);
                            if let Some(effects) = reply.get_mut("effects") {
                                view["effects"] = effects.take();
                            }
                            view
                        }
                        Err(error) => {
                            let view = self.render_cached(session);
                            ui::with_toast(view, "Action Failed", &error, false)
                        }
                    });
                }
                self.on_action(ctx, session, account, action, &payload["formValues"])
                    .await
            }
            _ => Err("Unsupported operation.".into()),
        }
    }

    fn render_cached(&self, session: &mut SessionState) -> Value {
        match session.screen {
            Screen::Connect => render_connect_view(self.provider, session),
            Screen::Trello(_) => trello::render(session),
            Screen::Asana(_) => asana::render(session),
            Screen::ClickUp(_) => clickup::render(session),
        }
    }

    async fn open_command(
        &self,
        account: Option<&Account>,
        session: &mut SessionState,
    ) -> CoreResult {
        session.account_binding = account.map(|a| a.binding);
        session.recovery = None;
        session.screen = Screen::Connect;
        session.history.clear();
        session.query.clear();
        let Some(account) = account else {
            return Ok(render_connect_view(self.provider, session));
        };
        let api = Api {
            client: &self.client,
            account,
        };
        match self.provider {
            Provider::Trello => trello::open(&api, session).await,
            Provider::Asana => asana::open(&api, session).await,
            Provider::ClickUp => clickup::open(&api, session).await,
        }
    }

    async fn refresh(&self, account: Option<&Account>, session: &mut SessionState) -> CoreResult {
        let Some(account) = account else {
            return self.open_command(None, session).await;
        };
        let api = Api {
            client: &self.client,
            account,
        };
        match self.provider {
            Provider::Trello => trello::refresh(&api, session).await,
            Provider::Asana => asana::refresh(&api, session).await,
            Provider::ClickUp => clickup::refresh(&api, session).await,
        }
    }

    async fn on_action(
        &self,
        ctx: &ExtensionContext,
        session: &mut SessionState,
        account: Option<Account>,
        action: Action,
        values: &Value,
    ) -> CoreResult {
        match action {
            Action::OpenSetupUrl => {
                checked_host_reply(sdk::open(ctx, self.provider.setup_url()).await?)?;
                return Ok(sdk::unchanged());
            }
            Action::OpenUrl(url) => {
                let safe = web_url(self.provider, &url)
                    .ok_or_else(|| "Blocked an unsafe provider URL.".to_string())?;
                checked_host_reply(sdk::open(ctx, &safe).await?)?;
                return Ok(sdk::unchanged());
            }
            Action::CopyText { label, content } => {
                checked_host_reply(sdk::copy(ctx, &content).await?)?;
                return Ok(ui::toast("Copied", &label, true));
            }
            Action::ConnectSubmit => {
                let account = Account::new(self.provider, values)?;
                let api = Api {
                    client: &self.client,
                    account: &account,
                };
                let _user_id = api.user().await?;
                save_account(ctx, &account)?;
                let view = self.open_command(Some(&account), session).await;
                return Ok(acknowledge(
                    session,
                    view,
                    Recovery::Reopen,
                    &format!("{} Connected", self.provider.label()),
                    "Credentials encrypted and saved.",
                ));
            }
            Action::Disconnect => {
                let confirmed = confirm(
                    ctx,
                    &format!("Disconnect {}?", self.provider.label()),
                    "Remove the saved API credentials from this device?",
                    "Disconnect",
                )
                .await?;
                if !confirmed {
                    return Ok(sdk::unchanged());
                }
                storage::clear(&ctx.paths.data_dir)?;
                let view = self.open_command(None, session).await?;
                return Ok(ui::with_toast(
                    view,
                    "Disconnected",
                    "Saved credentials were removed.",
                    true,
                ));
            }
            Action::Refresh => {
                return self.refresh(account.as_ref(), session).await;
            }
            Action::Back => {
                if !session.pop() {
                    return Ok(sdk::unchanged());
                }
                return self.refresh(account.as_ref(), session).await;
            }
            _ => {}
        }

        let Some(mut account) = account else {
            return Ok(render_connect_view(self.provider, session));
        };
        let api = Api {
            client: &self.client,
            account: &account,
        };
        match self.provider {
            Provider::Trello => trello::handle_action(ctx, &api, session, action, values).await,
            Provider::Asana => asana::handle_action(ctx, &api, session, action, values).await,
            Provider::ClickUp => {
                clickup::handle_action(ctx, &self.client, &mut account, session, action, values)
                    .await
            }
        }
    }
}

fn resolve_action(session: &SessionState, action_id: &str) -> Result<Action, String> {
    let mut parts = action_id.split(':');
    let (Some(generation), Some(rev), Some(idx), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("Action is no longer available.".into());
    };
    let Ok(rev) = rev.parse::<u64>() else {
        return Err("Action is no longer available.".into());
    };
    let Ok(idx) = idx.parse::<usize>() else {
        return Err("Action is no longer available.".into());
    };
    if generation.parse::<u64>() != Ok(session.generation) || rev != session.revision {
        return Err("Action is no longer available.".into());
    }
    session
        .bindings
        .get(idx)
        .cloned()
        .ok_or_else(|| "Action is no longer available.".into())
}

pub fn filter_matches(query: &str, fields: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    let haystack = fields.join(" ").to_lowercase();
    words.iter().all(|w| haystack.contains(w))
}

pub async fn run(provider: Provider) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter::new(provider)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_rejects_traversal() {
        assert!(id("1.0"));
        assert!(id("abc123_def-456"));
        assert!(!id(""));
        assert!(!id("."));
        assert!(!id(".."));
        assert!(!id("a..b"));
        assert!(!id("a/b"));
        assert!(!id("a?b=1"));
        assert!(!id(&"x".repeat(129)));
    }

    #[test]
    fn validates_dates_and_unix_ms() {
        assert_eq!(validate_date("").unwrap(), None);
        assert_eq!(
            validate_date("2026-12-06").unwrap(),
            Some("2026-12-06".into())
        );
        assert_eq!(
            validate_date("2026-12-06T14:30:00Z").unwrap(),
            Some("2026-12-06".into())
        );
        assert!(validate_date("2026-13-01").is_err());
        assert!(validate_date("not-a-date").is_err());
        assert!(validate_date("2026-02-29").is_err());
        assert!(date_to_unix_ms("2024-02-31").is_err());
        assert!(validate_date("2026-04-31").is_err());
        assert!(validate_date("1900-02-29").is_err());
        assert!(validate_date("2100-02-29").is_err());
        assert_eq!(
            validate_date("2000-02-29").unwrap().as_deref(),
            Some("2000-02-29")
        );
        assert_eq!(
            date_to_unix_ms("2024-02-29").unwrap(),
            Some(1_709_164_800_000)
        );
        assert_eq!(date_to_unix_ms("1970-01-01").unwrap(), Some(0));
        assert_eq!(date_to_unix_ms("1970-01-02").unwrap(), Some(86_400_000));
    }

    #[test]
    fn parses_string_and_numeric_item_ids() {
        let v = json!({"id": 123456, "gid": "987654", "bad": "../etc"});
        assert_eq!(item_id(&v, "id"), Some("123456".into()));
        assert_eq!(item_id(&v, "gid"), Some("987654".into()));
        assert_eq!(item_id(&v, "bad"), None);
    }

    #[test]
    fn browser_links_checked_for_all_providers() {
        assert!(web_url(Provider::Asana, "https://app.asana.com/0/1/2").is_some());
        assert!(web_url(Provider::Asana, "https://evil.asana.com/0/1/2").is_none());
        assert!(web_url(Provider::ClickUp, "https://app.clickup.com/t/abc123").is_some());
        assert!(web_url(Provider::ClickUp, "http://app.clickup.com/t/abc123").is_none());
    }

    #[test]
    fn account_redacts_secrets_and_validates_inputs() {
        let acc = Account::new(
            Provider::Trello,
            &json!({"key": "user_key_123", "token": "user_tok_456"}),
        )
        .unwrap();
        assert_eq!(acc.provider(), Provider::Trello);
        assert!(Account::new(Provider::Trello, &json!({"key": "", "token": "tok"})).is_err());
        assert!(Account::new(Provider::Asana, &json!({"token": "bad\"tok"})).is_err());
        assert!(Account::new(Provider::ClickUp, &json!({"token": "pk_valid_123"})).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_storage_round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let loaded: Option<Account> = storage::load(dir.path()).unwrap();
        assert!(loaded.is_none());
        let acc = Account::new(Provider::ClickUp, &json!({"token": "pk_test_123"})).unwrap();
        storage::save(dir.path(), &Some(&acc)).unwrap();
        let raw = std::fs::read(dir.path().join("task-services-account.dpapi")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("pk_test_123"));
        let restored: Option<Account> = storage::load(dir.path()).unwrap();
        assert_eq!(restored.unwrap().provider(), Provider::ClickUp);
        storage::clear(dir.path()).unwrap();
        let after_clear: Option<Account> = storage::load(dir.path()).unwrap();
        assert!(after_clear.is_none());
    }
}
