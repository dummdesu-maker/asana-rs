//! End-to-end engine behaviour against a mock Asana API
//! (SPEC4 section 6, Milestone 2).

use std::sync::Arc;
use std::time::Duration;

use asana_core::{CoreCommand, CoreEvent, Db, Engine, EngineConfig, MemoryTokenStore};
use serde_json::json;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;

use common::task;

fn engine(server: &MockServer) -> (Engine, async_channel::Receiver<CoreEvent>) {
    let db = Db::open_in_memory().expect("db");
    let store = Arc::new(MemoryTokenStore::with_pat("pat-test"));
    let (tx, rx) = async_channel::bounded(1024);
    let config = EngineConfig {
        db_path: std::path::PathBuf::from(":memory:"),
        base_url: server.uri(),
        poll_interval: Duration::from_secs(3600),
        token_ttl: Duration::from_secs(3600),
    };
    (Engine::new(config, db, store, tx), rx)
}

/// Stories from the last `TaskDetailLoaded` in a batch of events.
fn detail_stories(events: &[CoreEvent]) -> Option<Vec<asana_core::StoryItem>> {
    events.iter().rev().find_map(|event| match event {
        CoreEvent::TaskDetailLoaded { stories, .. } => Some(stories.clone()),
        _ => None,
    })
}

fn collect(rx: &async_channel::Receiver<CoreEvent>) -> Vec<CoreEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

async fn calls_to(server: &MockServer, path: &str) -> usize {
    server
        .received_requests()
        .await
        .expect("requests")
        .iter()
        .filter(|request| request.url.path() == path)
        .count()
}

async fn event_calls(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .expect("requests")
        .iter()
        .filter(|request| request.url.path() == "/events")
        .count()
}

async fn mount_bootstrap(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/users/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "gid": "u1", "name": "Ada Lovelace", "email": "ada@example.com" }
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "w1", "name": "Acme", "is_organization": true }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces/w1/users"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "u1", "name": "Ada Lovelace", "email": "ada@example.com" }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces/w1/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "p1", "name": "Roadmap", "color": "dark-green" }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/p1/sections"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "gid": "s1", "name": "Todo" }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces/w1/custom_fields"))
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
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/p1/custom_field_settings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "custom_field": {
                    "gid": "cf1",
                    "name": "Priority",
                    "type": "enum",
                    "enum_options": [
                        { "gid": "o1", "name": "Low", "color": "green" },
                        { "gid": "o2", "name": "High", "color": "magenta" }
                    ]
                }
            }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/users/me/notifications"))
        .and(query_param("workspace", "w1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "n1",
                "created_at": "2026-11-25T10:00:00.000Z",
                "is_read": false,
                "story_resource_subtype": "comment_added",
                "created_by": { "gid": "u1", "name": "Ada Lovelace" },
                "work_objects": [{ "gid": "t1", "resource_type": "task", "name": "Ship it" }],
                "story": { "gid": "st1", "text": "hello" }
            }]
        })))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/projects/p1/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "t1",
                "name": "Ship it",
                "completed": false,
                "modified_at": "2026-11-24T10:00:00.000Z",
                "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
            }]
        })))
        .mount(server)
        .await;
}

async fn mount_initial_sync_token(server: &MockServer, token: &str) {
    Mock::given(method("GET"))
        .and(path("/events"))
        .respond_with(ResponseTemplate::new(412).set_body_json(json!({
            "errors": [{ "message": "Sync token invalid or too old." }],
            "sync": token
        })))
        .mount(server)
        .await;
}

async fn bootstrap_into_project(engine: &mut Engine, rx: &async_channel::Receiver<CoreEvent>) {
    engine.handle(CoreCommand::Init).await;
    engine
        .handle(CoreCommand::SelectProject {
            view_id: 1,
            project_gid: "p1".into(),
        })
        .await;
    collect(rx);
}

#[tokio::test]
async fn bootstrap_emits_a_snapshot_then_populates_the_project_cache() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    engine.handle(CoreCommand::Init).await;
    let events = collect(&rx);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CoreEvent::SnapshotLoaded { .. })),
        "expected a cached snapshot"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CoreEvent::AuthSucceeded { .. })),
        "expected an auth confirmation"
    );

    engine
        .handle(CoreCommand::SelectProject {
            view_id: 1,
            project_gid: "p1".into(),
        })
        .await;
    let events = collect(&rx);
    let cached_first = events.iter().find_map(|event| match event {
        CoreEvent::ViewTasksLoaded { from_cache, .. } => Some(*from_cache),
        _ => None,
    });
    assert_eq!(cached_first, Some(true), "the cache answers first");

    let tasks = engine.db().task_list("p1").expect("cached tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].name, "Ship it");
    assert_eq!(tasks[0].section_gid.as_deref(), Some("s1"));
    assert_eq!(
        engine
            .db()
            .sync_token("p1")
            .expect("token")
            .map(|(token, _)| token),
        Some("tok1".to_string())
    );
}

