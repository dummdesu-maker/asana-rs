//! The core engine: command handling, optimistic mutations and delta sync.
//!
//! Runs on a dedicated Tokio runtime thread. The UI never touches this state
//! directly; it sends [`CoreCommand`]s and receives [`CoreEvent`]s.

use std::sync::Arc;
use std::time::{Duration, Instant};

use asana_api::{ApiError, AsanaClient, ContainerKind, DueField, NewTask, TaskPatch};
use chrono::Utc;

use crate::auth::TokenStore;
use crate::db::Db;
use crate::optimistic::{EchoRegistry, InverseOp, OptimisticQueue};
use crate::protocol::{
    AccountSummary, CoreCommand, CoreEvent, CustomFieldDefinition, DueUpdate, FieldOption,
    FieldValue, ProjectSections, ProjectSummary, SearchTaskEntry, SectionSummary, TaskListItem,
    ToastLevel, UserSummary, ViewId, ViewMode,
};
use crate::sync::{DEFAULT_TOKEN_TTL, classify, needs_full_refresh, token_is_stale};

struct PhaseTimer {
    phase: &'static str,
    started: Instant,
}

impl PhaseTimer {
    fn new(phase: &'static str) -> Self {
        Self {
            phase,
            started: Instant::now(),
        }
    }
}

impl Drop for PhaseTimer {
    fn drop(&mut self) {
        tracing::debug!(
            phase = self.phase,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "core phase"
        );
    }
}

/// Configuration for a core engine instance.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Where the cache lives.
    pub db_path: std::path::PathBuf,
    /// Asana API base URL (overridable for tests).
    pub base_url: String,
    /// Poll cadence for delta sync.
    pub poll_interval: Duration,
    /// Sync-token lifetime before a proactive full recrawl.
    pub token_ttl: Duration,
}

impl EngineConfig {
    /// Production defaults.
    pub fn new(db_path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
            base_url: asana_api::BASE_URL.to_string(),
            poll_interval: crate::sync::DEFAULT_POLL_INTERVAL,
            token_ttl: DEFAULT_TOKEN_TTL,
        }
    }
}

/// Errors that terminate a core operation.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error(transparent)]
    Auth(#[from] crate::auth::AuthError),
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error("no personal access token is configured")]
    MissingPat,
}

/// The currently selected container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Container {
    /// A project, with sections.
    Project { gid: String },
    /// A user task list ("My Tasks"), without sections.
    UserTaskList { gid: String },
}

impl Container {
    fn gid(&self) -> &str {
        match self {
            Container::Project { gid } | Container::UserTaskList { gid } => gid,
        }
    }

    /// The Asana container kind, used when deciding whether sections apply.
    pub fn kind(&self) -> ContainerKind {
        match self {
            Container::Project { .. } => ContainerKind::Project,
            Container::UserTaskList { .. } => ContainerKind::UserTaskList,
        }
    }

    /// The engine's current container gid, if any.
    pub fn container_gid(&self) -> &str {
        self.gid()
    }
}

/// Settings key for a workspace's custom-field definitions.
fn custom_fields_key(workspace_gid: &str) -> String {
    format!("custom_fields:{workspace_gid}")
}

/// Maps an API definition onto the payload the shell edits with.
fn field_definition(
    definition: &asana_api::CustomFieldDefinition,
) -> Option<CustomFieldDefinition> {
    let name = definition.name.clone()?;
    let options: Vec<FieldOption> = definition
        .enum_options
        .iter()
        .filter_map(|option| {
            Some(FieldOption {
                gid: option.gid.clone(),
                name: option.name.clone()?,
                color: option.color.clone(),
            })
        })
        .collect();
    Some(CustomFieldDefinition {
        gid: definition.gid.clone(),
        name,
        kind: definition.field_type.clone(),
        options,
        projects: Vec::new(),
    })
}

/// The JSON value to send for a field of this kind, or None when the input is
/// not valid for it.
fn field_wire_value(kind: &str, values: &[String]) -> Option<serde_json::Value> {
    let first = values.first()?.trim().to_string();
    match kind {
        "enum" => Some(serde_json::Value::String(first)),
        "multi_enum" => Some(serde_json::Value::Array(
            values
                .iter()
                .map(|value| serde_json::Value::String(value.clone()))
                .collect(),
        )),
        "number" => {
            let number: f64 = first.parse().ok()?;
            serde_json::Number::from_f64(number).map(serde_json::Value::Number)
        }
        _ => Some(serde_json::Value::String(first)),
    }
}

