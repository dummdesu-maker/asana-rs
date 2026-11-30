//! Authenticated transport for the Asana REST API.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::{Client, Method, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};
use tracing::{debug, warn};

use crate::error::{ApiError, AsanaErrorDetail, SyncError};
use crate::models::{
    CustomFieldDefinition, CustomFieldSetting, DataEnvelope, Event, MarkNotificationsResult,
    Notification, Project, Section, Story, Task, User, UserTaskList, Workspace,
};
use crate::{BASE_URL, TASK_DETAIL_FIELDS, TASK_LIST_FIELDS};

/// Maximum number of concurrent in-flight requests.
const MAX_CONCURRENCY: usize = 4;
/// Steady-state request budget per minute (Asana's free tier allows 150).
const REQUESTS_PER_MINUTE: f64 = 100.0;
/// Token-bucket burst size.
const BURST: f64 = 10.0;
/// Retry attempts for 429 and for idempotent 5xx/timeout failures.
const MAX_RETRIES: u32 = 3;
/// Defensive cap on pagination, so a malformed `next_page` cannot loop forever.
const MAX_PAGES: usize = 100;
/// Page size requested from Asana.
const PAGE_LIMIT: usize = 100;
/// How much of a task list to load: two pages, two hundred rows. The rest can
/// arrive later; walking a huge project stalls the whole sync.
const MAX_TASK_PAGES: usize = 2;

/// The kind of container a task is being listed or moved inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// A project. Sections exist here.
    Project,
    /// A user task list ("My Tasks"). Sections do not exist here.
    UserTaskList,
}

/// One page of task matches from `/events`.
#[derive(Debug, Clone)]
pub struct EventsPage {
    /// Events delivered for the polled resource.
    pub events: Vec<Event>,
    /// Token to pass to the next call.
    pub sync: String,
    /// Whether Asana has more events for this token (100-event cap).
    pub has_more: bool,
}

/// A due-date update. Asana treats `due_on` and `due_at` as mutually exclusive,
/// so every variant clears the other field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueField {
    /// Calendar date, `YYYY-MM-DD`.
    Date(String),
    /// UTC instant, RFC 3339.
    DateTime(String),
    /// Clear both due fields.
    Clear,
}

impl DueField {
    fn apply(&self, data: &mut serde_json::Map<String, Value>) {
        match self {
            DueField::Date(value) => {
                data.insert("due_on".to_string(), Value::String(value.clone()));
                data.insert("due_at".to_string(), Value::Null);
            }
            DueField::DateTime(value) => {
                data.insert("due_at".to_string(), Value::String(value.clone()));
                data.insert("due_on".to_string(), Value::Null);
            }
            DueField::Clear => {
                data.insert("due_on".to_string(), Value::Null);
                data.insert("due_at".to_string(), Value::Null);
            }
        }
    }
}

/// Fields for creating a task.
#[derive(Debug, Clone, Default)]
pub struct NewTask {
    pub name: String,
    pub projects: Vec<String>,
    pub section: Option<String>,
    pub parent: Option<String>,
    pub notes: Option<String>,
    pub due: Option<DueField>,
    pub assignee: Option<String>,
    /// Required when the task is created outside a project ("My Tasks").
    pub workspace: Option<String>,
}

/// Fields for patching an existing task.
#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub name: Option<String>,
    pub notes: Option<String>,
    /// HTML body; Asana stores rich text here instead of in `notes`.
    pub html_notes: Option<String>,
    pub completed: Option<bool>,
    pub due: Option<DueField>,
    /// `None` leaves the assignee alone; `Some(None)` unassigns.
    pub assignee: Option<Option<String>>,
    /// Custom field gid to the JSON value to write (string, number or array).
    pub custom_fields: Vec<(String, Value)>,
}

impl TaskPatch {
    /// Whether the patch carries anything at all.
    pub fn is_empty(&self) -> bool {
        self.custom_fields.is_empty()
            && self.name.is_none()
            && self.notes.is_none()
            && self.completed.is_none()
            && self.due.is_none()
            && self.assignee.is_none()
    }