#[tokio::test]
async fn a_project_setting_attributes_a_workspace_field_to_its_project() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    engine.handle(CoreCommand::Init).await;
    collect(&rx);
    engine
        .handle(CoreCommand::SelectProject {
            view_id: 1,
            project_gid: "p1".into(),
        })
        .await;

    let fields = collect(&rx)
        .into_iter()
        .rev()
        .find_map(|event| match event {
            CoreEvent::CustomFieldsLoaded { fields } => Some(fields),
            _ => None,
        })
        .expect("field definitions");
    let priority = fields
        .iter()
        .find(|field| field.gid == "cf1")
        .expect("the workspace field");
    assert_eq!(
        priority.projects,
        vec!["p1".to_string()],
        "the project setting is the only attribution source"
    );
}

#[tokio::test]
async fn failed_toggle_rolls_back_and_reports_a_toast() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    // The client writes task updates with PUT (Asana has no PATCH route).
    Mock::given(method("PUT"))
        .and(path("/tasks/t1"))
        .and(body_json(json!({ "data": { "completed": true } })))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "errors": [{ "message": "you cannot complete this task" }]
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::ToggleTaskComplete {
            task_gid: "t1".into(),
            completed: true,
        })
        .await;

    let item = engine
        .db()
        .task_item("t1", Some("p1"))
        .expect("task")
        .expect("row");
    assert!(!item.completed, "the optimistic write must be rolled back");
    assert!(!item.sync_pending, "no pending flag may survive a failure");

    let events = collect(&rx);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CoreEvent::Toast { .. })),
        "a failure must surface as a toast"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            CoreEvent::TaskUpdated { task, .. } if task.gid == "t1" && !task.completed
        )),
        "the rollback must emit the authoritative task state"
    );
}

#[tokio::test]
async fn events_poll_drains_has_more_and_applies_tombstones() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;

    // Page 1: a changed task, more events pending.
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "tok1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "action": "changed", "resource": { "gid": "t2", "resource_type": "task" } }],
            "sync": "tok2",
            "has_more": true
        })))
        .mount(&server)
        .await;

    // Page 2: a deleted task, end of stream.
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "tok2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "action": "deleted", "resource": { "gid": "t3", "resource_type": "task" } }],
            "sync": "tok3",
            "has_more": false
        })))
        .mount(&server)
        .await;

    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("GET"))
        .and(path("/tasks/t2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "gid": "t2",
                "name": "Renamed remotely",
                "completed": false,
                "modified_at": "2026-11-25T09:00:00.000Z",
                "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
            }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .db_mut()
        .upsert_task(&task(json!({
            "gid": "t2", "name": "Old name",
            "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
        })))
        .expect("seed t2");
    engine
        .db_mut()
        .upsert_task(&task(json!({
            "gid": "t3", "name": "Doomed",
            "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
        })))
        .expect("seed t3");

    engine.poll_once().await;

    let t2 = engine
        .db()
        .task_item("t2", Some("p1"))
        .expect("task")
        .expect("row");
    assert_eq!(t2.name, "Renamed remotely");
    assert!(
        engine
            .db()
            .task_item("t3", Some("p1"))
            .expect("task")
            .is_none(),
        "tombstoned"
    );
    assert_eq!(
        engine
            .db()
            .sync_token("p1")
            .expect("token")
            .map(|(token, _)| token),
        Some("tok3".to_string())
    );
}

#[tokio::test]
async fn a_fresh_token_is_not_replaced_by_a_redundant_handshake() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    // Reopen the same project: the stored token is still fresh, so the refresh
    // must not spend another tokenless `/events` call (which logs a 412).
    engine
        .handle(CoreCommand::SelectProject {
            view_id: 2,
            project_gid: "p1".into(),
        })
        .await;
    collect(&rx);

    assert_eq!(
        engine
            .db()
            .sync_token("p1")
            .expect("token")
            .map(|(token, _)| token),
        Some("tok1".to_string()),
        "a fresh token must survive a refresh"
    );
    let requests = server.received_requests().await.expect("requests");
    let handshakes = requests
        .iter()
        .filter(|request| {
            request.url.path() == "/events" && !request.url.query_pairs().any(|(k, _)| k == "sync")
        })
        .count();
    assert_eq!(
        handshakes, 1,
        "only the initial handshake may omit a sync token"
    );
}