/// What the chip shows for a value of this kind, and the colour to tint it.
fn field_display_value(
    definition: &CustomFieldDefinition,
    kind: &str,
    values: &[String],
) -> (String, Option<String>) {
    if kind == "enum" || kind == "multi_enum" {
        let options: Vec<&FieldOption> = values
            .iter()
            .filter_map(|value| {
                definition
                    .options
                    .iter()
                    .find(|option| &option.gid == value)
            })
            .collect();
        if !options.is_empty() {
            return (
                options
                    .iter()
                    .map(|option| option.name.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
                options.first().and_then(|option| option.color.clone()),
            );
        }
    }
    (values.join(", "), None)
}

/// Key used to remember the resolved My Tasks gid for a workspace.
fn utl_setting_key(workspace_gid: &str) -> String {
    format!("user_task_list:{workspace_gid}")
}

/// The engine itself.
pub struct Engine {
    config: EngineConfig,
    db: Db,
    store: Arc<dyn TokenStore>,
    events: async_channel::Sender<CoreEvent>,
    client: Option<AsanaClient>,
    container: Option<Container>,
    workspace_gid: Option<String>,
    me: Option<UserSummary>,
    view_id: ViewId,
    focused: bool,
    queue: OptimisticQueue,
    echo: EchoRegistry,
    last_synced_at: Option<i64>,
    /// Task whose drawer the UI has open, so mutations can carry a fresh
    /// `TaskDetail` back instead of leaving the drawer on stale values.
    selected_task: Option<String>,
    /// Set when Asana refuses the Inbox because the token lacks
    /// notifications:read, so the poll stops retrying and toasting every tick.
    inbox_blocked: bool,
    /// The last Inbox load failure, shown in the pane next to the cached rows.
    inbox_error: Option<String>,
    /// The workspace's custom fields, so a chip can be edited into an option.
    custom_fields: Vec<CustomFieldDefinition>,
    /// Saved accounts and the current one, for the settings switcher.
    accounts: Vec<AccountSummary>,
    current_account: Option<String>,
}

impl Engine {
    /// Builds an engine over an already-open database.
    pub fn new(
        config: EngineConfig,
        db: Db,
        store: Arc<dyn TokenStore>,
        events: async_channel::Sender<CoreEvent>,
    ) -> Self {
        Self {
            config,
            db,
            store,
            events,
            client: None,
            container: None,
            workspace_gid: None,
            me: None,
            view_id: 0,
            focused: true,
            queue: OptimisticQueue::new(),
            echo: EchoRegistry::new(),
            last_synced_at: None,
            selected_task: None,
            inbox_blocked: false,
            inbox_error: None,
            custom_fields: Vec::new(),
            accounts: Vec::new(),
            current_account: None,
        }
    }

    /// Read-only access to the cache (used by tests and diagnostics).
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Mutable access to the cache (test seeding only).
    #[doc(hidden)]
    pub fn db_mut(&mut self) -> &mut Db {
        &mut self.db
    }

    /// The currently selected container, if any.
    pub fn container(&self) -> Option<&Container> {
        self.container.as_ref()
    }

    // ------------------------------------------------------------- plumbing

    fn emit(&self, event: CoreEvent) {
        let kind = event.kind();
        tracing::debug!(event = kind, "core event");
        let Err(err) = self.events.try_send(event) else {
            return;
        };
        // This runs on the core thread, which must not block or the poll stops,
        // so a full channel means the event is lost. Say so loudly: the UI is
        // then starving and that is worth seeing in the log.
        if err.is_full() {
            tracing::warn!(event = kind, "event channel is full; dropping an event");
        } else {
            tracing::debug!(event = kind, "event channel closed; dropping an event");
        }
    }

    fn toast(&self, level: ToastLevel, message: impl Into<String>) {
        self.emit(CoreEvent::Toast {
            level,
            message: message.into(),
        });
    }

    async fn client(&mut self) -> Result<AsanaClient, CoreError> {
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        let pat = self
            .store
            .get_pat()?
            .filter(|token| !token.is_empty())
            .ok_or(CoreError::MissingPat)?;
        let client = AsanaClient::with_base_url(pat.expose(), &self.config.base_url)?;
        self.client = Some(client.clone());
        Ok(client)
    }

    /// Whether a poll may run now: never polled, or the interval has elapsed.
    fn poll_is_due(&self) -> bool {
        match self.last_synced_at {
            None => true,
            Some(last) => {
                let elapsed = Utc::now().timestamp() - last;
                elapsed >= self.config.poll_interval.as_secs() as i64
            }
        }
    }

    fn view_mode(&self) -> ViewMode {
        match self.db.setting("view_mode").ok().flatten().as_deref() {
            Some("board") => ViewMode::Board,
            _ => ViewMode::List,
        }
    }

    fn current_tasks(&self) -> Vec<TaskListItem> {
        self.container
            .as_ref()
            .and_then(|container| self.db.task_list(container.gid()).ok())
            .unwrap_or_default()
    }

    fn current_sections(&self) -> Vec<SectionSummary> {
        self.container
            .as_ref()
            .and_then(|container| self.db.sections(container.gid()).ok())
            .unwrap_or_default()
    }

    fn search_entries(&self) -> Vec<SearchTaskEntry> {
        self.workspace_gid
            .as_ref()
            .and_then(|workspace| self.db.search_entries(workspace).ok())
            .unwrap_or_default()
    }

    /// A background load failed. Surface it, but never treat it as a sign-out:
    /// only an explicit auth check may clear the stored token. A transient 401
    /// from a refresh must not throw the user back to the PAT screen.
    fn note_load_error(&mut self, error: &ApiError, context: &str) {
        tracing::warn!(%error, context, "background load failed");
        self.toast(ToastLevel::Error, format!("{context}: {error}"));
    }

    fn handle_api_error(&mut self, error: &ApiError, context: &str) {
        tracing::warn!(%error, context, "asana request failed");
        if error.clears_credentials() {
            let _ = self.store.clear_pat();
            self.client = None;
            self.emit(CoreEvent::AuthRequired {
                reason: Some("Asana rejected the stored personal access token".to_string()),
            });
        } else {
            self.toast(ToastLevel::Error, format!("{context}: {error}"));
        }
    }

    // -------------------------------------------------------------- commands

    /// Handles one command.
    pub async fn handle(&mut self, command: CoreCommand) {
        tracing::debug!(command = command.kind(), "core command");
        match command {
            CoreCommand::Init => self.bootstrap().await,
            CoreCommand::SavePat(token) => {
                if let Err(err) = self.store.set_pat(&token) {
                    self.toast(
                        ToastLevel::Error,
                        format!("could not store the token: {err}"),
                    );
                    return;
                }
                self.client = None;
                // A fresh token may carry the scopes the previous one lacked.
                self.inbox_blocked = false;
                self.inbox_error = None;
                self.bootstrap().await;
            }
            CoreCommand::SelectWorkspace { workspace_gid } => {
                let _ = self.db.set_setting("last_workspace_gid", &workspace_gid);
                self.workspace_gid = Some(workspace_gid.clone());
                self.emit(CoreEvent::WorkspaceDataUpdated {
                    workspace_gid: workspace_gid.clone(),
                    projects: self.db.projects(&workspace_gid).unwrap_or_default(),
                    users: self.db.users(&workspace_gid).unwrap_or_default(),
                });
                self.refresh_workspace(&workspace_gid).await;
                self.refresh_people(&workspace_gid).await;
            }
            CoreCommand::SelectProject {
                view_id,
                project_gid,
            } => self.select_project(view_id, project_gid).await,
            CoreCommand::SelectMyTasks {
                view_id,
                workspace_gid,
            } => self.select_my_tasks(view_id, workspace_gid).await,
            CoreCommand::SelectTask {
                requested_gid,
                task_gid,
            } => self.select_task(requested_gid, task_gid).await,
            CoreCommand::RefreshView { view_id } => {
                if view_id == self.view_id {
                    self.refresh_container().await;
                    self.refresh_inbox().await;
                }
            }
            CoreCommand::SetWindowFocused(focused) => {
                self.focused = focused;
                // SPEC4 section 4.5: poll on refocus only once the interval
                // has actually elapsed, so alt-tabbing cannot burn requests.
                if focused && self.poll_is_due() {
                    self.poll_once().await;
                    self.refresh_inbox().await;
                }
            }
            CoreCommand::ToggleTaskComplete {
                task_gid,
                completed,
            } => self.toggle_complete(task_gid, completed).await,
            CoreCommand::CreateTask {
                container_gid,
                section_gid,
                parent_gid,
                name,
                notes,
                due,
                assignee_gid,
            } => {
                self.create_task(
                    container_gid,
                    section_gid,
                    parent_gid,
                    name,
                    notes,
                    due,
                    assignee_gid,
                )
                .await
            }
            CoreCommand::UpdateTask {
                task_gid,
                name,
                notes,
                due,
                assignee_gid,
            } => {
                self.update_task(task_gid, name, notes, due, assignee_gid)
                    .await
            }
            CoreCommand::MoveTaskToSection {
                container_gid,
                task_gid,
                target_section_gid,
            } => {
                self.move_task(container_gid, task_gid, target_section_gid)
                    .await
            }
            CoreCommand::AddComment { task_gid, text } => self.add_comment(task_gid, text).await,
            CoreCommand::RefreshInbox => self.refresh_inbox().await,
            CoreCommand::MarkNotificationsRead { gids } => self.mark_notifications_read(gids).await,
            CoreCommand::MarkAllNotificationsRead => {
                let gids = self.unread_notification_gids();
                self.mark_notifications_read(gids).await
            }
            CoreCommand::MarkNotificationsUnread { gids } => {
                self.mark_notifications_unread(gids).await
            }
            CoreCommand::ClearCache => self.clear_cache().await,
            CoreCommand::SwitchAccount { gid } => self.switch_account(gid).await,
            CoreCommand::SignOut => {
                let _ = self.store.clear_pat();
                self.client = None;
                self.current_account = None;
                self.save_accounts();
                self.emit(CoreEvent::AuthRequired { reason: None });
            }
            CoreCommand::AddAccount => {
                self.emit(CoreEvent::AuthRequired {
                    reason: Some("Sign in with the account to add".to_string()),
                });
            }
            CoreCommand::SetCustomField {
                task_gid,
                field_gid,
                values,
            } => self.set_custom_field(task_gid, field_gid, values).await,
            CoreCommand::SaveViewMode(mode) => {
                let value = match mode {
                    ViewMode::List => "list",
                    ViewMode::Board => "board",
                };
                let _ = self.db.set_setting("view_mode", value);
            }
            CoreCommand::Shutdown => {}
        }
    }

    /// Loads the cache, emits a snapshot, then refreshes from the network.
    pub async fn bootstrap(&mut self) {
        let _phase = PhaseTimer::new("bootstrap");
        if let Err(err) = self.recover_pending() {
            tracing::warn!(error = %err, "could not recover pending mutations");
        }

        self.workspace_gid = self
            .db
            .setting("last_workspace_gid")
            .ok()
            .flatten()
            .or_else(|| {
                self.db.workspaces().ok().and_then(|workspaces| {
                    workspaces.first().map(|workspace| workspace.gid.clone())
                })
            });

        if let Some(gid) = self.db.setting("active_container_gid").ok().flatten() {
            // The kind is stored with the gid. Caches written before that only
            // carry the gid, so fall back to the project list rather than
            // assuming a user task list for an id the cache has not seen yet.
            let is_project = match self
                .db
                .setting("active_container_kind")
                .ok()
                .flatten()
                .as_deref()
            {
                Some("project") => true,
                Some("user_task_list") => false,
                _ => self
                    .db
                    .projects(self.workspace_gid.as_deref().unwrap_or_default())
                    .map(|projects| projects.iter().any(|project| project.gid == gid))
                    .unwrap_or(false),
            };
            self.container = Some(if is_project {
                Container::Project { gid }
            } else {
                Container::UserTaskList { gid }
            });
        }

        // Definitions cached from the last run, so editable chips exist before
        // the first network round-trip.
        if let Some(workspace) = self.workspace_gid.clone()
            && let Ok(Some(json)) = self.db.setting(&custom_fields_key(&workspace))
            && let Ok(fields) = serde_json::from_str::<Vec<CustomFieldDefinition>>(&json)
        {
            self.custom_fields = fields;
            self.emit(CoreEvent::CustomFieldsLoaded {
                fields: self.custom_fields.clone(),
            });
        }

        self.accounts = self
            .db
            .setting("accounts")
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<Vec<AccountSummary>>(&json).ok())
            .unwrap_or_default();
        self.current_account = self.db.setting("current_account").ok().flatten();
        self.emit(CoreEvent::AccountsChanged {
            accounts: self.accounts.clone(),
            current: self.current_account.clone(),
        });

        self.emit_snapshot();

        let signed_in = match self.store.get_pat() {
            Ok(token) => token.is_some_and(|token| !token.is_empty()),
            Err(err) => {
                self.emit(CoreEvent::AuthRequired {
                    reason: Some(err.to_string()),
                });
                return;
            }
        };
        if !signed_in {
            self.emit(CoreEvent::AuthRequired { reason: None });
            return;
        }

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("could not start the client: {err}"),
                );
                return;
            }
        };

        let (me_result, workspaces_result) = tokio::join!(client.me(), client.workspaces());
        match me_result {
            Ok(me) => {
                let summary = UserSummary {
                    gid: me.gid.clone(),
                    name: me.name.clone().unwrap_or_default(),
                    email: me.email.clone(),
                };
                // A different account starts from an empty cache: its projects
                // and tasks must not come from the previous one.
                if self.current_account.as_deref() != Some(me.gid.as_str()) {
                    let _ = self.db.clear_cache();
                }
                self.me = Some(summary.clone());
                self.record_account(&summary);
                self.emit(CoreEvent::AuthSucceeded { me: summary });
            }
            Err(err) => {
                self.handle_api_error(&err, "sign-in failed");
                return;
            }
        }

        match workspaces_result {
            Ok(workspaces) => {
                if let Err(err) = self.db.upsert_workspaces(&workspaces) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
                if self.workspace_gid.is_none() {
                    self.workspace_gid = workspaces.first().map(|workspace| workspace.gid.clone());
                }
                // The saved workspace may belong to another account. Keep it
                // only if this account can see it; otherwise pick the first.
                let accessible = self
                    .workspace_gid
                    .as_deref()
                    .is_some_and(|gid| workspaces.iter().any(|workspace| workspace.gid == gid));
                if !accessible {
                    self.workspace_gid = workspaces.first().map(|workspace| workspace.gid.clone());
                    self.container = None;
                    if let Some(gid) = self.workspace_gid.clone() {
                        let _ = self.db.set_setting("last_workspace_gid", &gid);
                    }
                }

                if let Some(workspace_gid) = self.workspace_gid.clone() {
                    self.refresh_workspace(&workspace_gid).await;
                    self.ensure_container_in(&workspace_gid);
                }
                self.emit_snapshot();
            }
            Err(err) => self.handle_api_error(&err, "could not list workspaces"),
        }

        if self.container.is_some() {
            self.refresh_container().await;
        }
        if let Some(workspace_gid) = self.workspace_gid.clone() {
            self.refresh_people(&workspace_gid).await;
        }
        // With no container there is no refresh to report, and the first-sync
        // cover would wait forever. A switched account without an accessible
        // project lands here.
        if self.container.is_none() {
            self.emit(CoreEvent::SyncStateChanged {
                syncing: false,
                last_synced_at: self.last_synced_at,
                progress: None,
            });
        }
        self.refresh_inbox().await;
    }

    fn emit_snapshot(&mut self) {
        let workspaces = self.db.workspaces().unwrap_or_default();
        let workspace_gid = self.workspace_gid.clone();
        let projects = workspace_gid
            .as_deref()
            .and_then(|gid| self.db.projects(gid).ok())
            .unwrap_or_default();
        let users = workspace_gid
            .as_deref()
            .and_then(|gid| self.db.users(gid).ok())
            .unwrap_or_default();
        self.emit(CoreEvent::SnapshotLoaded {
            workspaces,
            active_workspace_gid: workspace_gid,
            projects,
            users,
            active_container_gid: self.container.as_ref().map(|c| c.gid().to_string()),
            view_id: self.view_id,
            sections: self.current_sections(),
            tasks: self.current_tasks(),
            searchable_tasks: self.search_entries(),
            view_mode: self.view_mode(),
        });
        // The cached Inbox makes the badge correct before the first refresh.
        self.emit_inbox();
    }

    async fn refresh_workspace(&mut self, workspace_gid: &str) {
        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };

        // Only projects are needed to paint the sidebar. People and field
        // definitions follow after the first view is on screen.
        let projects: Vec<ProjectSummary> = match client.projects(workspace_gid).await {
            Ok(list) => {
                if let Err(err) = self.db.upsert_projects(workspace_gid, &list) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
                list.iter()
                    .map(|project| ProjectSummary {
                        gid: project.gid.clone(),
                        name: project.name.clone().unwrap_or_default(),
                        color: project.color.clone(),
                        archived: project.archived,
                    })
                    .collect()
            }
            Err(err) => {
                self.note_load_error(&err, "could not list projects");
                self.db.projects(workspace_gid).unwrap_or_default()
            }
        };

        self.emit(CoreEvent::WorkspaceDataUpdated {
            workspace_gid: workspace_gid.to_string(),
            projects,
            users: self.db.users(workspace_gid).unwrap_or_default(),
        });
    }

    /// People and field definitions: needed for editing, not for first paint.
    async fn refresh_people(&mut self, workspace_gid: &str) {
        let _phase = PhaseTimer::new("refresh_people");
        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };
        let (users_result, fields_result) = tokio::join!(
            client.users(workspace_gid),
            client.custom_fields(workspace_gid)
        );

        if let Ok(list) = users_result {
            for user in &list {
                if let Err(err) = self.db.upsert_user(workspace_gid, user) {
                    tracing::warn!(error = %err, "could not cache a user");
                }
            }
        }

        match fields_result {
            Ok(list) => {
                // Merge, do not replace: workspace fields arrive after the
                // project settings, and replacing would drop the project
                // attribution that decides where each chip is shown.
                for definition in list.iter().filter_map(field_definition) {
                    match self
                        .custom_fields
                        .iter_mut()
                        .find(|existing| existing.gid == definition.gid)
                    {
                        Some(existing) => {
                            existing.name = definition.name;
                            existing.kind = definition.kind;
                            if !definition.options.is_empty() {
                                existing.options = definition.options;
                            }
                        }
                        None => self.custom_fields.push(definition),
                    }
                }
                if let Ok(json) = serde_json::to_string(&self.custom_fields) {
                    let _ = self
                        .db
                        .set_setting(&custom_fields_key(workspace_gid), &json);
                }
                self.emit(CoreEvent::CustomFieldsLoaded {
                    fields: self.custom_fields.clone(),
                });
                tracing::debug!(
                    count = self.custom_fields.len(),
                    "workspace custom field definitions loaded"
                );
            }
            Err(err) => self.note_load_error(&err, "could not list custom fields"),
        }

        self.emit(CoreEvent::WorkspaceDataUpdated {
            workspace_gid: workspace_gid.to_string(),
            projects: self.db.projects(workspace_gid).unwrap_or_default(),
            users: self.db.users(workspace_gid).unwrap_or_default(),
        });
    }

    async fn select_project(&mut self, view_id: ViewId, project_gid: String) {
        // A command that reached us after a newer selection must not take over
        // the container while being stamped with the newer generation.
        if view_id < self.view_id {
            tracing::debug!(
                view_id,
                current = self.view_id,
                "dropping a stale selection"
            );
            return;
        }
        self.view_id = view_id;
        self.selected_task = None;
        // Remember the workspace too, so users and projects resolve on restart.
        if let Ok(Some(workspace_gid)) = self.db.project_workspace(&project_gid) {
            let _ = self.db.set_setting("last_workspace_gid", &workspace_gid);
            self.workspace_gid = Some(workspace_gid);
        }
        self.container = Some(Container::Project {
            gid: project_gid.clone(),
        });
        let _ = self.db.set_setting("active_container_gid", &project_gid);
        let _ = self.db.set_setting("active_container_kind", "project");

        self.emit(CoreEvent::ViewTasksLoaded {
            view_id: self.view_id,
            container_gid: project_gid.clone(),
            sections: self.current_sections(),
            tasks: self.current_tasks(),
            from_cache: true,
        });

        self.refresh_container().await;
    }

    async fn select_my_tasks(&mut self, view_id: ViewId, workspace_gid: String) {
        if view_id < self.view_id {
            return;
        }
        self.view_id = view_id;
        self.selected_task = None;
        let _ = self.db.set_setting("last_workspace_gid", &workspace_gid);
        self.workspace_gid = Some(workspace_gid.clone());

        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };
        let me = match &self.me {
            Some(me) => me.gid.clone(),
            None => match client.me().await {
                Ok(me) => {
                    self.me = Some(UserSummary {
                        gid: me.gid.clone(),
                        name: me.name.clone().unwrap_or_default(),
                        email: me.email.clone(),
                    });
                    me.gid
                }
                Err(err) => {
                    self.handle_api_error(&err, "could not resolve the current user");
                    return;
                }
            },
        };

        let cached = self
            .db
            .setting(&utl_setting_key(&workspace_gid))
            .ok()
            .flatten();
        if let Some(gid) = cached.clone() {
            self.container = Some(Container::UserTaskList { gid });
            let _ = self
                .db
                .set_setting("active_container_kind", "user_task_list");
            self.emit(CoreEvent::ViewTasksLoaded {
                view_id: self.view_id,
                container_gid: cached.unwrap_or_default(),
                sections: Vec::new(),
                tasks: self.current_tasks(),
                from_cache: true,
            });
        }

        match client.user_task_list(&me, &workspace_gid).await {
            Ok(task_list) => {
                let _ = self
                    .db
                    .set_setting(&utl_setting_key(&workspace_gid), &task_list.gid);
                let _ = self.db.set_setting("active_container_gid", &task_list.gid);
                let _ = self
                    .db
                    .set_setting("active_container_kind", "user_task_list");
                self.container = Some(Container::UserTaskList {
                    gid: task_list.gid.clone(),
                });
                self.refresh_container().await;
            }
            Err(err) => self.handle_api_error(&err, "could not resolve My Tasks"),
        }
    }

    async fn select_task(&mut self, requested_gid: String, task_gid: String) {
        let _phase = PhaseTimer::new("select_task");
        self.selected_task = Some(task_gid.clone());
        let container_gid = self.container.as_ref().map(|c| c.gid().to_string());

        let cached_detail = self
            .db
            .task_detail(&task_gid, container_gid.as_deref())
            .ok()
            .flatten();
        if let Some(detail) = cached_detail {
            self.emit(CoreEvent::TaskDetailLoaded {
                requested_gid: requested_gid.clone(),
                task: detail,
                subtasks: self.db.subtasks(&task_gid).unwrap_or_default(),
                stories: self.db.stories(&task_gid).unwrap_or_default(),
            });
        }

        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };

        // The task, its subtasks and its stories are independent requests.
        let (task_result, subtask_result, story_result) = tokio::join!(
            client.task(&task_gid),
            client.subtasks(&task_gid),
            client.stories(&task_gid)
        );

        let mut memberships: Vec<(String, String, Option<String>)> = Vec::new();
        match task_result {
            Ok(task) => {
                for membership in &task.memberships {
                    let Some(project) = &membership.project else {
                        continue;
                    };
                    memberships.push((
                        project.gid.clone(),
                        project.name.clone().unwrap_or_default(),
                        membership
                            .section
                            .as_ref()
                            .map(|section| section.gid.clone()),
                    ));
                }
                if let Err(err) = self.db.upsert_task(&task) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
            }
            Err(err) => {
                self.handle_api_error(&err, "could not load the task");
                return;
            }
        }

        // Publish the drawer's content before the per-project discovery: the
        // detail only needs the task, its subtasks and its stories.
        let subtasks = match subtask_result {
            Ok(list) => {
                for task in &list {
                    if let Err(err) = self.db.upsert_task(task) {
                        tracing::warn!(error = %err, "could not cache a subtask");
                    }
                }
                self.db.subtasks(&task_gid).unwrap_or_default()
            }
            Err(_) => self.db.subtasks(&task_gid).unwrap_or_default(),
        };
        if let Ok(stories) = story_result {
            for story in &stories {
                if let Err(err) = self.db.upsert_story(story, &task_gid) {
                    tracing::warn!(error = %err, "could not cache a story");
                }
            }
        }
        if let Some(detail) = self
            .db
            .task_detail(&task_gid, container_gid.as_deref())
            .ok()
            .flatten()
        {
            self.emit(CoreEvent::TaskDetailLoaded {
                requested_gid,
                task: detail,
                subtasks,
                stories: self.db.stories(&task_gid).unwrap_or_default(),
            });
        }

        // Editing needs every project's field settings and sections; the drawer
        // shows skeletons for those regions until this arrives.
        let projects: Vec<String> = self
            .db
            .task_detail(&task_gid, None)
            .ok()
            .flatten()
            .map(|detail| {
                detail
                    .projects
                    .iter()
                    .map(|project| project.gid.clone())
                    .collect()
            })
            .unwrap_or_default();
        for project_gid in projects {
            self.refresh_project_fields(&client, &project_gid).await;
        }

        let mut project_sections: Vec<ProjectSections> = Vec::new();
        for (project_gid, project_name, current_section_gid) in &memberships {
            if let Ok(sections) = client.sections(project_gid).await {
                project_sections.push(ProjectSections {
                    project_gid: project_gid.clone(),
                    project_name: project_name.clone(),
                    current_section_gid: current_section_gid.clone(),
                    sections: sections
                        .iter()
                        .enumerate()
                        .map(|(index, section)| SectionSummary {
                            gid: section.gid.clone(),
                            name: section
                                .name
                                .clone()
                                .unwrap_or_else(|| "Untitled section".to_string()),
                            position: index as i64,
                        })
                        .collect(),
                });
            }
        }
        if !project_sections.is_empty() {
            self.emit(CoreEvent::ProjectSectionsLoaded {
                task_gid: task_gid.clone(),
                projects: project_sections,
            });
        }
    }

    // ------------------------------------------------------------ mutations

    fn snapshot_inverse(&self, task_gid: &str) -> Option<InverseOp> {
        let item = self.db.task_item(task_gid, None).ok().flatten()?;
        let detail = self.db.task_detail(task_gid, None).ok().flatten();
        let (notes, html_notes) = self
            .db
            .task_notes(task_gid)
            .ok()
            .flatten()
            .unwrap_or_default();
        Some(InverseOp::RestoreTask {
            gid: task_gid.to_string(),
            name: item.name,
            completed: item.completed,
            due_on: item.due_on,
            due_at: item.due_at,
            assignee_gid: detail.as_ref().and_then(|detail| {
                detail
                    .assignee
                    .as_ref()
                    .map(|assignee| assignee.gid.clone())
            }),
            assignee_name: item.assignee_name,
            notes: notes.clone(),
            html_notes,
            notes_md: detail.map(|detail| detail.notes_md),
            modified_at: item.modified_at,
        })
    }

    fn emit_task_updated(&self, task_gid: &str) {
        let container = self.container_gid();
        if let Ok(Some(task)) = self.db.task_item(task_gid, container.as_deref()) {
            // The drawer renders from `TaskDetail`; without this it would keep
            // showing pre-mutation values until the task was reopened.
            let detail = if self.selected_task.as_deref() == Some(task_gid) {
                self.db
                    .task_detail(task_gid, container.as_deref())
                    .ok()
                    .flatten()
            } else {
                None
            };
            self.emit(CoreEvent::TaskUpdated { task, detail });
        }
    }

    fn container_gid(&self) -> Option<String> {
        self.container
            .as_ref()
            .map(|container| container.gid().to_string())
    }

    /// Re-emits the whole drawer payload (task, subtasks and comments).
    ///
    /// Comment changes have no dedicated event, so the feed is refreshed by
    /// resending the detail the drawer already knows how to apply.
    fn emit_selected_detail(&self, task_gid: &str) {
        let container = self.container_gid();
        let Ok(Some(task)) = self.db.task_detail(task_gid, container.as_deref()) else {
            return;
        };
        self.emit(CoreEvent::TaskDetailLoaded {
            requested_gid: task_gid.to_string(),
            task,
            subtasks: self.db.subtasks(task_gid).unwrap_or_default(),
            stories: self.db.stories(task_gid).unwrap_or_default(),
        });
    }

    fn settle(&mut self, op_id: u64, task_gid: &str, server: &asana_api::Task) {
        // Clear pending first: while it is set the upsert keeps the local
        // optimistic fields, which must not happen once the server confirmed.
        let _ = self.db.set_task_pending(task_gid, false);
        if let Err(err) = self.db.upsert_task(server) {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
        }
        self.queue.complete(op_id);
        if let (Some(modified_at), Some(container)) =
            (server.modified_at.as_deref(), self.container_gid())
        {
            self.echo.record(task_gid, modified_at, &container);
        }
        self.emit_task_updated(task_gid);
    }

    fn fail_mutation(
        &mut self,
        op_id: u64,
        task_gid: &str,
        inverse: InverseOp,
        error: ApiError,
        context: &str,
    ) {
        self.queue.complete(op_id);
        let cascaded = self.queue.drop_queue(task_gid);
        let mut undo = vec![inverse];
        undo.extend(cascaded);
        for operation in undo {
            if let Err(err) = self.db.apply_inverse(&operation) {
                tracing::error!(error = %err, "could not roll back an optimistic mutation");
            }
        }
        let _ = self.db.set_task_pending(task_gid, false);
        self.emit_task_updated(task_gid);
        self.handle_api_error(&error, context);
    }

    async fn toggle_complete(&mut self, task_gid: String, completed: bool) {
        let Some(inverse) = self.snapshot_inverse(&task_gid) else {
            self.toast(ToastLevel::Warning, "that task is no longer cached");
            return;
        };
        if let Err(err) = self.db.set_task_completed(&task_gid, completed) {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
            return;
        }
        let _ = self.db.set_task_pending(&task_gid, true);
        let op_id = self.queue.enqueue(&task_gid, inverse.clone());
        self.emit_task_updated(&task_gid);

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.fail_mutation(
                    op_id,
                    &task_gid,
                    inverse,
                    ApiError::Malformed {
                        message: err.to_string(),
                    },
                    "could not reach Asana",
                );
                return;
            }
        };

        let patch = TaskPatch {
            completed: Some(completed),
            ..Default::default()
        };
        match client.update_task(&task_gid, patch).await {
            Ok(server) => self.settle(op_id, &task_gid, &server),
            Err(error) => self.fail_mutation(
                op_id,
                &task_gid,
                inverse,
                error,
                "could not update the task",
            ),
        }
    }

    async fn update_task(
        &mut self,
        task_gid: String,
        name: Option<String>,
        notes: Option<String>,
        due: Option<DueUpdate>,
        assignee_gid: Option<Option<String>>,
    ) {
        let Some(inverse) = self.snapshot_inverse(&task_gid) else {
            self.toast(ToastLevel::Warning, "that task is no longer cached");
            return;
        };

        let mut patch = TaskPatch::default();
        if let Some(name) = &name {
            patch.name = Some(name.clone());
            let _ = self.db.set_task_name(&task_gid, name);
        }
        if let Some(notes) = &notes {
            // Asana reads rich text from html_notes; sending raw Markdown as
            // notes turned bullets and emphasis into plain text.
            patch.html_notes = Some(crate::markdown::markdown_to_html(notes));
            let _ = self.db.set_task_notes(&task_gid, Some(notes), None);
        }
        if let Some(due) = &due {
            patch.due = Some(due_field(due));
            let (due_on, due_at) = match due {
                DueUpdate::Date(value) => (Some(value.clone()), None),
                DueUpdate::DateTime(value) => (None, Some(value.clone())),
                DueUpdate::Clear => (None, None),
            };
            let _ = self
                .db
                .set_task_due(&task_gid, due_on.as_deref(), due_at.as_deref());
        }
        if let Some(assignee) = &assignee_gid {
            match assignee {
                Some(gid) => {
                    patch.assignee = Some(Some(gid.clone()));
                    let name = self.user_name(gid);
                    let _ = self
                        .db
                        .set_task_assignee(&task_gid, Some(gid), name.as_deref());
                }
                None => {
                    patch.assignee = Some(None);
                    let _ = self.db.set_task_assignee(&task_gid, None, None);
                }
            }
        }

        if patch.is_empty() {
            return;
        }

        let _ = self.db.set_task_pending(&task_gid, true);
        let op_id = self.queue.enqueue(&task_gid, inverse.clone());
        self.emit_task_updated(&task_gid);

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.fail_mutation(
                    op_id,
                    &task_gid,
                    inverse,
                    ApiError::Malformed {
                        message: err.to_string(),
                    },
                    "could not reach Asana",
                );
                return;
            }
        };

        match client.update_task(&task_gid, patch).await {
            Ok(server) => self.settle(op_id, &task_gid, &server),
            Err(error) => {
                self.fail_mutation(op_id, &task_gid, inverse, error, "could not save the task")
            }
        }
    }

    fn user_name(&self, gid: &str) -> Option<String> {
        let workspace = self.workspace_gid.clone()?;
        self.db
            .users(&workspace)
            .ok()
            .and_then(|users| users.into_iter().find(|user| user.gid == gid))
            .map(|user| user.name)
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_task(
        &mut self,
        container_gid: Option<String>,
        section_gid: Option<String>,
        parent_gid: Option<String>,
        name: String,
        notes: Option<String>,
        due: Option<DueUpdate>,
        assignee_gid: Option<String>,
    ) {
        // A subtask is filed under its parent, not into the container list. Giving
        // it a membership here (or a project on the wire) both ghosts it into the
        // current list and can make Asana file it as a top-level task.
        let subtask = parent_gid.is_some();
        let container_gid = if subtask {
            None
        } else {
            container_gid.or_else(|| self.container_gid())
        };
        let temp_gid = format!("temp:{}", uuid::Uuid::new_v4());
        let due_on = match &due {
            Some(DueUpdate::Date(value)) => Some(value.clone()),
            _ => None,
        };

        if let Err(err) = self.db.insert_temp_task(
            &temp_gid,
            container_gid.as_deref(),
            section_gid.as_deref(),
            &name,
            due_on.as_deref(),
        ) {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
            return;
        }

        if let Ok(Some(task)) = self.db.task_item(&temp_gid, container_gid.as_deref()) {
            self.emit(CoreEvent::TaskCreated {
                container_gid: container_gid.clone(),
                temp_gid: Some(temp_gid.clone()),
                task,
            });
        }

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                let _ = self.db.delete_task(&temp_gid);
                self.emit(CoreEvent::TaskDeleted { task_gid: temp_gid });
                self.toast(ToastLevel::Error, err.to_string());
                return;
            }
        };

        let project_gid = match &self.container {
            Some(Container::Project { gid }) => Some(gid.clone()),
            _ => None,
        };
        // Kept for the drawer refresh below, because the request takes ownership.
        let parent_for_drawer = parent_gid.clone();
        let new_task = NewTask {
            name,
            projects: container_gid
                .clone()
                .filter(|gid| project_gid.as_deref() == Some(gid.as_str()))
                .into_iter()
                .collect(),
            section: if subtask { None } else { section_gid },
            parent: parent_gid,
            notes,
            due: due.as_ref().map(due_field),
            assignee: assignee_gid,
            workspace: self.workspace_gid.clone(),
        };

        match client.create_task(&new_task).await {
            Ok(server) => {
                let _ = self.db.delete_task(&temp_gid);
                if let Err(err) = self.db.upsert_task(&server) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
                self.emit(CoreEvent::TempIdReplaced {
                    temp_gid,
                    gid: server.gid.clone(),
                });
                self.emit_task_updated(&server.gid);
                // A subtask is not a list row, so the only place it can appear is
                // the parent drawer: re-emit that payload while it is open.
                if let Some(parent) = &parent_for_drawer
                    && self.selected_task.as_deref() == Some(parent.as_str())
                {
                    self.emit_selected_detail(parent);
                }
            }
            Err(error) => {
                let _ = self.db.delete_task(&temp_gid);
                self.emit(CoreEvent::TaskDeleted { task_gid: temp_gid });
                self.handle_api_error(&error, "could not create the task");
            }
        }
    }

    async fn move_task(
        &mut self,
        container_gid: String,
        task_gid: String,
        target_section_gid: String,
    ) {
        // The section may belong to any project the task is in, not just the open
        // one; only My Tasks is impossible, because it has no sections.
        match &self.container {
            Some(Container::UserTaskList { .. }) => {
                self.toast(
                    ToastLevel::Warning,
                    "My Tasks has no sections to move a task into",
                );
                return;
            }
            None => return,
            Some(Container::Project { .. }) => {}
        }

        let previous = self.db.membership(&task_gid, &container_gid).ok().flatten();
        let inverse = InverseOp::RestoreMembership {
            task_gid: task_gid.clone(),
            container_gid: container_gid.clone(),
            section_gid: previous.as_ref().and_then(|(section, _)| section.clone()),
            position: previous
                .as_ref()
                .map(|(_, position)| *position)
                .unwrap_or(0),
        };

        let next_position = previous
            .as_ref()
            .map(|(_, position)| *position)
            .unwrap_or_default();
        if let Err(err) = self.db.set_membership_section(
            &task_gid,
            &container_gid,
            Some(&target_section_gid),
            next_position,
        ) {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
            return;
        }
        let _ = self.db.set_task_pending(&task_gid, true);
        let op_id = self.queue.enqueue(&task_gid, inverse.clone());
        self.emit_task_updated(&task_gid);

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.fail_mutation(
                    op_id,
                    &task_gid,
                    inverse,
                    ApiError::Malformed {
                        message: err.to_string(),
                    },
                    "could not reach Asana",
                );
                return;
            }
        };

        match client
            .move_task_to_section(
                &task_gid,
                ContainerKind::Project,
                &container_gid,
                &container_gid,
                &target_section_gid,
            )
            .await
        {
            Ok(()) => {
                if let Ok(task) = client.task(&task_gid).await {
                    self.settle(op_id, &task_gid, &task);
                } else {
                    self.queue.complete(op_id);
                    let _ = self.db.set_task_pending(&task_gid, false);
                    self.emit_task_updated(&task_gid);
                }
            }
            Err(error) => {
                self.fail_mutation(op_id, &task_gid, inverse, error, "could not move the task")
            }
        }
    }

    async fn add_comment(&mut self, task_gid: String, text: String) {
        let temp_gid = format!("temp:{}", uuid::Uuid::new_v4());
        let created_at = Utc::now().to_rfc3339();
        if let Err(err) = self
            .db
            .insert_temp_story(&temp_gid, &task_gid, &text, Some(&created_at))
        {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
            return;
        }
        if let Ok(stories) = self.db.stories(&task_gid)
            && let Some(story) = stories.into_iter().find(|story| story.gid == temp_gid)
        {
            self.emit(CoreEvent::StoryAdded {
                task_gid: task_gid.clone(),
                temp_gid: Some(temp_gid.clone()),
                story,
            });
        }

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                let _ = self.db.delete_story(&temp_gid);
                self.toast(ToastLevel::Error, err.to_string());
                return;
            }
        };

        match client.add_comment(&task_gid, &text).await {
            Ok(story) => {
                let _ = self.db.delete_story(&temp_gid);
                if let Err(err) = self.db.upsert_story(&story, &task_gid) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
                self.emit(CoreEvent::TempIdReplaced {
                    temp_gid,
                    gid: story.gid.clone(),
                });
                if let Ok(stories) = self.db.stories(&task_gid)
                    && let Some(item) = stories.into_iter().find(|item| item.gid == story.gid)
                {
                    self.emit(CoreEvent::StoryAdded {
                        task_gid: task_gid.clone(),
                        temp_gid: None,
                        story: item,
                    });
                }
            }
            Err(error) => {
                let _ = self.db.delete_story(&temp_gid);
                self.handle_api_error(&error, "could not post the comment");
            }
        }
    }

    // ----------------------------------------------------------------- inbox

    fn unread_notification_gids(&self) -> Vec<String> {
        self.workspace_gid
            .as_ref()
            .and_then(|workspace| self.db.unread_notification_gids(workspace).ok())
            .unwrap_or_default()
    }

    /// Emits the cached Inbox, so the badge is right before the first refresh.
    fn emit_inbox(&self) {
        let Some(workspace) = self.workspace_gid.as_ref() else {
            return;
        };
        let Ok(items) = self.db.notifications(workspace) else {
            return;
        };
        let unread = items.iter().filter(|item| !item.is_read).count();
        self.emit(CoreEvent::InboxLoaded {
            items,
            unread,
            error: self.inbox_error.clone(),
        });
    }

    /// Fetches the server-side Inbox for the active workspace.
    async fn refresh_inbox(&mut self) {
        let _phase = PhaseTimer::new("refresh_inbox");
        if self.inbox_blocked {
            return;
        }
        let Some(workspace) = self.workspace_gid.clone() else {
            return;
        };
        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };
        match client.notifications("me", &workspace).await {
            Ok(items) => {
                self.inbox_error = None;
                tracing::debug!(
                    count = items.len(),
                    first_subtype = items
                        .first()
                        .and_then(|item| item.story_resource_subtype.as_deref())
                        .unwrap_or("-"),
                    "inbox loaded"
                );
                if let Err(err) = self.db.replace_notifications(&workspace, &items) {
                    self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                }
                self.emit_inbox();
            }
            Err(ApiError::Forbidden { message }) => {
                // A token without notifications:read would fail on every tick.
                self.inbox_blocked = true;
                self.inbox_error = Some(format!(
                    "Asana refused the Inbox request ({message}). The token needs the notifications:read scope."
                ));
                self.toast(
                    ToastLevel::Warning,
                    "the Inbox needs the notifications:read scope on this token",
                );
                self.emit_inbox();
            }
            Err(error) => {
                // Keep the reason beside the cached rows: an empty pane must be
                // able to say why it is empty.
                self.inbox_error = Some(error.to_string());
                self.emit_inbox();
                self.handle_api_error(&error, "could not load the Inbox");
            }
        }
    }

    /// Marks notifications read: cache first, then the server, with rollback.
    async fn mark_notifications_read(&mut self, gids: Vec<String>) {
        if gids.is_empty() {
            return;
        }
        let Some(workspace) = self.workspace_gid.clone() else {
            return;
        };
        for gid in &gids {
            if let Err(err) = self.db.set_notification_read(gid, true) {
                tracing::warn!(error = %err, "could not mark a notification read");
            }
        }
        self.emit_inbox();

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.revert_notifications_read(&gids);
                self.toast(ToastLevel::Error, err.to_string());
                return;
            }
        };

        // The endpoint takes at most fifty gids per call.
        for chunk in gids.chunks(50) {
            match client
                .mark_notifications("me", &workspace, chunk, true)
                .await
            {
                Ok(result) => {
                    if !result.failed_gids.is_empty() {
                        self.toast(
                            ToastLevel::Warning,
                            format!(
                                "{} notification(s) could not be marked read",
                                result.failed_gids.len()
                            ),
                        );
                        self.revert_notifications_read(&result.failed_gids);
                    }
                }
                Err(error) => {
                    self.revert_notifications_read(&gids);
                    self.handle_api_error(&error, "could not mark the notification read");
                    return;
                }
            }
        }
    }

    /// Marks notifications unread again: cache first, then the server.
    async fn mark_notifications_unread(&mut self, gids: Vec<String>) {
        if gids.is_empty() {
            return;
        }
        let Some(workspace) = self.workspace_gid.clone() else {
            return;
        };
        self.set_notifications_read(&gids, false);

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.set_notifications_read(&gids, true);
                self.toast(ToastLevel::Error, err.to_string());
                return;
            }
        };

        for chunk in gids.chunks(50) {
            match client
                .mark_notifications("me", &workspace, chunk, false)
                .await
            {
                Ok(result) => {
                    if !result.failed_gids.is_empty() {
                        self.toast(
                            ToastLevel::Warning,
                            format!(
                                "{} notification(s) could not be marked unread",
                                result.failed_gids.len()
                            ),
                        );
                        self.set_notifications_read(&result.failed_gids, true);
                    }
                }
                Err(error) => {
                    self.set_notifications_read(&gids, true);
                    self.handle_api_error(&error, "could not mark the notification unread");
                    return;
                }
            }
        }
    }

    fn set_notifications_read(&mut self, gids: &[String], read: bool) {
        for gid in gids {
            let _ = self.db.set_notification_read(gid, read);
        }
        self.emit_inbox();
    }

    fn revert_notifications_read(&mut self, gids: &[String]) {
        self.set_notifications_read(gids, false);
    }

    /// Merges a project's custom-field definitions into the workspace's.
    ///
    /// Asana keeps workspace library fields and project-local fields in two
    /// places; a chip is only editable once both have been read.
    async fn refresh_project_fields(&mut self, client: &AsanaClient, project_gid: &str) {
        let Ok(settings) = client.project_custom_fields(project_gid).await else {
            return;
        };
        let mut changed = false;
        for setting in settings {
            let Some(definition) = setting.custom_field.as_ref().and_then(field_definition) else {
                continue;
            };
            match self
                .custom_fields
                .iter_mut()
                .find(|existing| existing.gid == definition.gid)
            {
                Some(existing) => {
                    // Remember which project declared it, so the drawer can group.
                    // The setting's `custom_field` carries no project list, so the
                    // endpoint's project is the only attribution available.
                    if !existing.projects.iter().any(|gid| gid == project_gid) {
                        existing.projects.push(project_gid.to_string());
                        changed = true;
                    }
                    if existing.options.is_empty() && !definition.options.is_empty() {
                        existing.options = definition.options.clone();
                        changed = true;
                    }
                    if existing.kind.is_none() {
                        existing.kind = definition.kind.clone();
                        changed = true;
                    }
                }
                None => {
                    let mut definition = definition;
                    definition.projects.push(project_gid.to_string());
                    self.custom_fields.push(definition);
                    changed = true;
                }
            }
        }
        if changed {
            if let Some(workspace) = self.workspace_gid.clone()
                && let Ok(json) = serde_json::to_string(&self.custom_fields)
            {
                let _ = self.db.set_setting(&custom_fields_key(&workspace), &json);
            }
            self.emit(CoreEvent::CustomFieldsLoaded {
                fields: self.custom_fields.clone(),
            });
        }
        tracing::debug!(
            count = self.custom_fields.len(),
            project = project_gid,
            "custom field definitions ready"
        );
    }

    /// Keeps the open container only if it belongs to this workspace; otherwise
    /// falls back to the workspace's first project.
    fn ensure_container_in(&mut self, workspace_gid: &str) {
        let projects = self.db.projects(workspace_gid).unwrap_or_default();
        match &self.container {
            // Nothing was open, and a fresh start should stay on no container,
            // not silently jump into a project.
            None => return,
            Some(Container::UserTaskList { .. }) => return,
            Some(Container::Project { gid })
                if projects.iter().any(|project| &project.gid == gid) =>
            {
                return;
            }
            Some(Container::Project { .. }) => {}
        }
        match projects.first() {
            Some(project) => {
                self.container = Some(Container::Project {
                    gid: project.gid.clone(),
                });
                let _ = self.db.set_setting("active_container_gid", &project.gid);
                let _ = self.db.set_setting("active_container_kind", "project");
            }
            None => self.container = None,
        }
    }

    /// Remembers an account and keeps a token copy so it can be switched back to.
    fn record_account(&mut self, me: &UserSummary) {
        self.current_account = Some(me.gid.clone());
        if let Some(existing) = self
            .accounts
            .iter_mut()
            .find(|account| account.gid == me.gid)
        {
            existing.name = me.name.clone();
            existing.email = me.email.clone();
        } else {
            self.accounts.push(AccountSummary {
                gid: me.gid.clone(),
                name: me.name.clone(),
                email: me.email.clone(),
            });
        }
        if let Ok(Some(pat)) = self.store.get_pat() {
            let _ = self.store.set_account_pat(&me.gid, &pat);
        }
        self.save_accounts();
    }

    fn save_accounts(&mut self) {
        if let Ok(json) = serde_json::to_string(&self.accounts) {
            let _ = self.db.set_setting("accounts", &json);
        }
        if let Some(gid) = &self.current_account {
            let _ = self.db.set_setting("current_account", gid);
        }
        self.emit(CoreEvent::AccountsChanged {
            accounts: self.accounts.clone(),
            current: self.current_account.clone(),
        });
    }

    /// Switches to another saved account, rebuilding its view.
    async fn switch_account(&mut self, gid: String) {
        let token = match self.store.get_account_pat(&gid) {
            Ok(Some(token)) => token,
            Ok(None) => {
                self.toast(
                    ToastLevel::Warning,
                    "That account needs to sign in again".to_string(),
                );
                return;
            }
            Err(err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("could not read the account: {err}"),
                );
                return;
            }
        };
        if let Err(err) = self.store.set_pat(&token) {
            self.toast(
                ToastLevel::Error,
                format!("could not switch account: {err}"),
            );
            return;
        }
        self.client = None;
        // Deliberately not set here: bootstrap compares the signed-in account
        // with the stored one to decide whether the cache belongs to someone
        // else. Setting it early would keep the previous account's workspace.
        self.current_account = None;
        self.bootstrap().await;
    }

    /// Empties the cache and rebuilds it from the server.
    async fn clear_cache(&mut self) {
        if let Err(err) = self.db.clear_cache() {
            self.toast(
                ToastLevel::Error,
                format!("could not clear the cache: {err}"),
            );
            return;
        }
        self.selected_task = None;
        self.last_synced_at = None;
        self.inbox_error = None;
        self.inbox_blocked = false;
        self.emit_snapshot();
        if let Some(workspace_gid) = self.workspace_gid.clone() {
            self.refresh_workspace(&workspace_gid).await;
            self.refresh_people(&workspace_gid).await;
        }
        if self.container.is_some() {
            self.refresh_container().await;
        }
        self.refresh_inbox().await;
        self.toast(ToastLevel::Success, "Cache cleared".to_string());
    }

    /// Sets a custom field, optimistically then on the server.
    ///
    /// The definition's kind decides the wire shape: a string for enum/text/date,
    /// a number for number fields and an array for multi-select.
    async fn set_custom_field(&mut self, task_gid: String, field_gid: String, values: Vec<String>) {
        let Some(definition) = self
            .custom_fields
            .iter()
            .find(|definition| definition.gid == field_gid)
            .cloned()
        else {
            return;
        };
        let kind = definition.kind.as_deref().unwrap_or("text");
        let Some(wire) = field_wire_value(kind, &values) else {
            self.toast(ToastLevel::Error, "that value is not valid for the field");
            return;
        };
        let display = field_display_value(&definition, kind, &values);
        let container = self.container_gid();
        let Ok(Some(current)) = self.db.task_item(&task_gid, container.as_deref()) else {
            return;
        };
        let previous = current.fields.clone();
        let mut next = previous.clone();
        match next.iter_mut().find(|field| {
            // Rows cached before field gids existed match by name.
            field.gid == field_gid || (field.gid.is_empty() && field.name == definition.name)
        }) {
            Some(field) => {
                field.name = definition.name.clone();
                field.value = display.0.clone();
                field.color = display.1.clone();
            }
            None => next.push(FieldValue {
                gid: field_gid.clone(),
                name: definition.name.clone(),
                value: display.0.clone(),
                color: display.1.clone(),
            }),
        }
        if let Err(err) = self.db.set_task_fields(&task_gid, &next) {
            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
            return;
        }
        let _ = self.db.set_task_pending(&task_gid, true);
        let inverse = InverseOp::RestoreFields {
            task_gid: task_gid.clone(),
            fields: previous,
        };
        let op_id = self.queue.enqueue(&task_gid, inverse.clone());
        self.emit_task_updated(&task_gid);

        let client = match self.client().await {
            Ok(client) => client,
            Err(err) => {
                self.fail_mutation(
                    op_id,
                    &task_gid,
                    inverse,
                    ApiError::Malformed {
                        message: err.to_string(),
                    },
                    "could not reach Asana",
                );
                return;
            }
        };

        let patch = asana_api::TaskPatch {
            custom_fields: vec![(field_gid, wire)],
            ..Default::default()
        };
        match client.update_task(&task_gid, patch).await {
            Ok(task) => self.settle(op_id, &task_gid, &task),
            Err(error) => self.fail_mutation(
                op_id,
                &task_gid,
                inverse,
                error,
                "could not change the field",
            ),
        }
    }

    // ------------------------------------------------------------------ sync

    async fn refresh_container(&mut self) {
        let _phase = PhaseTimer::new("refresh_container");
        let Some(container) = self.container.clone() else {
            return;
        };
        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };

        self.emit(CoreEvent::SyncStateChanged {
            syncing: true,
            last_synced_at: self.last_synced_at,
            progress: None,
        });

        let result: Result<(), ApiError> = match &container {
            Container::Project { gid } => {
                // Sections and tasks are independent; fetch them together.
                let (sections_result, tasks_result) =
                    tokio::join!(client.sections(gid), client.project_tasks(gid));
                match sections_result {
                    Ok(sections) => {
                        if let Err(err) = self.db.replace_sections(gid, &sections) {
                            self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                        }
                        // No early return: `syncing` is reset once, below, or the
                        // sidebar would claim "Syncing..." forever.
                        match tasks_result {
                            Ok(tasks) => {
                                if let Err(err) = self.db.replace_container_tasks(gid, &tasks) {
                                    self.toast(
                                        ToastLevel::Error,
                                        format!("cache write failed: {err}"),
                                    );
                                }
                                Ok(())
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                }
            }
            Container::UserTaskList { gid } => {
                client.user_task_list_tasks(gid).await.map(|tasks| {
                    if let Err(err) = self.db.replace_container_tasks(gid, &tasks) {
                        self.toast(ToastLevel::Error, format!("cache write failed: {err}"));
                    }
                })
            }
        };

        match result {
            Ok(()) => {
                self.last_synced_at = Some(Utc::now().timestamp());
                self.emit(CoreEvent::ViewTasksLoaded {
                    view_id: self.view_id,
                    container_gid: container.gid().to_string(),
                    sections: self.current_sections(),
                    tasks: self.current_tasks(),
                    from_cache: false,
                });
                // Field attribution is only needed for chips; it must not delay
                // the first paint of the task list.
                if let Container::Project { gid } = &container {
                    self.refresh_project_fields(&client, gid).await;
                    self.establish_sync_token(&client, gid).await;
                }
            }
            Err(error) => {
                let context = if matches!(container, Container::Project { .. }) {
                    "could not refresh the view"
                } else {
                    "could not refresh My Tasks"
                };
                self.handle_api_error(&error, context);
            }
        }

        self.emit(CoreEvent::SyncStateChanged {
            syncing: false,
            last_synced_at: self.last_synced_at,
            progress: None,
        });
    }

    async fn establish_sync_token(&mut self, client: &AsanaClient, project_gid: &str) {
        // A tokenless call always answers 412 with a brand-new token, so asking while
        // a usable token is stored would only discard cursor progress and log noise.
        let now = Utc::now().timestamp();
        if let Some((token, updated_at)) = self.db.sync_token(project_gid).ok().flatten()
            && !token.is_empty()
            && !token_is_stale(updated_at, now, self.config.token_ttl)
        {
            return;
        }

        match client.get_events(project_gid, None).await {
            Err(ApiError::Sync(asana_api::SyncError::TokenExpired { fresh_token })) => {
                if let Err(err) =
                    self.db
                        .set_sync_token(project_gid, &fresh_token, Utc::now().timestamp())
                {
                    tracing::warn!(error = %err, "could not store the sync token");
                }
            }
            Ok(page) => {
                let _ = self
                    .db
                    .set_sync_token(project_gid, &page.sync, Utc::now().timestamp());
            }
            Err(error) => tracing::debug!(%error, "could not establish a sync token"),
        }
    }

    /// Runs one delta-sync tick for the selected container.
    pub async fn poll_once(&mut self) {
        if !self.focused {
            return;
        }
        let Some(container) = self.container.clone() else {
            return;
        };
        if matches!(container, Container::UserTaskList { .. }) {
            // /events does not support user task lists: periodic re-fetch instead.
            self.refresh_container().await;
            return;
        }
        let Container::Project { gid: project_gid } = container.clone() else {
            return;
        };

        let client = match self.client().await {
            Ok(client) => client,
            Err(_) => return,
        };

        let now = Utc::now().timestamp();
        let stored = self.db.sync_token(&project_gid).ok().flatten();
        let mut token = match stored {
            Some((token, updated_at))
                if !token_is_stale(updated_at, now, self.config.token_ttl) =>
            {
                Some(token)
            }
            _ => None,
        };

        if token.is_none() {
            self.refresh_container().await;
            return;
        }

        let mut events = Vec::new();
        for _ in 0..10 {
            match client.get_events(&project_gid, token.as_deref()).await {
                Ok(page) => {
                    events.extend(page.events);
                    token = Some(page.sync.clone());
                    let _ =
                        self.db
                            .set_sync_token(&project_gid, &page.sync, Utc::now().timestamp());
                    if !page.has_more {
                        break;
                    }
                }
                Err(ApiError::Sync(asana_api::SyncError::TokenExpired { fresh_token })) => {
                    let _ =
                        self.db
                            .set_sync_token(&project_gid, &fresh_token, Utc::now().timestamp());
                    self.refresh_container().await;
                    return;
                }
                Err(error) => {
                    self.note_load_error(&error, "could not poll for changes");
                    return;
                }
            }
        }

        let mut delta = classify(&events, &project_gid);
        let story_tasks = std::mem::take(&mut delta.story_tasks);
        if delta.is_empty() && story_tasks.is_empty() {
            // A poll that found nothing is still a completed sync. Leaving the
            // clock alone made every window refocus pay for another round-trip.
            self.last_synced_at = Some(Utc::now().timestamp());
            self.emit(CoreEvent::SyncStateChanged {
                syncing: false,
                last_synced_at: self.last_synced_at,
                progress: None,
            });
            return;
        }

        for task_gid in &delta.deleted {
            if let Err(err) = self.db.delete_task(task_gid) {
                tracing::warn!(error = %err, "could not delete a cached task");
            }
            self.emit(CoreEvent::TaskDeleted {
                task_gid: task_gid.clone(),
            });
        }

        for task_gid in &delta.removed {
            if let Err(err) = self.db.delete_membership(task_gid, &project_gid) {
                tracing::warn!(error = %err, "could not drop a membership");
            }
        }

        // Comments are only reachable through their task, so refresh the feed and
        // let the open drawer pick the result up.
        for task_gid in &story_tasks {
            match client.stories(task_gid).await {
                Ok(stories) => {
                    for story in &stories {
                        if let Err(err) = self.db.upsert_story(story, task_gid) {
                            tracing::warn!(error = %err, "could not cache a story");
                        }
                    }
                    if self.selected_task.as_deref() == Some(task_gid.as_str()) {
                        self.emit_selected_detail(task_gid);
                    }
                }
                Err(error) => self.note_load_error(&error, "could not refresh the comments"),
            }
        }

        if needs_full_refresh(&delta) {
            self.refresh_container().await;
        } else {
            for task_gid in delta.refetch_gids() {
                match client.task(&task_gid).await {
                    Ok(task) => {
                        if self.echo.is_echo(&task_gid, task.modified_at.as_deref()) {
                            continue;
                        }
                        if let Err(err) = self.db.upsert_task(&task) {
                            tracing::warn!(error = %err, "could not cache a changed task");
                            continue;
                        }
                        self.emit_task_updated(&task_gid);
                    }
                    Err(ApiError::NotFound { .. }) => {
                        let _ = self.db.delete_task(&task_gid);
                        self.emit(CoreEvent::TaskDeleted {
                            task_gid: task_gid.clone(),
                        });
                    }
                    Err(error) => self.note_load_error(&error, "could not refresh a task"),
                }
            }
            self.emit(CoreEvent::ViewTasksLoaded {
                view_id: self.view_id,
                container_gid: project_gid.clone(),
                sections: self.current_sections(),
                tasks: self.current_tasks(),
                from_cache: false,
            });
        }

        self.echo.clear_container(&project_gid);
        self.last_synced_at = Some(Utc::now().timestamp());
        self.emit(CoreEvent::SyncStateChanged {
            syncing: false,
            last_synced_at: self.last_synced_at,
            progress: None,
        });
    }

    fn recover_pending(&mut self) -> Result<(), crate::db::DbError> {
        for (task_gid, raw_json) in self.db.pending_tasks()? {
            match raw_json {
                Some(raw) if !raw.is_empty() => {
                    tracing::warn!(task = %task_gid, "restoring an optimistic mutation after a crash");
                    self.db.restore_from_raw_json(&task_gid, &raw)?;
                }
                _ => self.db.set_task_pending(&task_gid, false)?,
            }
        }
        Ok(())
    }
}

fn due_field(due: &DueUpdate) -> DueField {
    match due {
        DueUpdate::Date(value) => DueField::Date(value.clone()),
        DueUpdate::DateTime(value) => DueField::DateTime(value.clone()),
        DueUpdate::Clear => DueField::Clear,
    }
}

/// Handle to a running core engine.
pub struct CoreHandle {
    /// Send commands into the core.
    pub commands: tokio::sync::mpsc::UnboundedSender<CoreCommand>,
    /// Receive events from the core.
    pub events: async_channel::Receiver<CoreEvent>,
    /// The owned thread; `None` for handles that only borrow the channels.
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CoreHandle {
    /// Builds a handle with no backing thread (tests, embeddings).
    pub fn new_detached(
        commands: tokio::sync::mpsc::UnboundedSender<CoreCommand>,
        events: async_channel::Receiver<CoreEvent>,
    ) -> Self {
        Self {
            commands,
            events,
            thread: None,
        }
    }

    /// A second handle onto the same core that does not own the thread.
    pub fn detach(&self) -> Self {
        Self::new_detached(self.commands.clone(), self.events.clone())
    }

    /// Asks the core to checkpoint and stop, then waits for its thread.
    ///
    /// This is what makes the shutdown in SPEC4 section 5.1 real: the
    /// checkpoint runs on the core thread before the process exits.
    pub fn join(mut self) {
        let _ = self.commands.send(CoreCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Spawns the dedicated core thread and its Tokio runtime.
pub fn spawn(config: EngineConfig, store: Arc<dyn TokenStore>) -> std::io::Result<CoreHandle> {
    let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
    // Room for a burst of per-task events while the UI thread is busy painting.
    let (event_tx, event_rx) = async_channel::bounded(4096);

    let thread = std::thread::Builder::new()
        .name("asana-core".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    tracing::error!(error = %err, "could not build the core runtime");
                    return;
                }
            };

            runtime.block_on(async move {
                let db = match Db::open(&config.db_path) {
                    Ok(db) => db,
                    Err(err) => {
                        tracing::error!(error = %err, "could not open the cache");
                        let _ = event_tx.try_send(CoreEvent::Toast {
                            level: ToastLevel::Error,
                            message: format!("could not open the cache: {err}"),
                        });
                        return;
                    }
                };
                let poll_interval = config.poll_interval;
                let mut engine = Engine::new(config, db, store, event_tx);

                // A fixed ticker would make every client poll in lockstep; the
                // jittered deadline also re-arms after a slow poll instead of
                // firing a burst of missed ticks.
                let mut entropy = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos() as u64)
                    .unwrap_or(0x9E37_79B9_7F4A_7C15);
                // Sync on open: bootstrap fills the cache, and the first poll
                // confirms it with a delta instead of waiting a whole interval.
                // Later ticks keep their jitter.
                let mut next_poll = tokio::time::Instant::now();

                loop {
                    tokio::select! {
                        command = command_rx.recv() => match command {
                            Some(CoreCommand::Shutdown) | None => break,
                            Some(command) => {
                                engine.handle(command).await;
                                // Bootstrap, sign-in or a container switch leaves the
                                // view due; poll now instead of waiting an interval.
                                if engine.poll_is_due() {
                                    next_poll = tokio::time::Instant::now();
                                }
                            },
                        },
                        _ = tokio::time::sleep_until(next_poll) => {
                            engine.poll_once().await;
                            engine.refresh_inbox().await;
                            entropy = entropy
                                .wrapping_mul(6_364_136_223_846_793_005)
                                .wrapping_add(1_442_695_040_888_963_407);
                            next_poll = tokio::time::Instant::now()
                                + crate::sync::jittered_interval(poll_interval, entropy);
                        },
                    }
                }

                if let Err(err) = engine.db.checkpoint() {
                    tracing::warn!(error = %err, "could not checkpoint the cache");
                }
            });
        })?;

    Ok(CoreHandle {
        commands: command_tx,
        events: event_rx,
        thread: Some(thread),
    })
}
