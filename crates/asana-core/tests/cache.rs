//! Cache, membership, ordering, overdue and crash-recovery behaviour
//! (SPEC4 section 6, Milestone 2).

use asana_api::{Project, Section, Story, Task, User, Workspace};
use asana_core::db::Db;
use asana_core::markdown::{html_to_markdown, notes_to_markdown};
use asana_core::optimistic::{EchoRegistry, InverseOp, OptimisticQueue};
use asana_core::sync::{classify, jittered_interval, needs_full_refresh, token_is_stale};
use asana_core::timeutil::is_overdue_at;
use std::time::Duration;

use chrono::{NaiveDate, TimeZone, Utc};
use serde_json::json;

fn task(value: serde_json::Value) -> Task {
    serde_json::from_value(value).expect("task fixture")
}

fn multi_homed() -> Task {
    task(json!({
        "gid": "t1",
        "name": "Shared task",
        "completed": false,
        "due_on": "2026-11-20",
        "assignee": { "gid": "u1", "name": "Ada" },
        "num_subtasks": 2,
        "modified_at": "2026-11-24T10:00:00.000Z",
        "memberships": [
            { "project": { "gid": "p1" }, "section": { "gid": "s1" } },
            { "project": { "gid": "p2" }, "section": { "gid": "s2" } }
        ]
    }))
}

#[test]
fn migration_is_idempotent_and_versioned() {
    let mut db = Db::open_in_memory().expect("db");
    db.migrate().expect("second migration is a no-op");
    let version: i64 = db
        .connection()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 5);

    let index: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
             AND name = 'idx_tasks_sync_pending'",
            [],
            |row| row.get(0),
        )
        .expect("index lookup");
    assert_eq!(index, 1, "migration 2 adds the pending-row index");

    let inbox: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
             AND name = 'notifications'",
            [],
            |row| row.get(0),
        )
        .expect("inbox table lookup");
    assert_eq!(inbox, 1, "migration 3 adds the inbox table");

    let mut columns = db
        .connection()
        .prepare("PRAGMA table_info(tasks)")
        .expect("columns");
    let names: Vec<String> = columns
        .query_map([], |row| row.get::<_, String>(1))
        .expect("column rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("column names");
    assert!(
        names.iter().any(|name| name == "fields"),
        "migration 4 adds the custom-field column: {names:?}"
    );
}

#[test]
fn multi_homed_task_keeps_one_membership_per_project() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&multi_homed()).expect("upsert");

    let in_p1 = db.task_list("p1").expect("p1 tasks");
    let in_p2 = db.task_list("p2").expect("p2 tasks");
    assert_eq!(in_p1.len(), 1);
    assert_eq!(in_p2.len(), 1);
    assert_eq!(in_p1[0].section_gid.as_deref(), Some("s1"));
    assert_eq!(in_p2[0].section_gid.as_deref(), Some("s2"));

    db.delete_membership("t1", "p1").expect("remove from p1");
    assert!(db.task_list("p1").expect("p1 tasks").is_empty());
    assert_eq!(db.task_list("p2").expect("p2 tasks").len(), 1);
    assert!(
        db.task_item("t1", None).expect("task").is_some(),
        "task row survives"
    );
}

/// A task write must not silently detach the row from its section: the engine
/// re-emits `TaskUpdated` from `task_item`, and the UI would drop the row into
/// the "no section" bucket on every toggle.
#[test]
fn task_item_resolves_the_section_of_the_requested_container() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&multi_homed()).expect("upsert");

    let in_p1 = db.task_item("t1", Some("p1")).expect("task").expect("row");
    let in_p2 = db.task_item("t1", Some("p2")).expect("task").expect("row");
    assert_eq!(in_p1.section_gid.as_deref(), Some("s1"));
    assert_eq!(in_p2.section_gid.as_deref(), Some("s2"));
    assert_eq!(in_p1.assignee_name.as_deref(), Some("Ada"));
    assert_eq!(in_p1.num_subtasks, 2);

    assert_eq!(
        db.task_item("t1", None)
            .expect("task")
            .expect("row")
            .section_gid,
        None,
        "without a container hint there is no single correct section"
    );

    // A container the task is not in must not borrow another project's section.
    assert_eq!(
        db.task_item("t1", Some("p9"))
            .expect("task")
            .expect("row")
            .section_gid,
        None
    );
}