#[tokio::test]
async fn a_stale_sync_token_forces_a_full_recrawl() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    // Age the token far beyond the configured one-hour TTL.
    engine
        .db()
        .set_sync_token("p1", "ancient", 0)
        .expect("age the token");

    let project_refreshes = calls_to(&server, "/projects/p1/tasks").await;
    engine.poll_once().await;

    assert_eq!(
        engine
            .db()
            .sync_token("p1")
            .expect("token")
            .map(|(token, _)| token),
        Some("tok1".to_string()),
        "the recrawl must store a fresh token"
    );
    assert!(
        calls_to(&server, "/projects/p1/tasks").await > project_refreshes,
        "a stale token must recrawl the container, not only re-handshake"
    );
    let requests = server.received_requests().await.expect("requests");
    let event_calls = requests
        .iter()
        .filter(|request| request.url.path() == "/events")
        .count();
    assert!(event_calls >= 1, "expected at least one events call");
}

#[tokio::test]
async fn my_tasks_polls_by_refetching_and_never_uses_events() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("GET"))
        .and(path("/users/u1/user_task_list"))
        .and(query_param("workspace", "w1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "gid": "utl1", "name": "My Tasks" }
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/user_task_lists/utl1/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "gid": "m1",
                "name": "Personal task",
                "completed": false,
                "memberships": []
            }]
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    engine.handle(CoreCommand::Init).await;
    collect(&rx);

    engine
        .handle(CoreCommand::SelectMyTasks {
            view_id: 2,
            workspace_gid: "w1".into(),
        })
        .await;
    collect(&rx);

    engine.poll_once().await;

    let tasks = engine.db().task_list("utl1").expect("my tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].name, "Personal task");

    let requests = server.received_requests().await.expect("requests");
    assert!(
        !requests
            .iter()
            .any(|request| request.url.path() == "/events"),
        "user task lists are not event-capable"
    );
}
/// A story event has no dedicated event type on the wire: it must refresh the
/// task's comment feed and reach the open drawer.
#[tokio::test]
async fn a_story_event_refreshes_the_open_comment_feed() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;

    Mock::given(method("GET"))
        .and(path("/tasks/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "gid": "t1", "name": "Ship it", "completed": false,
                "notes": "body", "modified_at": "2026-11-24T10:00:00.000Z",
                "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tasks/t1/subtasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .mount(&server)
        .await;
    // Opening the drawer happens before the event; wiremock matches mocks in
    // mount order, so the single-shot response goes first.
    Mock::given(method("GET"))
        .and(path("/tasks/t1/stories"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                { "gid": "st1", "text": "first", "resource_subtype": "comment_added", "created_at": "2026-11-24T10:01:00.000Z", "created_by": { "gid": "u1", "name": "Ada" } },
                { "gid": "st9", "text": "", "resource_subtype": "assigned", "created_at": "2026-11-24T10:02:00.000Z", "created_by": { "gid": "u1", "name": "Ada" } }
            ]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    // Every later fetch sees the comment the event announced.
    Mock::given(method("GET"))
        .and(path("/tasks/t1/stories"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                { "gid": "st1", "text": "first", "resource_subtype": "comment_added", "created_at": "2026-11-24T10:01:00.000Z", "created_by": { "gid": "u1", "name": "Ada" } },
                { "gid": "st2", "text": "brand new", "resource_subtype": "comment_added", "created_at": "2026-11-24T10:02:00.000Z", "created_by": { "gid": "u1", "name": "Ada" } }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "tok1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "action": "added",
                "resource": { "gid": "st2", "resource_type": "story" },
                "parent": { "gid": "t1", "resource_type": "task" }
            }],
            "sync": "tok2",
            "has_more": false
        })))
        .mount(&server)
        .await;
    // Mounted last on purpose: wiremock matches in mount order, so the
    // sync-specific /events mock above must come before the catch-all 412.
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::SelectTask {
            requested_gid: "t1".into(),
            task_gid: "t1".into(),
        })
        .await;
    let opened = detail_stories(&collect(&rx)).expect("drawer payload");
    assert_eq!(opened.len(), 1, "system stories are not comments");

    engine.poll_once().await;
    let refreshed = detail_stories(&collect(&rx)).expect("refreshed drawer payload");
    assert_eq!(refreshed.len(), 2);
    assert!(
        refreshed
            .iter()
            .any(|story| story.text_md.contains("brand new")),
        "the new comment must reach the drawer: {refreshed:?}"
    );
}
/// A late command must not take over the container while being stamped with
/// the newer generation, or the UI would accept data for the wrong project.
#[tokio::test]
async fn a_stale_project_selection_is_dropped() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::SelectProject {
            view_id: 0,
            project_gid: "p-other".into(),
        })
        .await;
    collect(&rx);

    assert!(
        matches!(engine.container(), Some(asana_core::Container::Project { gid }) if gid == "p1"),
        "the stale command must not replace the container"
    );
}