    fn into_body(self) -> Value {
        let mut data = serde_json::Map::new();
        if let Some(name) = self.name {
            data.insert("name".to_string(), Value::String(name));
        }
        if let Some(notes) = self.notes {
            data.insert("notes".to_string(), Value::String(notes));
        }
        if let Some(html_notes) = self.html_notes {
            data.insert("html_notes".to_string(), Value::String(html_notes));
        }
        if let Some(completed) = self.completed {
            data.insert("completed".to_string(), Value::Bool(completed));
        }
        if let Some(due) = self.due.as_ref() {
            due.apply(&mut data);
        }
        if let Some(assignee) = self.assignee {
            data.insert(
                "assignee".to_string(),
                match assignee {
                    Some(gid) => Value::String(gid),
                    None => Value::Null,
                },
            );
        }
        if !self.custom_fields.is_empty() {
            // Asana takes an object keyed by custom field gid, valued by the
            // chosen enum option gid.
            let mut fields = serde_json::Map::new();
            for (field_gid, value) in self.custom_fields {
                fields.insert(field_gid, value);
            }
            data.insert("custom_fields".to_string(), Value::Object(fields));
        }
        Value::Object(data)
    }
}

/// Async client for the Asana REST API.
///
/// Cloning is cheap: the underlying `reqwest::Client`, rate limiter and
/// concurrency semaphore are shared.
#[derive(Clone)]
pub struct AsanaClient {
    http: Client,
    base_url: String,
    pat: String,
    limiter: Arc<RateLimiter>,
    semaphore: Arc<Semaphore>,
}

impl fmt::Debug for AsanaClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsanaClient")
            .field("base_url", &self.base_url)
            .field("pat", &"[REDACTED]")
            .finish()
    }
}

impl AsanaClient {
    /// Creates a client against the production API.
    pub fn new(pat: impl Into<String>) -> Result<Self, ApiError> {
        Self::with_base_url(pat, BASE_URL)
    }

