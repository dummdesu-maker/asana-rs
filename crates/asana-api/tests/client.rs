//! Transport-level behaviour of `AsanaClient` (SPEC4 section 6, Milestone 1).

use std::time::Duration;

use asana_api::{ApiError, AsanaClient, ContainerKind, SyncError};
use serde_json::json;
use wiremock::matchers::{body_json, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> AsanaClient {
    AsanaClient::with_base_url("pat-test", server.uri()).expect("client builds")
}

#[tokio::test]
async fn unwraps_the_data_envelope() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "gid": "1200", "name": "Ada Lovelace", "email": "ada@example.com" }
        })))
        .mount(&server)
        .await;

    let me = client(&server).me().await.expect("request succeeds");
    assert_eq!(me.gid, "1200");
    assert_eq!(me.name.as_deref(), Some("Ada Lovelace"));
}

#[tokio::test]
async fn follows_offset_pagination() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .and(query_param("offset", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "t2", "name": "Second" }],
            "next_page": null
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "t1", "name": "First" }],
            "next_page": { "offset": "page-2", "path": "/projects/1/tasks?limit=100" }
        })))
        .mount(&server)
        .await;

    let tasks = client(&server)
        .project_tasks("1")
        .await
        .expect("paginated request succeeds");
    let gids: Vec<&str> = tasks.iter().map(|task| task.gid.as_str()).collect();
    assert_eq!(gids, vec!["t1", "t2"]);
}

/// Asana's `next_page.path` already contains `limit` and `offset`; the client
/// must use it verbatim instead of appending a second offset.
#[tokio::test]
async fn uses_the_next_page_path_verbatim() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .and(query_param("offset", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "t2", "name": "Second" }],
            "next_page": null
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "t1", "name": "First" }],
            "next_page": {
                "offset": "page-2",
                "path": "/projects/1/tasks?limit=100&offset=page-2"
            }
        })))
        .mount(&server)
        .await;

    let tasks = client(&server)
        .project_tasks("1")
        .await
        .expect("paginated request succeeds");
    assert_eq!(tasks.len(), 2);

    let requests = server.received_requests().await.expect("requests recorded");
    let second = requests[1].url.query().expect("query string");
    assert_eq!(
        second.matches("offset=").count(),
        1,
        "offset must be sent once, got {second}"
    );
    assert_eq!(
        second.matches("limit=").count(),
        1,
        "limit must be sent once, got {second}"
    );
}

#[tokio::test]
async fn pagination_requests_one_hundred_per_page() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .and(query_param("limit", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .mount(&server)
        .await;

    client(&server).project_tasks("1").await.expect("ok");

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 1);
    let url = requests[0].url.as_str();
    assert!(url.contains("limit=100"), "expected limit=100 in {url}");
    assert!(url.contains("opt_fields="), "expected opt_fields in {url}");
}

/// The task list is a working set, not an export: two full pages are returned
/// as success even when Asana advertises a third page.
#[tokio::test]
async fn pagination_cap_returns_the_working_set_instead_of_failing() {
    let server = MockServer::start().await;
    let page = |prefix: &str, next: serde_json::Value| {
        json!({
            "data": (0..100)
                .map(|index| json!({
                    "gid": format!("{prefix}-{index}"),
                    "name": format!("{prefix} {index}")
                }))
                .collect::<Vec<_>>(),
            "next_page": next
        })
    };

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .and(query_param("offset", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            "second",
            json!({
                "offset": "page-3",
                "path": "/projects/1/tasks?limit=100&offset=page-3"
            }),
        )))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/1/tasks"))
        .and(query_param_is_missing("offset"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            "first",
            json!({
                "offset": "page-2",
                "path": "/projects/1/tasks?limit=100&offset=page-2"
            }),
        )))
        .mount(&server)
        .await;

    let tasks = client(&server)
        .project_tasks("1")
        .await
        .expect("the page cap must return rows, not an error");
    assert_eq!(tasks.len(), 200, "two pages of one hundred");

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 2, "the third page must not be requested");
    assert!(
        requests
            .iter()
            .all(|request| request.url.path() == "/projects/1/tasks")
    );
}

#[tokio::test]
async fn retries_a_429_then_succeeds() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_json(json!({ "errors": [{ "message": "slow down" }] })),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": { "gid": "1" } })))
        .mount(&server)
        .await;

    let me = client(&server).me().await.expect("retry succeeds");
    assert_eq!(me.gid, "1");

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 2, "expected one retry");
}

#[tokio::test]
async fn surfaces_rate_limit_after_exhausting_retries() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_json(json!({ "errors": [{ "message": "slow down" }] })),
        )
        .mount(&server)
        .await;

    let result = client(&server).me().await;
    assert!(
        matches!(result, Err(ApiError::RateLimited { .. })),
        "got {result:?}"
    );

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 4, "initial attempt plus three retries");
}

