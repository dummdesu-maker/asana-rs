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
use crate::models::{DataEnvelope, Event, Project, Section, Task, User, UserTaskList, Workspace};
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

    /// `GET /workspaces/{gid}/projects`.
    pub async fn projects(&self, workspace_gid: &str) -> Result<Vec<Project>, ApiError> {
        let path = format!("/workspaces/{workspace_gid}/projects");
        self.get_paginated(&path, &[("opt_fields", "name,color,archived")])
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
        self.get_paginated(&path, &[("opt_fields", TASK_LIST_FIELDS)])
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
        self.get_paginated(&path, &[("opt_fields", TASK_LIST_FIELDS)])
            .await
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
        let mut items: Vec<T> = Vec::new();
        let limit = PAGE_LIMIT.to_string();
        let mut next: Option<String> = None;

        for page in 0..MAX_PAGES {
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
                Some(next_page) if !next_page.offset.is_empty() => {
                    let base = next_page.path.as_deref().unwrap_or(path);
                    let separator = if base.contains('?') { '&' } else { '?' };
                    next = Some(format!("{base}{separator}offset={}", next_page.offset));
                }
                _ => return Ok(items),
            }
        }

        Err(ApiError::Malformed {
            message: format!("pagination exceeded {MAX_PAGES} pages"),
        })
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
                        warn!(attempt, error = %err, "transport failure; retrying");
                        tokio::time::sleep(backoff(attempt)).await;
                        continue;
                    }
                    return Err(ApiError::Transport(err));
                }
            };

            let status = response.status();
            if status.is_success() {
                let text = response.text().await?;
                debug!(%status, url = %url, "asana request ok");
                return Ok(text);
            }

            let retry_after = retry_after(&response);
            let text = response.text().await.unwrap_or_default();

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
        StatusCode::NOT_FOUND => ApiError::NotFound,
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