#[tokio::test]
async fn refocusing_does_not_poll_before_the_interval() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;
    let before = event_calls(&server).await;

    // The refresh just recorded a successful sync, so a refocus is too early.
    engine.handle(CoreCommand::SetWindowFocused(true)).await;
    assert_eq!(before, event_calls(&server).await);
}

/// Our own write comes back through /events. Applying it again would churn the
/// list and re-open work the user already sees.
#[tokio::test]
async fn our_own_write_echo_is_not_reapplied() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    let written = json!({
        "data": {
            "gid": "t1",
            "name": "Ship it",
            "completed": true,
            "modified_at": "2026-11-25T10:00:00.000Z",
            "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
        }
    });
    Mock::given(method("PUT"))
        .and(path("/tasks/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(written.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(query_param("sync", "tok1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "action": "changed", "resource": { "gid": "t1", "resource_type": "task" } }],
            "sync": "tok2",
            "has_more": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tasks/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(written))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::ToggleTaskComplete {
            task_gid: "t1".into(),
            completed: true,
        })
        .await;
    collect(&rx);

    engine.poll_once().await;
    let events = collect(&rx);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CoreEvent::TaskUpdated { .. })),
        "the echo of our own write must not re-emit the task"
    );
}

/// Posting a comment: the feed must end with the server copy alone, not the
/// optimistic copy plus its twin.
#[tokio::test]
async fn posting_a_comment_leaves_one_copy_in_the_feed() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("GET"))
        .and(path("/tasks/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "gid": "t1", "name": "Ship it", "completed": false,
                "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }]
            }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tasks/t1/subtasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tasks/t1/stories"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tasks/t1/stories"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data": {
                "gid": "st1",
                "text": "hello",
                "resource_subtype": "comment_added",
                "created_at": "2026-11-25T10:00:00.000Z",
                "created_by": { "gid": "u1", "name": "Ada Lovelace" }
            }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;
    engine
        .handle(CoreCommand::SelectTask {
            requested_gid: "t1".into(),
            task_gid: "t1".into(),
        })
        .await;
    collect(&rx);

    engine
        .handle(CoreCommand::AddComment {
            task_gid: "t1".into(),
            text: "hello".into(),
        })
        .await;

    let feed = engine.db().stories("t1").expect("stories");
    assert_eq!(feed.len(), 1, "one comment, one row: {feed:?}");
    assert_eq!(feed[0].gid, "st1");
    assert_eq!(feed[0].text_md, "hello");
}

/// A subtask is filed under its parent, not into the project list: the create
/// request must not carry a project and the optimistic row must not join the
/// container the user is looking at.
#[tokio::test]
async fn creating_a_subtask_keeps_it_out_of_the_project_list() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("POST"))
        .and(path("/tasks/t1/subtasks"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "data": { "gid": "new1", "name": "A subtask", "completed": false, "parent": { "gid": "t1" } }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::CreateTask {
            container_gid: Some("p1".into()),
            section_gid: None,
            parent_gid: Some("t1".into()),
            name: "A subtask".into(),
            notes: None,
            due: None,
            assignee_gid: None,
        })
        .await;

    let listed: Vec<String> = engine
        .db()
        .task_list("p1")
        .expect("project list")
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(
        listed,
        vec!["Ship it".to_string()],
        "a subtask must not join the project list"
    );

    // The subtask is still real: it belongs to its parent and has to be cached
    // there, or the drawer would never show it.
    let subtasks = engine.db().subtasks("t1").expect("subtasks");
    assert_eq!(
        subtasks
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        vec!["A subtask"],
        "the created subtask must be cached under its parent"
    );

    let created = collect(&rx).into_iter().find_map(|event| match event {
        CoreEvent::TaskCreated { container_gid, .. } => Some(container_gid),
        _ => None,
    });
    assert_eq!(
        created,
        Some(None),
        "an optimistic subtask is not owned by the listed container"
    );

    let requests = server.received_requests().await.expect("requests");
    let post = requests
        .iter()
        .find(|request| request.url.path() == "/tasks/t1/subtasks")
        .expect("subtask create was sent");
    let body: serde_json::Value = serde_json::from_slice(&post.body).expect("json body");
    assert!(
        body["data"].get("projects").is_none(),
        "a subtask create must not carry projects: {body}"
    );
}