#[tokio::test]
async fn initial_sync_token_arrives_as_412() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("resource", "777"))
        .respond_with(ResponseTemplate::new(412).set_body_json(json!({
            "errors": [{ "message": "Sync token invalid or too old." }],
            "sync": "initial-token"
        })))
        .mount(&server)
        .await;

    let result = client(&server).get_events("777", None).await;
    match result {
        Err(ApiError::Sync(SyncError::TokenExpired { fresh_token })) => {
            assert_eq!(fresh_token, "initial-token");
        }
        other => panic!("expected a fresh sync token, got {other:?}"),
    }
}

#[tokio::test]
async fn events_page_reports_sync_and_has_more() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "cursor-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "action": "changed",
                "resource": { "gid": "t1", "resource_type": "task" },
                "created_at": "2026-11-25T00:00:00.000Z"
            }],
            "sync": "cursor-2",
            "has_more": true
        })))
        .mount(&server)
        .await;

    let page = client(&server)
        .get_events("777", Some("cursor-1"))
        .await
        .expect("events page");
    assert_eq!(page.sync, "cursor-2");
    assert!(page.has_more);
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].task_gid(), Some("t1"));
}

#[tokio::test]
async fn unauthorized_is_not_retried_and_clears_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "errors": [{ "message": "Not Authorized" }]
        })))
        .mount(&server)
        .await;

    let result = client(&server).me().await;
    assert!(
        matches!(result, Err(ApiError::Unauthorized)),
        "got {result:?}"
    );
    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 1);
    assert!(result.unwrap_err().clears_credentials());
}

#[tokio::test]
async fn forbidden_keeps_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/projects/9/tasks"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "errors": [{ "message": "You do not have access to this project" }]
        })))
        .mount(&server)
        .await;

    let result = client(&server).project_tasks("9").await;
    match result {
        Err(error @ ApiError::Forbidden { .. }) => {
            assert!(!error.clears_credentials(), "403 must never clear the PAT");
        }
        other => panic!("expected Forbidden, got {other:?}"),
    }
}

#[tokio::test]
async fn invalid_request_surfaces_the_asana_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "errors": [{ "message": "due_on must not be combined with due_at" }]
        })))
        .mount(&server)
        .await;

    match client(&server).me().await {
        Err(ApiError::InvalidRequest { message }) => {
            assert!(message.contains("due_on"), "got {message}");
        }
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[tokio::test]
async fn a_failed_post_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sections/2/addTask"))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({
            "errors": [{ "message": "boom" }]
        })))
        .mount(&server)
        .await;

    let result = client(&server)
        .move_task_to_section("1", ContainerKind::Project, "9", "9", "2")
        .await;
    assert!(result.is_err(), "expected an error");

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 1, "POST must not be retried on 5xx");
}

#[tokio::test]
async fn moving_within_a_project_uses_the_data_envelope() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/sections/2/addTask"))
        .and(body_json(json!({ "data": { "task": "1" } })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": {} })))
        .mount(&server)
        .await;

    client(&server)
        .move_task_to_section("1", ContainerKind::Project, "9", "9", "2")
        .await
        .expect("move succeeds");
}

#[tokio::test]
async fn moving_across_projects_adds_the_project_first() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tasks/1/addProject"))
        .and(body_json(json!({
            "data": { "project": "9", "section": "2" }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": {} })))
        .mount(&server)
        .await;

    client(&server)
        .move_task_to_section("1", ContainerKind::Project, "3", "9", "2")
        .await
        .expect("move succeeds");
}

#[tokio::test]
async fn user_task_lists_have_no_sections() {
    let server = MockServer::start().await;
    let result = client(&server)
        .move_task_to_section("1", ContainerKind::UserTaskList, "utl", "9", "2")
        .await;
    assert!(
        matches!(result, Err(ApiError::InvalidRequest { .. })),
        "got {result:?}"
    );
    assert!(
        server
            .received_requests()
            .await
            .expect("requests")
            .is_empty()
    );
}
#[tokio::test]
async fn updating_a_task_uses_put_and_only_sends_changed_fields() {
    let server = MockServer::start().await;

    Mock::given(method("PUT"))
        .and(path("/tasks/t1"))
        .and(body_json(
            json!({ "data": { "assignee": serde_json::Value::Null } }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "gid": "t1", "name": "Task 1", "completed": false }
        })))
        .mount(&server)
        .await;

    let task = client(&server)
        .update_task(
            "t1",
            asana_api::TaskPatch {
                assignee: Some(None),
                ..Default::default()
            },
        )
        .await
        .expect("update succeeds");
    assert_eq!(task.gid, "t1");

    let requests = server.received_requests().await.expect("requests recorded");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].method,
        wiremock::http::Method::PUT,
        "Asana only routes PUT on /tasks/{{gid}}"
    );
}