#[test]
fn section_order_is_synthesised_from_the_api_list_order() {
    let mut db = Db::open_in_memory().expect("db");
    db.replace_sections(
        "p1",
        &[
            Section {
                gid: "s2".into(),
                name: Some("Later".into()),
            },
            Section {
                gid: "s1".into(),
                name: Some("Earlier".into()),
            },
        ],
    )
    .expect("sections");

    let tasks = vec![
        task(
            json!({ "gid": "a", "name": "A", "memberships": [{"project": {"gid": "p1"}, "section": {"gid": "s2"}}] }),
        ),
        task(
            json!({ "gid": "b", "name": "B", "memberships": [{"project": {"gid": "p1"}, "section": {"gid": "s1"}}] }),
        ),
    ];
    db.replace_container_tasks("p1", &tasks).expect("tasks");

    let order: Vec<String> = db
        .task_list("p1")
        .expect("list")
        .into_iter()
        .map(|task| task.gid)
        .collect();
    // The API listed "Later" first, so it holds position 0 and its task leads.
    assert_eq!(order, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn overdue_uses_local_date_for_due_on_and_instant_for_due_at() {
    let now = Utc.with_ymd_and_hms(2026, 11, 25, 12, 0, 0).unwrap();
    let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();

    assert!(is_overdue_at(false, Some("2026-11-24"), None, now, today));
    assert!(!is_overdue_at(false, Some("2026-11-25"), None, now, today));
    assert!(!is_overdue_at(true, Some("2026-11-24"), None, now, today));
    assert!(is_overdue_at(
        false,
        None,
        Some("2026-11-25T11:00:00.000Z"),
        now,
        today
    ));
    assert!(!is_overdue_at(
        false,
        None,
        Some("2026-11-25T13:00:00.000Z"),
        now,
        today
    ));
}

#[test]
fn html_notes_convert_to_markdown() {
    let html = "<body><strong>Heads up</strong><ul><li>one</li><li>two</li></ul></body>";
    let markdown = html_to_markdown(html);
    assert!(markdown.contains("**Heads up**"), "got {markdown}");
    assert!(markdown.contains("one"), "got {markdown}");
    assert_eq!(notes_to_markdown(Some("plain"), Some(html)), markdown);
    assert_eq!(notes_to_markdown(Some("plain"), None), "plain");
}

#[test]
fn pending_rows_are_restored_from_the_authoritative_payload() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&multi_homed()).expect("upsert");
    db.set_task_name("t1", "Optimistic rename").expect("rename");
    db.set_task_completed("t1", true).expect("complete");
    db.set_task_pending("t1", true).expect("pending");

    let pending = db.pending_tasks().expect("pending rows");
    assert_eq!(pending.len(), 1);
    let (gid, raw) = &pending[0];
    db.restore_from_raw_json(gid, raw.as_deref().expect("raw payload"))
        .expect("restore");

    let item = db.task_item("t1", None).expect("task").expect("row");
    assert_eq!(item.name, "Shared task");
    assert!(!item.completed);
    assert!(!item.sync_pending);
    assert!(db.pending_tasks().expect("pending").is_empty());
}

#[test]
fn deleting_a_task_removes_memberships_and_stories() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&multi_homed()).expect("upsert");
    let story: Story = serde_json::from_value(json!({
        "gid": "st1", "text": "hello", "resource_subtype": "comment_added"
    }))
    .expect("story");
    db.upsert_story(&story, "t1").expect("story");

    db.delete_task("t1").expect("delete");
    assert!(db.task_item("t1", None).expect("task").is_none());
    assert!(db.task_list("p1").expect("p1").is_empty());
    assert!(db.stories("t1").expect("stories").is_empty());
}

#[test]
fn workspaces_users_and_projects_round_trip() {
    let db = Db::open_in_memory().expect("db");
    db.upsert_workspaces(&[Workspace {
        gid: "w1".into(),
        name: Some("Acme".into()),
        is_organization: true,
    }])
    .expect("workspaces");
    db.upsert_user(
        "w1",
        &User {
            gid: "u1".into(),
            name: Some("Ada".into()),
            email: Some("ada@example.com".into()),
        },
    )
    .expect("user");
    db.upsert_projects(
        "w1",
        &[Project {
            gid: "p1".into(),
            name: Some("Roadmap".into()),
            color: Some("dark-green".into()),
            archived: false,
            modified_at: None,
        }],
    )
    .expect("projects");

    assert_eq!(db.workspaces().expect("workspaces")[0].name, "Acme");
    assert_eq!(db.users("w1").expect("users")[0].name, "Ada");
    assert_eq!(db.projects("w1").expect("projects")[0].name, "Roadmap");
}