/// The Inbox is a server resource: bootstrap loads it, and marking a row read
/// posts to the documented endpoint and clears the badge.
#[tokio::test]
async fn the_inbox_loads_from_the_api_and_marks_read() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("POST"))
        .and(path("/users/me/notifications/markRead"))
        .and(body_json(json!({
            "data": { "workspace": "w1", "notification_gids": ["n1"] }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "failed_gids": [] }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    engine.handle(CoreCommand::Init).await;

    let inbox = collect(&rx)
        .into_iter()
        .rev()
        .find_map(|event| match event {
            CoreEvent::InboxLoaded { items, unread, .. } => Some((items, unread)),
            _ => None,
        })
        .expect("the bootstrap must load the inbox");
    assert_eq!(inbox.0.len(), 1);
    assert_eq!(inbox.1, 1, "one unread notification");

    engine
        .handle(CoreCommand::MarkNotificationsRead {
            gids: vec!["n1".into()],
        })
        .await;

    let unread = collect(&rx)
        .into_iter()
        .rev()
        .find_map(|event| match event {
            CoreEvent::InboxLoaded { unread, .. } => Some(unread),
            _ => None,
        })
        .expect("marking read re-emits the inbox");
    assert_eq!(unread, 0);

    let items = engine.db().notifications("w1").expect("cached inbox");
    assert!(items[0].is_read, "the cache must record the read state");
}

/// Marking everything read uses the gids the cache knows, through the same call.
#[tokio::test]
async fn marking_all_read_clears_every_unread_row() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("POST"))
        .and(path("/users/me/notifications/markRead"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "failed_gids": [] }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    engine.handle(CoreCommand::Init).await;
    collect(&rx);

    engine.handle(CoreCommand::MarkAllNotificationsRead).await;
    collect(&rx);

    assert!(
        engine
            .db()
            .unread_notification_gids("w1")
            .expect("unread")
            .is_empty(),
        "every unread row must be marked read"
    );
}

/// Setting a custom field writes the field gid and takes the server's answer.
#[tokio::test]
async fn setting_a_custom_field_updates_the_cache() {
    let server = MockServer::start().await;
    mount_bootstrap(&server).await;
    mount_initial_sync_token(&server, "tok1").await;

    Mock::given(method("PUT"))
        .and(path("/tasks/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "gid": "t1", "name": "Ship it", "completed": false,
                "modified_at": "2026-11-25T11:00:00.000Z",
                "memberships": [{ "project": { "gid": "p1" }, "section": { "gid": "s1" } }],
                "custom_fields": [{ "gid": "cf1", "name": "Priority", "type": "enum",
                    "display_value": "High",
                    "enum_value": { "gid": "o2", "name": "High", "color": "magenta" } }]
            }
        })))
        .mount(&server)
        .await;

    let (mut engine, rx) = engine(&server);
    bootstrap_into_project(&mut engine, &rx).await;

    engine
        .handle(CoreCommand::SetCustomField {
            task_gid: "t1".into(),
            field_gid: "cf1".into(),
            values: vec!["o2".into()],
        })
        .await;

    let detail = engine
        .db()
        .task_detail("t1", Some("p1"))
        .expect("detail")
        .expect("row");
    assert_eq!(detail.fields.len(), 1);
    assert_eq!(detail.fields[0].name, "Priority");
    assert_eq!(detail.fields[0].value, "High");

    let requests = server.received_requests().await.expect("requests");
    let put = requests
        .iter()
        .find(|request| request.method == wiremock::http::Method::PUT)
        .expect("a task PUT");
    let body: serde_json::Value = serde_json::from_slice(&put.body).expect("json");
    assert_eq!(body["data"]["custom_fields"]["cf1"], "o2");
}