/// Older Asana responses could omit the next-page path. Rebuilding the URL must
/// keep the caller's query, or page two asks for a different list.
#[tokio::test]
async fn a_next_page_without_a_path_keeps_the_original_query() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/workspaces/w1/projects"))
        .and(query_param("offset", "page-2"))
        .and(query_param("archived", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "p2", "name": "Second" }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces/w1/projects"))
        .and(query_param("limit", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "p1", "name": "First" }],
            "next_page": { "offset": "page-2" }
        })))
        .mount(&server)
        .await;

    let projects = client(&server)
        .projects("w1")
        .await
        .expect("paginated projects");
    let gids: Vec<&str> = projects
        .iter()
        .map(|project| project.gid.as_str())
        .collect();
    assert_eq!(gids, vec!["p1", "p2"]);

    let requests = server.received_requests().await.expect("requests");
    let second = requests[1].url.query().expect("query string");
    for expected in [
        "archived=false",
        "offset=page-2",
        "limit=100",
        "opt_fields=",
    ] {
        assert!(
            second.contains(expected),
            "rebuilt next-page URL lost {expected}: {second}"
        );
    }
}

/// The sidebar list asks the server to exclude archived projects; it must not
/// depend on an opt-in field the compact response schema does not declare.
#[tokio::test]
async fn listing_projects_filters_archived_server_side() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/workspaces/w1/projects"))
        .and(query_param("archived", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "p1", "name": "Roadmap", "color": "dark-green" }]
        })))
        .mount(&server)
        .await;

    let projects = client(&server).projects("w1").await.expect("projects");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].gid, "p1");

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .url
            .query_pairs()
            .any(|(key, value)| key == "archived" && value == "false"),
        "expected archived=false in {}",
        requests[0].url
    );
}

/// An expired token is answered with a 412 that carries the replacement, exactly
/// like the initial handshake.
#[tokio::test]
async fn an_expired_token_is_answered_with_a_fresh_one() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "stale"))
        .respond_with(ResponseTemplate::new(412).set_body_json(json!({
            "errors": [{ "message": "Sync token invalid or too old." }],
            "sync": "fresh-token"
        })))
        .mount(&server)
        .await;

    match client(&server).get_events("777", Some("stale")).await {
        Err(ApiError::Sync(SyncError::TokenExpired { fresh_token })) => {
            assert_eq!(fresh_token, "fresh-token");
        }
        other => panic!("expected a replacement token, got {other:?}"),
    }
}

/// Retry-After is honoured, not guessed: the retry waits as long as Asana asked.
///
/// Real time on purpose: a paused clock lets the runtime advance while the HTTP
/// exchange is still pending, which trips reqwest's own timeout instead of
/// testing the backoff.
#[tokio::test]
async fn a_429_waits_out_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0.5")
                .set_body_json(json!({ "errors": [{ "message": "slow down" }] })),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": { "gid": "1" } })))
        .mount(&server)
        .await;

    let started = tokio::time::Instant::now();
    let me = client(&server).me().await.expect("retry succeeds");
    assert_eq!(me.gid, "1");
    assert!(
        started.elapsed() >= Duration::from_millis(400),
        "Retry-After was ignored: elapsed {:?}",
        started.elapsed()
    );
}

/// The Inbox list: one page, the enum opt_fields the endpoint requires, and the
/// fields the shell renders.
#[tokio::test]
async fn lists_the_users_inbox_notifications() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/me/notifications"))
        .and(query_param("workspace", "w1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "n1",
                "created_at": "2026-11-25T10:00:00.000Z",
                "is_read": false,
                "story_resource_subtype": "comment_added",
                "created_by": { "gid": "u2", "name": "Marco" },
                "work_objects": [{ "gid": "t1", "resource_type": "task", "name": "Ship it" }],
                "story": { "gid": "st1", "resource_subtype": "comment_added", "text": "looks good" }
            }]
        })))
        .mount(&server)
        .await;

    let items = client(&server)
        .notifications("me", "w1")
        .await
        .expect("inbox page");
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.gid, "n1");
    assert!(!item.is_read);
    assert_eq!(
        item.story_resource_subtype.as_deref(),
        Some("comment_added")
    );
    assert_eq!(
        item.created_by
            .as_ref()
            .and_then(|actor| actor.name.as_deref()),
        Some("Marco")
    );
    assert_eq!(
        item.work_objects
            .first()
            .and_then(|work| work.name.as_deref()),
        Some("Ship it")
    );
    assert_eq!(
        item.story.as_ref().and_then(|story| story.text.as_deref()),
        Some("looks good")
    );

    let requests = server.received_requests().await.expect("requests");
    let fields = requests[0]
        .url
        .query_pairs()
        .find(|(key, _)| key == "opt_fields")
        .map(|(_, value)| value.to_string())
        .expect("opt_fields");
    assert!(
        fields.contains("work_objects.name") && fields.contains("story_resource_subtype"),
        "the enum opt_fields must be requested verbatim: {fields}"
    );
    assert!(
        !fields.contains("story.text"),
        "this endpoint rejects granular story fields: {fields}"
    );
}