#[test]
fn optimistic_queue_preserves_order_and_cascades_on_failure() {
    let mut queue = OptimisticQueue::new();
    let first = queue.enqueue(
        "t1",
        InverseOp::RestoreTask {
            gid: "t1".into(),
            name: "before".into(),
            completed: false,
            due_on: None,
            due_at: None,
            assignee_gid: None,
            assignee_name: None,
            notes: None,
            html_notes: None,
            notes_md: None,
            modified_at: None,
        },
    );
    let _second = queue.enqueue(
        "t1",
        InverseOp::RemoveTask {
            gid: "temp:1".into(),
        },
    );
    assert!(queue.is_busy("t1"));
    assert_eq!(queue.len(), 2);

    // Completing the first op leaves the second queued.
    queue.complete(first).expect("first op");
    assert_eq!(queue.len(), 1);

    // A failure drops everything queued for the key, newest first.
    let dropped = queue.drop_queue("t1");
    assert_eq!(dropped.len(), 1);
    assert!(!queue.is_busy("t1"));
}

#[test]
fn echo_suppression_ignores_our_own_writes() {
    let mut echo = EchoRegistry::new();
    echo.record("t1", "2026-11-25T10:00:00.000Z", "p1");

    assert!(echo.is_echo("t1", Some("2026-11-25T10:00:00.000Z")));
    assert!(echo.is_echo("t1", Some("2026-11-25T09:00:00.000Z")));
    assert!(!echo.is_echo("t1", Some("2026-11-25T11:00:00.000Z")));
    assert!(!echo.is_echo("t2", Some("2026-11-25T10:00:00.000Z")));

    echo.clear_container("p2");
    assert!(echo.is_echo("t1", Some("2026-11-25T10:00:00.000Z")));
    echo.clear_container("p1");
    assert!(!echo.is_echo("t1", Some("2026-11-25T10:00:00.000Z")));
}

#[test]
fn delta_classification_handles_every_action() {
    let events: Vec<asana_api::Event> = serde_json::from_value(json!([
        { "action": "changed", "resource": { "gid": "t1", "resource_type": "task" } },
        { "action": "deleted", "resource": { "gid": "t2", "resource_type": "task" } },
        { "action": "removed", "resource": { "gid": "t3", "resource_type": "task" }, "parent": { "gid": "p1" } },
        { "action": "removed", "resource": { "gid": "t4", "resource_type": "task" }, "parent": { "gid": "p2" } },
        { "action": "undeleted", "resource": { "gid": "t5", "resource_type": "task" } },
        { "action": "added", "resource": { "gid": "s1", "resource_type": "section" } },
        { "action": "added", "resource": { "gid": "st1", "resource_type": "story" }, "parent": { "gid": "t2" } },
        { "action": "changed", "resource": { "gid": "st2", "resource_type": "story" }, "parent": { "gid": "t2" } }
    ]))
    .expect("events");

    let delta = classify(&events, "p1");
    assert_eq!(delta.changed, vec!["t1".to_string()]);
    assert_eq!(delta.deleted, vec!["t2".to_string()]);
    assert_eq!(
        delta.removed,
        vec!["t3".to_string()],
        "only the watched container"
    );
    assert_eq!(delta.undeleted, vec!["t5".to_string()]);
    assert_eq!(
        delta.story_tasks,
        vec!["t2".to_string()],
        "story events deduplicate onto their task"
    );
    assert!(delta.section_changed);
    assert!(needs_full_refresh(&delta));
    assert_eq!(
        delta.refetch_gids(),
        vec!["t1".to_string(), "t5".to_string()]
    );
}

#[test]
fn sync_token_expiry_uses_the_configured_ttl() {
    let now = 1_000_000;
    let ttl = asana_core::sync::DEFAULT_TOKEN_TTL;
    assert!(!token_is_stale(now - 60, now, ttl));
    assert!(token_is_stale(now - ttl.as_secs() as i64 - 1, now, ttl));
}