    /// Creates a client against an alternative base URL (used by tests).
    pub fn with_base_url(
        pat: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<Self, ApiError> {
        let http = Client::builder()
            .user_agent(concat!("asana-rs/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base_url: base_url.into(),
            pat: pat.into(),
            limiter: Arc::new(RateLimiter::new(REQUESTS_PER_MINUTE, BURST)),
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENCY)),
        })
    }

    /// Base URL this client talks to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    // ----------------------------------------------------------------- GETs

    /// `GET /users/me`.
    pub async fn me(&self) -> Result<User, ApiError> {
        self.get_json("/users/me", &[]).await
    }

    /// `GET /workspaces`.
    pub async fn workspaces(&self) -> Result<Vec<Workspace>, ApiError> {
        self.get_paginated("/workspaces", &[("opt_fields", "name,is_organization")])
            .await
    }

    /// `GET /workspaces/{gid}/users`.
    pub async fn users(&self, workspace_gid: &str) -> Result<Vec<User>, ApiError> {
        let path = format!("/workspaces/{workspace_gid}/users");
        self.get_paginated(&path, &[("opt_fields", "name,email")])
            .await
    }

    /// `GET /workspaces/{gid}/projects`, archived projects excluded.
    ///
    /// The endpoint declares a boolean `archived` filter, which is more
    /// trustworthy than the response: it is typed as `ProjectCompact`, whose
    /// schema does not declare `archived` or `color` even though `opt_fields`
    /// can return them.
    pub async fn projects(&self, workspace_gid: &str) -> Result<Vec<Project>, ApiError> {
        let path = format!("/workspaces/{workspace_gid}/projects");
        self.get_paginated(
            &path,
            &[
                ("archived", "false"),
                ("opt_fields", "name,color,archived,modified_at"),
            ],
        )
        .await
    }

    /// `GET /projects/{gid}/sections`.
    pub async fn sections(&self, project_gid: &str) -> Result<Vec<Section>, ApiError> {
        let path = format!("/projects/{project_gid}/sections");
        self.get_paginated(&path, &[("opt_fields", "name")]).await
    }

    /// `GET /projects/{gid}/tasks` using the list preset.
    pub async fn project_tasks(&self, project_gid: &str) -> Result<Vec<Task>, ApiError> {
        let path = format!("/projects/{project_gid}/tasks");
        // A large project can hold thousands of tasks; walking every page would
        // stall the sync for minutes. The list is a working set, not an export.
        self.get_paginated_max(&path, &[("opt_fields", TASK_LIST_FIELDS)], MAX_TASK_PAGES)
            .await
    }

    /// `GET /tasks/{gid}` using the detail preset.
    pub async fn task(&self, task_gid: &str) -> Result<Task, ApiError> {
        let path = format!("/tasks/{task_gid}");
        self.get_json(&path, &[("opt_fields", TASK_DETAIL_FIELDS)])
            .await
    }

    /// `GET /tasks/{gid}/subtasks` using the list preset.
    pub async fn subtasks(&self, task_gid: &str) -> Result<Vec<Task>, ApiError> {
        let path = format!("/tasks/{task_gid}/subtasks");
        self.get_paginated(&path, &[("opt_fields", TASK_LIST_FIELDS)])
            .await
    }

    /// `GET /users/{gid}/user_task_list`.
    pub async fn user_task_list(
        &self,
        user_gid: &str,
        workspace_gid: &str,
    ) -> Result<UserTaskList, ApiError> {
        let path = format!("/users/{user_gid}/user_task_list");
        self.get_json(&path, &[("workspace", workspace_gid)]).await
    }

    /// `GET /user_task_lists/{gid}/tasks` using the list preset.
    pub async fn user_task_list_tasks(
        &self,
        user_task_list_gid: &str,
    ) -> Result<Vec<Task>, ApiError> {
        let path = format!("/user_task_lists/{user_task_list_gid}/tasks");
        self.get_paginated_max(&path, &[("opt_fields", TASK_LIST_FIELDS)], MAX_TASK_PAGES)
            .await
    }

    // -------------------------------------------------------------- inbox

    /// opt_fields the notifications endpoint accepts.
    ///
    /// Unlike most endpoints this one publishes an enum rather than free text, so
    /// granular paths such as story.text are rejected; story arrives whole.
    pub const NOTIFICATION_FIELDS: &'static str = "created_at,created_by,created_by.name,is_read,priority_classification,story,story_resource_subtype,work_objects,work_objects.name";

    /// `GET /users/{gid}/notifications` for one workspace.
    ///
    /// Returns the user's active, unarchived Inbox notifications, newest first.
    /// The endpoint is scoped to the authenticated user, so `user_gid` is
    /// normally the id of `me`.
    pub async fn notifications(
        &self,
        user_gid: &str,
        workspace_gid: &str,
    ) -> Result<Vec<Notification>, ApiError> {
        let path = format!("/users/{user_gid}/notifications");
        // One page is what the pane can show; walking a 300-item history on every
        // poll would stall the engine and burn the rate limit.
        self.get_paginated_max(
            &path,
            &[
                ("workspace", workspace_gid),
                ("opt_fields", Self::NOTIFICATION_FIELDS),
            ],
            1,
        )
        .await
    }

    /// opt_fields for a workspace custom field: name, type and its options.
    pub const CUSTOM_FIELD_FIELDS: &'static str =
        "name,type,enum_options.gid,enum_options.name,enum_options.color";

    /// `GET /workspaces/{gid}/custom_fields`.
    ///
    /// A task payload only carries the selected value; this is where the options
    /// to choose from come from.
    pub async fn custom_fields(
        &self,
        workspace_gid: &str,
    ) -> Result<Vec<CustomFieldDefinition>, ApiError> {
        let path = format!("/workspaces/{workspace_gid}/custom_fields");
        self.get_paginated(&path, &[("opt_fields", Self::CUSTOM_FIELD_FIELDS)])
            .await
    }

    /// `GET /projects/{gid}/custom_field_settings`.
    ///
    /// Project-local fields live here, not in the workspace list, so the drawer
    /// needs both to make every chip editable.
    pub async fn project_custom_fields(
        &self,
        project_gid: &str,
    ) -> Result<Vec<CustomFieldSetting>, ApiError> {
        let path = format!("/projects/{project_gid}/custom_field_settings");
        self.get_paginated(
            &path,
            &[
                (
                    "opt_fields",
                    "custom_field.gid,custom_field.name,custom_field.type,                     custom_field.enum_options.gid,custom_field.enum_options.name,                     custom_field.enum_options.color",
                ),
            ],
        )
        .await
    }

    /// Marks notifications read (`read`) or unread, reporting the gids that failed.
    pub async fn mark_notifications(
        &self,
        user_gid: &str,
        workspace_gid: &str,
        notification_gids: &[String],
        read: bool,
    ) -> Result<MarkNotificationsResult, ApiError> {
        let action = if read { "markRead" } else { "markUnread" };
        let path = format!("/users/{user_gid}/notifications/{action}");
        let body = serde_json::json!({
            "data": { "workspace": workspace_gid, "notification_gids": notification_gids }
        });
        let text = self
            .send(
                Method::POST,
                &path,
                &[("opt_fields", "failed_gids")],
                Some(&body),
            )
            .await?;
        let envelope: DataEnvelope<MarkNotificationsResult> =
            serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                message: format!("expected failed_gids: {err}"),
            })?;
        Ok(envelope.data)
    }

    // --------------------------------------------------------------- events

    /// Fetches one `/events` page for a resource.
    ///
    /// Pass `None` on the first call: Asana answers `412` with a fresh token,
    /// which surfaces as `ApiError::Sync(SyncError::TokenExpired { .. })`. The
    /// caller stores `fresh_token` and calls again with `Some(token)`.
    pub async fn get_events(
        &self,
        resource_gid: &str,
        sync_token: Option<&str>,
    ) -> Result<EventsPage, ApiError> {
        let mut query: Vec<(&str, &str)> = vec![
            ("resource", resource_gid),
            (
                "opt_fields",
                "action,resource,parent,created_at,user,change.field",
            ),
        ];
        if let Some(token) = sync_token {
            query.push(("sync", token));
        }

        let text = self.send(Method::GET, "/events", &query, None).await?;
        let envelope: EventsEnvelope =
            serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                message: format!("expected an events page: {err}"),
            })?;
        let sync = envelope.sync.ok_or_else(|| ApiError::Malformed {
            message: "events page did not include a sync token".to_string(),
        })?;
        Ok(EventsPage {
            events: envelope.data,
            sync,
            has_more: envelope.has_more,
        })
    }

    // -------------------------------------------------------------- writes

    /// Moves a task into a section, adding the project first when needed.
    ///
    /// All write bodies use Asana's `{"data": { ... }}` envelope. User task
    /// lists have no sections, so moving inside one is rejected.
    pub async fn move_task_to_section(
        &self,
        task_gid: &str,
        container: ContainerKind,
        container_gid: &str,
        target_project_gid: &str,
        target_section_gid: &str,
    ) -> Result<(), ApiError> {
        match container {
            ContainerKind::UserTaskList => Err(ApiError::InvalidRequest {
                message: "user task lists have no sections; add the task to a project first"
                    .to_string(),
            }),
            ContainerKind::Project if container_gid == target_project_gid => {
                let path = format!("/sections/{target_section_gid}/addTask");
                let body = serde_json::json!({ "data": { "task": task_gid } });
                self.send(Method::POST, &path, &[], Some(&body)).await?;
                Ok(())
            }
            ContainerKind::Project => {
                let path = format!("/tasks/{task_gid}/addProject");
                let body = serde_json::json!({
                    "data": { "project": target_project_gid, "section": target_section_gid }
                });
                self.send(Method::POST, &path, &[], Some(&body)).await?;
                Ok(())
            }
        }
    }

    /// Creates a task, or a subtask when `parent` is set.
    pub async fn create_task(&self, task: &NewTask) -> Result<Task, ApiError> {
        let mut data = serde_json::Map::new();
        data.insert("name".to_string(), Value::String(task.name.clone()));
        if !task.projects.is_empty() {
            data.insert(
                "projects".to_string(),
                Value::Array(task.projects.iter().cloned().map(Value::String).collect()),
            );
        }
        // `memberships` is declared on TaskBase with readOnly set, yet its
        // description calls it create-only and the way to place a new task in a
        // section. It only makes sense with a project to home it, so a section
        // without one is dropped rather than sent with an empty project gid.
        if let (Some(section), Some(project)) = (&task.section, task.projects.first()) {
            data.insert(
                "memberships".to_string(),
                serde_json::json!([{ "project": project, "section": section }]),
            );
        }
        if let Some(notes) = &task.notes {
            data.insert("notes".to_string(), Value::String(notes.clone()));
        }
        if let Some(due) = &task.due {
            due.apply(&mut data);
        }
        if let Some(assignee) = &task.assignee {
            data.insert("assignee".to_string(), Value::String(assignee.clone()));
        }
        if let Some(workspace) = &task.workspace {
            data.insert("workspace".to_string(), Value::String(workspace.clone()));
        }

        let path = match &task.parent {
            Some(parent) => format!("/tasks/{parent}/subtasks"),
            None => "/tasks".to_string(),
        };
        let body = serde_json::json!({ "data": Value::Object(data) });
        let text = self
            .send(
                Method::POST,
                &path,
                &[("opt_fields", TASK_DETAIL_FIELDS)],
                Some(&body),
            )
            .await?;
        let envelope: DataEnvelope<Task> =
            serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                message: format!("expected the created task: {err}"),
            })?;
        Ok(envelope.data)
    }

    /// Patches an existing task.
    pub async fn update_task(&self, task_gid: &str, patch: TaskPatch) -> Result<Task, ApiError> {
        let path = format!("/tasks/{task_gid}");
        let body = serde_json::json!({ "data": patch.into_body() });
        // Asana exposes PUT on /tasks/{task_gid}; PATCH answers
        // "No matching route for request" (HTTP 404).
        let text = self
            .send(
                Method::PUT,
                &path,
                &[("opt_fields", TASK_DETAIL_FIELDS)],
                Some(&body),
            )
            .await?;
        let envelope: DataEnvelope<Task> =
            serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                message: format!("expected the updated task: {err}"),
            })?;
        Ok(envelope.data)
    }

    /// Posts a comment on a task.
    pub async fn add_comment(&self, task_gid: &str, text: &str) -> Result<Story, ApiError> {
        let path = format!("/tasks/{task_gid}/stories");
        let body = serde_json::json!({ "data": { "text": text } });
        let response = self
            .send(
                Method::POST,
                &path,
                &[(
                    "opt_fields",
                    "text,html_text,resource_subtype,created_at,created_by.name",
                )],
                Some(&body),
            )
            .await?;
        let envelope: DataEnvelope<Story> =
            serde_json::from_str(&response).map_err(|err| ApiError::Malformed {
                message: format!("expected the created story: {err}"),
            })?;
        Ok(envelope.data)
    }

    /// Lists the stories of a task.
    pub async fn stories(&self, task_gid: &str) -> Result<Vec<Story>, ApiError> {
        let path = format!("/tasks/{task_gid}/stories");
        self.get_paginated(
            &path,
            &[(
                "opt_fields",
                "text,html_text,resource_subtype,created_at,created_by.name",
            )],
        )
        .await
    }

    // ------------------------------------------------------------ plumbing

    /// GETs a single resource and unwraps its `data` envelope.
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, ApiError> {
        let text = self.send(Method::GET, path, query, None).await?;
        let envelope: DataEnvelope<T> =
            serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                message: format!("expected a data envelope: {err}"),
            })?;
        Ok(envelope.data)
    }

    /// GETs every page of a collection, following `next_page.offset`.
    pub async fn get_paginated<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<T>, ApiError> {
        self.get_paginated_max(path, query, MAX_PAGES).await
    }

    /// GETs at most `max_pages` pages: enough to paint a pane without walking an
    /// unbounded history.
    pub async fn get_paginated_max<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        max_pages: usize,
    ) -> Result<Vec<T>, ApiError> {
        let mut items: Vec<T> = Vec::new();
        let limit = PAGE_LIMIT.to_string();
        let mut next: Option<String> = None;

        for page in 0..max_pages {
            let text = match next.take() {
                Some(url) => self.send(Method::GET, &url, &[], None).await?,
                None => {
                    let mut request_query: Vec<(&str, &str)> = query.to_vec();
                    request_query.push(("limit", limit.as_str()));
                    self.send(Method::GET, path, &request_query, None).await?
                }
            };

            let envelope: DataEnvelope<Vec<T>> =
                serde_json::from_str(&text).map_err(|err| ApiError::Malformed {
                    message: format!("expected a paginated envelope on page {page}: {err}"),
                })?;
            items.extend(envelope.data);

            match envelope.next_page {
                Some(next_page) => {
                    // Asana's `path` already carries the query parameters
                    // (`limit` and `offset`), so appending an offset again would
                    // send the parameter twice and confuse stricter servers.
                    let target = match next_page.path.filter(|value| !value.is_empty()) {
                        // Trust `path` as-is, but repair a truncated one: a path
                        // without `offset` would otherwise re-fetch the same page.
                        Some(mut path) => {
                            if !path.contains("offset=") && !next_page.offset.is_empty() {
                                let separator = if path.contains('?') { '&' } else { '?' };
                                path.push_str(&format!("{separator}offset={}", next_page.offset));
                            }
                            path
                        }
                        // No path to follow: rebuild one, and keep the caller's
                        // own query. Dropping it would paginate into an
                        // unfiltered list with a different field selection.
                        None if !next_page.offset.is_empty() => {
                            let mut url = reqwest::Url::parse(&format!("{}{path}", self.base_url))
                                .map_err(|err| ApiError::Malformed {
                                    message: format!("could not build a next-page URL: {err}"),
                                })?;
                            {
                                let mut pairs = url.query_pairs_mut();
                                for (key, value) in query {
                                    pairs.append_pair(key, value);
                                }
                                pairs.append_pair("limit", &limit);
                                pairs.append_pair("offset", &next_page.offset);
                            }
                            url.to_string()
                        }
                        None => return Ok(items),
                    };
                    next = Some(target);
                }
                None => return Ok(items),
            }
        }

        // The cap is a working-set limit, not a failure: return what we have.
        // Erroring here made every large project's refresh fail outright.
        tracing::debug!(
            path,
            pages = max_pages,
            items = items.len(),
            "pagination truncated at the page cap"
        );
        Ok(items)
    }

    /// Sends one request, applying rate limiting, retries and error mapping.
    async fn send(
        &self,
        method: Method,
        path_or_url: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<String, ApiError> {
        let url = if path_or_url.starts_with("http") {
            path_or_url.to_string()
        } else {
            format!("{}{}", self.base_url, path_or_url)
        };
        let idempotent = method != Method::POST;
        let mut attempt: u32 = 0;

        loop {
            let started = Instant::now();
            self.limiter.acquire().await;
            let permit = self
                .semaphore
                .clone()
                .acquire_owned()
                .await
                .expect("semaphore is never closed");

            let mut request = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(&self.pat);
            if !query.is_empty() {
                request = request.query(query);
            }
            if let Some(body) = body {
                request = request.json(body);
            }

            let response = request.send().await;
            drop(permit);

            let response = match response {
                Ok(response) => response,
                Err(err) => {
                    if idempotent && (err.is_timeout() || err.is_connect()) && attempt < MAX_RETRIES
                    {
                        attempt += 1;
                        warn!(method = %method, url = %url, attempt, error = %err, "transport failure; retrying");
                        tokio::time::sleep(backoff(attempt)).await;
                        continue;
                    }
                    warn!(method = %method, url = %url, attempt, error = %err, "transport failure; giving up");
                    return Err(ApiError::Transport(err));
                }
            };

            let status = response.status();
            if status.is_success() {
                let text = response.text().await?;
                debug!(
                    %status,
                    method = %method,
                    attempt,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    url = %url,
                    "asana request ok"
                );
                return Ok(text);
            }

            let retry_after = retry_after(&response);
            let text = response.text().await.unwrap_or_default();
            // A tokenless `/events` call answers 412 by design: that 412 carries the
            // first sync token, so it is the handshake rather than a failure.
            let sync_handshake = status == StatusCode::PRECONDITION_FAILED
                && !query.iter().any(|(key, _)| *key == "sync");
            if sync_handshake {
                debug!(url = %url, "sync handshake answered with a fresh token");
            } else {
                tracing::warn!(
                    method = %method,
                    url = %url,
                    status = status.as_u16(),
                    body = %text.chars().take(400).collect::<String>(),
                    "asana responded with an error"
                );
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(ApiError::RateLimited { retry_after });
                }
                let delay = retry_after.mul_f64(2f64.powi(attempt as i32 - 1));
                warn!(?delay, "rate limited by Asana; backing off");
                tokio::time::sleep(delay).await;
                continue;
            }

            if status == StatusCode::PRECONDITION_FAILED {
                return Err(ApiError::Sync(parse_sync_error(&text)?));
            }

            if status.is_server_error() {
                if idempotent && attempt < MAX_RETRIES {
                    attempt += 1;
                    warn!(%status, attempt, "server error; retrying");
                    tokio::time::sleep(backoff(attempt)).await;
                    continue;
                }
                return Err(ApiError::Asana {
                    status: status.as_u16(),
                    errors: parse_errors(&text),
                });
            }

            return Err(map_client_error(status, &text));
        }
    }
}