/// Marking read posts the documented envelope and surfaces failed gids.
#[tokio::test]
async fn marking_notifications_read_reports_failed_gids() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/users/me/notifications/markRead"))
        .and(body_json(json!({
            "data": { "workspace": "w1", "notification_gids": ["n1", "n2"] }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "failed_gids": ["n2"] }
        })))
        .mount(&server)
        .await;

    let result = client(&server)
        .mark_notifications("me", "w1", &["n1".to_string(), "n2".to_string()], true)
        .await
        .expect("mark read");
    assert_eq!(result.failed_gids, vec!["n2".to_string()]);
}

/// Unread is a different action, not a flag on the same route.
#[tokio::test]
async fn marking_notifications_unread_uses_mark_unread() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/users/me/notifications/markUnread"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "failed_gids": [] }
        })))
        .mount(&server)
        .await;

    let result = client(&server)
        .mark_notifications("me", "w1", &["n1".to_string()], false)
        .await
        .expect("mark unread");
    assert!(result.failed_gids.is_empty());
}

/// The presets ask for the custom-field values the rows render, including the
/// enum colour the chips are tinted with.
#[test]
fn the_task_presets_request_custom_field_values() {
    for preset in [asana_api::TASK_LIST_FIELDS, asana_api::TASK_DETAIL_FIELDS] {
        for field in [
            "custom_fields.name",
            "custom_fields.display_value",
            "custom_fields.enum_value.name",
            "custom_fields.enum_value.color",
            "custom_fields.multi_enum_values.name",
            "custom_fields.multi_enum_values.color",
        ] {
            assert!(
                preset.contains(field),
                "preset is missing {field}: {preset}"
            );
        }
    }
}

/// A workspace's custom field definitions come with their enum options, which is
/// what an editable chip needs.
#[tokio::test]
async fn lists_workspace_custom_fields_with_their_options() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/workspaces/w1/custom_fields"))
        .and(query_param(
            "opt_fields",
            asana_api::client::AsanaClient::CUSTOM_FIELD_FIELDS,
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "cf1",
                "name": "Priority",
                "type": "enum",
                "enum_options": [
                    { "gid": "o1", "name": "Low", "color": "green" },
                    { "gid": "o2", "name": "High", "color": "magenta" }
                ]
            }]
        })))
        .mount(&server)
        .await;

    let fields = client(&server).custom_fields("w1").await.expect("fields");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name.as_deref(), Some("Priority"));
    assert_eq!(fields[0].enum_options.len(), 2);
    assert_eq!(fields[0].enum_options[1].name.as_deref(), Some("High"));
}

/// Setting a custom field writes the documented object keyed by field gid.
#[tokio::test]
async fn updating_a_task_sets_custom_fields_by_gid() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/tasks/t1"))
        .and(body_json(json!({
            "data": { "custom_fields": { "cf1": "o2" } }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "gid": "t1", "name": "Task 1", "completed": false,
                "custom_fields": [{ "gid": "cf1", "name": "Priority", "type": "enum",
                    "enum_value": { "gid": "o2", "name": "High", "color": "magenta" } }] }
        })))
        .mount(&server)
        .await;

    let task = client(&server)
        .update_task(
            "t1",
            asana_api::TaskPatch {
                custom_fields: vec![("cf1".to_string(), json!("o2"))],
                ..Default::default()
            },
        )
        .await
        .expect("update succeeds");
    assert_eq!(task.custom_fields.len(), 1);
    assert_eq!(
        task.custom_fields[0]
            .enum_value
            .as_ref()
            .and_then(|o| o.name.as_deref()),
        Some("High")
    );
}

/// Project-local fields come from the project settings endpoint.
#[tokio::test]
async fn lists_project_custom_field_settings() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/projects/p1/custom_field_settings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "cfs1",
                "custom_field": {
                    "gid": "cf1", "name": "Stage", "type": "enum",
                    "enum_options": [{ "gid": "o1", "name": "Doing", "color": "blue" }]
                }
            }]
        })))
        .mount(&server)
        .await;

    let settings = client(&server)
        .project_custom_fields("p1")
        .await
        .expect("settings");
    assert_eq!(settings.len(), 1);
    let field = settings[0].custom_field.as_ref().expect("field");
    assert_eq!(field.name.as_deref(), Some("Stage"));
    assert_eq!(field.enum_options[0].name.as_deref(), Some("Doing"));
}