/// A rolled-back notes edit must restore the plain-text column too, not only
/// the Markdown copy that happens to be what the drawer renders.
#[test]
fn rolling_back_a_notes_edit_restores_the_stored_text() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&task(json!({
        "gid": "t1",
        "name": "Ship it",
        "notes": "original body",
        "memberships": [{ "project": { "gid": "p1" } }]
    })))
    .expect("upsert");

    db.set_task_notes("t1", Some("edited body"), None)
        .expect("optimistic write");
    assert_eq!(
        db.task_notes("t1").expect("notes").expect("row"),
        (Some("edited body".to_string()), None)
    );

    db.apply_inverse(&InverseOp::RestoreTask {
        gid: "t1".into(),
        name: "Ship it".into(),
        completed: false,
        due_on: None,
        due_at: None,
        assignee_gid: None,
        assignee_name: None,
        notes: Some("original body".into()),
        html_notes: None,
        notes_md: Some("original body".into()),
        modified_at: None,
    })
    .expect("rollback");

    assert_eq!(
        db.task_notes("t1").expect("notes").expect("row").0,
        Some("original body".to_string()),
        "the plain-text notes column must roll back with the Markdown copy"
    );
    let detail = db.task_detail("t1", None).expect("detail").expect("row");
    assert_eq!(detail.notes_md, "original body");
}

/// The snapshot of a task with no description holds NULL; a rejected edit must
/// roll back to "no description" rather than keep the text Asana refused.
#[test]
fn rolling_back_an_empty_description_clears_the_rejected_text() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&task(json!({
        "gid": "t1",
        "name": "Ship it",
        "memberships": [{ "project": { "gid": "p1" } }]
    })))
    .expect("upsert");
    assert_eq!(
        db.task_notes("t1").expect("notes").expect("row"),
        (None, None)
    );

    db.set_task_notes("t1", Some("rejected body"), None)
        .expect("optimistic write");
    assert_eq!(
        db.task_notes("t1").expect("notes").expect("row").0,
        Some("rejected body".to_string())
    );

    db.apply_inverse(&InverseOp::RestoreTask {
        gid: "t1".into(),
        name: "Ship it".into(),
        completed: false,
        due_on: None,
        due_at: None,
        assignee_gid: None,
        assignee_name: None,
        notes: None,
        html_notes: None,
        notes_md: None,
        modified_at: None,
    })
    .expect("rollback");

    assert_eq!(
        db.task_notes("t1").expect("notes").expect("row"),
        (None, None),
        "the rejected description must not survive the rollback"
    );
    assert_eq!(
        db.task_detail("t1", None)
            .expect("detail")
            .expect("row")
            .notes_md,
        ""
    );
}

#[test]
fn poll_jitter_stays_within_ten_percent() {
    let base = asana_core::sync::DEFAULT_POLL_INTERVAL;
    for entropy in 0..500u64 {
        let jittered = jittered_interval(base, entropy);
        assert!(jittered > base.mul_f64(0.89), "too short: {jittered:?}");
        assert!(jittered < base.mul_f64(1.11), "too long: {jittered:?}");
    }
    assert_eq!(jittered_interval(Duration::ZERO, 7), Duration::ZERO);
}

fn notification(value: serde_json::Value) -> asana_api::Notification {
    serde_json::from_value(value).expect("notification fixture")
}

/// The Inbox cache keeps the fields the shell renders, newest first, and tracks
/// read state independently of the network.
#[test]
fn inbox_round_trips_and_tracks_read_state() {
    let mut db = Db::open_in_memory().expect("db");
    db.replace_notifications(
        "w1",
        &[
            notification(json!({
                "gid": "n2",
                "created_at": "2026-11-25T10:00:00.000Z",
                "is_read": false,
                "story_resource_subtype": "comment_added",
                "created_by": { "gid": "u2", "name": "Marco" },
                "work_objects": [{ "gid": "t1", "resource_type": "task", "name": "Ship it" }],
                "story": { "gid": "st1", "text": "looks good" }
            })),
            notification(json!({
                "gid": "n1",
                "created_at": "2026-11-24T09:00:00.000Z",
                "is_read": true,
                "story_resource_subtype": "assigned",
                "created_by": { "gid": "u3", "name": "Ada" },
                "work_objects": [{ "gid": "t2", "resource_type": "task", "name": "Older" }]
            })),
        ],
    )
    .expect("replace");

    let items = db.notifications("w1").expect("inbox");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].gid, "n2", "newest first");
    assert_eq!(items[0].actor_name.as_deref(), Some("Marco"));
    assert_eq!(items[0].subtype.as_deref(), Some("comment_added"));
    assert_eq!(items[0].subject_name.as_deref(), Some("Ship it"));
    assert_eq!(items[0].subject_kind.as_deref(), Some("task"));
    assert_eq!(items[0].story_text.as_deref(), Some("looks good"));
    assert_eq!(
        db.unread_notification_gids("w1").expect("unread"),
        vec!["n2".to_string()]
    );

    db.set_notification_read("n2", true).expect("mark read");
    assert!(
        db.unread_notification_gids("w1")
            .expect("unread")
            .is_empty()
    );

    // A refresh replaces the workspace slice, so stale rows cannot linger.
    db.replace_notifications("w1", &[]).expect("clear");
    assert!(db.notifications("w1").expect("inbox").is_empty());
}