#[derive(Debug, Deserialize)]
struct EventsEnvelope {
    #[serde(default)]
    data: Vec<Event>,
    #[serde(default)]
    sync: Option<String>,
    #[serde(default)]
    has_more: bool,
}

fn map_client_error(status: StatusCode, body: &str) -> ApiError {
    match status {
        StatusCode::UNAUTHORIZED => ApiError::Unauthorized,
        StatusCode::FORBIDDEN => ApiError::Forbidden {
            message: first_message(body),
        },
        StatusCode::NOT_FOUND => ApiError::NotFound {
            message: first_message(body),
        },
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => ApiError::InvalidRequest {
            message: first_message(body),
        },
        other => ApiError::Asana {
            status: other.as_u16(),
            errors: parse_errors(body),
        },
    }
}

fn parse_errors(body: &str) -> Vec<AsanaErrorDetail> {
    #[derive(Deserialize)]
    struct ErrorsEnvelope {
        #[serde(default)]
        errors: Vec<AsanaErrorDetail>,
    }
    serde_json::from_str::<ErrorsEnvelope>(body)
        .map(|envelope| envelope.errors)
        .unwrap_or_default()
}

fn first_message(body: &str) -> String {
    parse_errors(body)
        .first()
        .map(|detail| detail.message.clone())
        .unwrap_or_else(|| body.chars().take(200).collect())
}