/// Custom fields reach a row as chips: name, value and Asana's colour name, with
/// empty values dropped.
#[test]
fn task_rows_keep_custom_field_chips() {
    let mut db = Db::open_in_memory().expect("db");
    db.upsert_task(&task(json!({
        "gid": "t1",
        "name": "Task 1",
        "memberships": [{ "project": { "gid": "p1" } }],
        "custom_fields": [
            { "gid": "cf1", "name": "Priority", "type": "enum", "display_value": "High",
              "enum_value": { "gid": "e1", "name": "High", "color": "magenta" } },
            { "gid": "cf2", "name": "Status", "type": "enum",
              "enum_value": { "gid": "e2", "name": "On track", "color": "green" } },
            { "gid": "cf3", "name": "Notes field", "type": "text", "display_value": "" }
        ]
    })))
    .expect("upsert");

    let item = db.task_item("t1", Some("p1")).expect("task").expect("row");
    assert_eq!(
        item.fields.len(),
        2,
        "an empty value is not a chip: {:?}",
        item.fields
    );
    assert_eq!(item.fields[0].name, "Priority");
    assert_eq!(item.fields[0].value, "High");
    assert_eq!(item.fields[0].color.as_deref(), Some("magenta"));
    assert_eq!(item.fields[1].name, "Status");
    assert_eq!(item.fields[1].value, "On track");
    assert_eq!(item.fields[1].color.as_deref(), Some("green"));

    // The list query resolves the same chips, because both read one column.
    let listed = db.task_list("p1").expect("list");
    assert_eq!(listed[0].fields.len(), 2);

    // The drawer payload carries them too.
    let detail = db
        .task_detail("t1", Some("p1"))
        .expect("detail")
        .expect("row");
    assert_eq!(detail.fields.len(), 2, "the drawer shows the same chips");
    assert_eq!(detail.fields[0].value, "High");
}

/// A fetch during a pending write must not clear the pending flag or overwrite
/// the optimistic fields; only settle does.
#[test]
fn a_pending_task_keeps_its_optimistic_fields_through_a_fetch() {
    let mut db = Db::open_in_memory().expect("open");
    let stale = task_with_field("Low");
    db.upsert_task(&stale).expect("seed");
    db.set_task_pending("t1", true).expect("pending");
    db.set_task_fields(
        "t1",
        &[asana_core::protocol::FieldValue {
            gid: "cf1".into(),
            name: "Priority".into(),
            value: "High".into(),
            color: Some("magenta".into()),
        }],
    )
    .expect("optimistic fields");

    // A fetch that still carries the old value.
    db.upsert_task(&stale).expect("stale fetch");

    let item = db.task_item("t1", Some("p1")).expect("item").expect("row");
    assert!(item.sync_pending, "the fetch must not clear pending");
    assert_eq!(
        item.fields[0].value, "High",
        "the optimistic value survives"
    );

    // Settle clears pending, then the server copy wins.
    db.set_task_pending("t1", false).expect("settle");
    db.upsert_task(&task_with_field("High")).expect("server");
    let item = db.task_item("t1", Some("p1")).expect("item").expect("row");
    assert!(!item.sync_pending);
    assert_eq!(item.fields[0].value, "High");
}

fn task_with_field(value: &str) -> asana_api::Task {
    serde_json::from_value(serde_json::json!({
        "gid": "t1",
        "name": "Task 1",
        "completed": false,
        "custom_fields": [{
            "gid": "cf1",
            "name": "Priority",
            "type": "enum",
            "display_value": value,
            "enum_value": { "gid": "o2", "name": value, "color": "magenta" }
        }]
    }))
    .expect("task fixture")
}

/// Clearing the cache drops cached tasks so they can be rebuilt.
#[test]
fn clearing_the_cache_drops_cached_tasks() {
    let mut db = Db::open_in_memory().expect("db");
    let task: Task = serde_json::from_value(json!({
        "gid": "t1", "name": "Task 1", "completed": false, "num_subtasks": 2
    }))
    .expect("task");
    db.upsert_task(&task).expect("seed");
    assert!(db.task_item("t1", None).expect("item").is_some());

    db.clear_cache().expect("clear");

    assert!(db.task_item("t1", None).expect("item").is_none());
}