fn parse_sync_error(body: &str) -> Result<SyncError, ApiError> {
    #[derive(Deserialize)]
    struct SyncEnvelope {
        #[serde(default)]
        sync: Option<String>,
    }
    let envelope: SyncEnvelope = serde_json::from_str(body).map_err(|err| ApiError::Malformed {
        message: format!("412 response was not JSON: {err}"),
    })?;
    match envelope.sync {
        Some(token) if !token.is_empty() => Ok(SyncError::TokenExpired { fresh_token: token }),
        _ => Err(ApiError::Malformed {
            message: "412 response did not include a sync token".to_string(),
        }),
    }
}

fn retry_after(response: &Response) -> Duration {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(Duration::from_secs_f64)
        .unwrap_or(Duration::from_secs(1))
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs_f64(0.25 * 2f64.powi(attempt as i32))
}

/// Token bucket shared by every request made through one client.
struct RateLimiter {
    rate_per_second: f64,
    burst: f64,
    state: Mutex<Bucket>,
}

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    fn new(per_minute: f64, burst: f64) -> Self {
        Self {
            rate_per_second: per_minute / 60.0,
            burst,
            state: Mutex::new(Bucket {
                tokens: burst,
                last: Instant::now(),
            }),
        }
    }

    async fn acquire(&self) {
        loop {
            let wait = {
                let mut state = self.state.lock().await;
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(state.last).as_secs_f64();
                state.last = now;
                state.tokens = (state.tokens + elapsed * self.rate_per_second).min(self.burst);
                if state.tokens >= 1.0 {
                    state.tokens -= 1.0;
                    None
                } else {
                    Some(Duration::from_secs_f64(
                        (1.0 - state.tokens) / self.rate_per_second,
                    ))
                }
            };

            match wait {
                None => return,
                Some(delay) => tokio::time::sleep(delay).await,
            }
        }
    }
}
