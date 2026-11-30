//! GPUI state tests for the shell (SPEC4 section 6, Milestone 3).

use asana_app::AppShell;
use asana_core::{
    AccountSummary, CoreEvent, CoreHandle, CustomFieldDefinition, FieldOption, FieldValue,
    InboxItem, SearchTaskEntry, SectionSummary, StoryItem, TaskDetail, TaskListItem, ToastLevel,
    UserSummary, ViewMode,
};
use gpui_kit::{
    AppContext as _, Bounds, Entity, Point, ScrollDelta, ScrollEvent, ScrollSource, Size,
    TestAppContext, TouchPhase, VisualTestContext, WindowBounds, WindowHandle, WindowOptions,
    base::Root, point, px,
};

fn fake_core() -> CoreHandle {
    let (commands, _command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, events) = async_channel::bounded(8);
    CoreHandle::new_detached(commands, events)
}

fn open_shell(cx: &mut TestAppContext, core: CoreHandle) -> (WindowHandle<Root>, Entity<AppShell>) {
    cx.update(|cx| {
        // The component layer must be initialised before a window can render
        // theme, notifications or dialogs.
        gpui_kit::init(cx);
        let bounds = Bounds {
            origin: Point::default(),
            size: Size {
                width: px(900.),
                height: px(600.),
            },
        };
        let (window, shell) = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| AppShell::new(core, window, cx)),
        )
        .expect("open test window");
        (window.downcast::<Root>().expect("Base Root"), shell)
    })
}

fn apply(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    shell: &Entity<AppShell>,
    event: CoreEvent,
) {
    cx.update_window(window.into(), |_, _window, cx| {
        shell.update(cx, |view, cx| view.handle_event(event, cx))
    })
    .expect("apply event");
}

fn detail(gid: &str, name: &str) -> TaskDetail {
    TaskDetail {
        gid: gid.to_string(),
        name: name.to_string(),
        completed: false,
        notes_md: String::new(),
        due_on: None,
        due_at: None,
        overdue: false,
        parent_gid: None,
        assignee: None,
        projects: Vec::new(),
        section_gid: None,
        modified_at: None,
        sync_pending: false,
        fields: Vec::new(),
    }
}

fn inbox_item(gid: &str, is_read: bool, subject: &str) -> InboxItem {
    InboxItem {
        gid: gid.to_string(),
        created_at: Some("2026-11-25T10:00:00.000Z".into()),
        is_read,
        actor_name: Some("Marco".into()),
        subtype: Some("comment_added".into()),
        subject_gid: Some("t1".into()),
        subject_kind: Some("task".into()),
        subject_name: Some(subject.to_string()),
        story_text: Some("looks good".into()),
    }
}

fn task(gid: &str, name: &str) -> TaskListItem {
    TaskListItem {
        gid: gid.to_string(),
        name: name.to_string(),
        completed: false,
        due_on: None,
        due_at: None,
        overdue: false,
        assignee_name: None,
        num_subtasks: 0,
        section_gid: None,
        position: 0,
        modified_at: None,
        sync_pending: false,
        fields: Vec::new(),
    }
}

#[gpui_kit::test]
fn auth_events_move_the_shell_between_gate_and_workspace(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    let authenticated = shell.update(cx, |view, _| view.authenticated());
    assert!(!authenticated, "the shell starts on the auth gate");

    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthSucceeded {
            me: UserSummary {
                gid: "u1".into(),
                name: "Ada".into(),
                email: None,
            },
        },
    );
    assert!(
        shell.update(cx, |view, _| view.authenticated()),
        "a successful sign-in clears the gate"
    );

    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthRequired {
            reason: Some("token revoked".into()),
        },
    );
    assert!(
        !shell.update(cx, |view, _| view.authenticated()),
        "a rejected token returns to the gate"
    );
}

#[gpui_kit::test]
fn stale_view_tasks_events_are_dropped(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    shell.update(cx, |view, _| {
        view.set_test_state(2, vec![task("t-current", "Current task")]);
    });

    // An older selection result must not replace the current one.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: Vec::new(),
            tasks: vec![task("t-stale", "Stale task")],
            from_cache: false,
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Current task".to_string()],
        "stale view_id must be ignored"
    );

    // A newer selection is applied.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 3,
            container_gid: "p1".into(),
            sections: Vec::new(),
            tasks: vec![task("t-fresh", "Fresh task")],
            from_cache: false,
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Fresh task".to_string()]
    );
    assert_eq!(shell.update(cx, |view, _| view.current_view_id()), 3);
}

#[gpui_kit::test]
fn toasts_and_mode_changes_are_applied(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    apply(
        cx,
        window,
        &shell,
        CoreEvent::Toast {
            level: ToastLevel::Error,
            message: "could not save".into(),
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SnapshotLoaded {
            workspaces: Vec::new(),
            active_workspace_gid: None,
            projects: Vec::new(),
            users: Vec::new(),
            active_container_gid: None,
            view_id: 0,
            sections: Vec::new(),
            tasks: Vec::new(),
            searchable_tasks: Vec::new(),
            view_mode: ViewMode::Board,
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.view_mode()),
        ViewMode::Board,
        "the snapshot's view mode must be adopted"
    );

    // Rendering after the events must not panic.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render after events");
}
#[gpui_kit::test]
fn task_detail_event_opens_the_drawer(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: TaskDetail {
                gid: "t1".into(),
                name: "Ship it".into(),
                completed: false,
                notes_md: "**notes**".into(),
                due_on: None,
                due_at: None,
                overdue: false,
                parent_gid: None,
                assignee: None,
                projects: Vec::new(),
                section_gid: None,
                modified_at: None,
                sync_pending: false,

                fields: Vec::new(),
            },
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        Some("t1".to_string())
    );
    assert!(!shell.update(cx, |view, _| view.palette_open()));

    // Rendering with the drawer open must not panic.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render with drawer");
}

/// A detail response that arrives after the drawer closed must not reopen it.
#[gpui_kit::test]
fn a_late_detail_response_does_not_reopen_a_closed_drawer(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    shell.update(cx, |view, cx| view.close_drawer(cx));
    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        None
    );

    let detail = TaskDetail {
        gid: "t1".into(),
        name: "Ship it".into(),
        completed: false,
        notes_md: String::new(),
        due_on: None,
        due_at: None,
        overdue: false,
        parent_gid: None,
        assignee: None,
        projects: Vec::new(),
        section_gid: None,
        modified_at: None,
        sync_pending: false,

        fields: Vec::new(),
    };

    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail,
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        None,
        "a stale response must not reopen the drawer"
    );
}

/// The authenticated shell paints indexes, chips and icons; the a11y tree is
/// built during that paint, so a duplicate element id surfaces here.
#[gpui_kit::test]
fn the_authenticated_shell_renders_sections_and_rows(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthSucceeded {
            me: UserSummary {
                gid: "u1".into(),
                name: "Ada Lovelace".into(),
                email: None,
            },
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SnapshotLoaded {
            workspaces: vec![asana_core::WorkspaceSummary {
                gid: "w1".into(),
                name: "Acme".into(),
                is_organization: true,
            }],
            active_workspace_gid: Some("w1".into()),
            projects: vec![asana_core::ProjectSummary {
                gid: "p1".into(),
                name: "Roadmap".into(),
                color: None,
                archived: false,
            }],
            users: vec![UserSummary {
                gid: "u1".into(),
                name: "Ada Lovelace".into(),
                email: None,
            }],
            active_container_gid: Some("p1".into()),
            view_id: 1,
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: vec![task("t1", "Ship it")],
            searchable_tasks: Vec::new(),
            view_mode: ViewMode::List,
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the authenticated shell");
}

/// A section header folds its own tasks and leaves the other sections alone.
#[gpui_kit::test]
fn a_section_folds_its_tasks_in_the_list(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![
                SectionSummary {
                    gid: "s1".into(),
                    name: "To do".into(),
                    position: 0,
                },
                SectionSummary {
                    gid: "s2".into(),
                    name: "Doing".into(),
                    position: 1,
                },
            ],
            tasks: vec![
                listed("t1", "One", "s1"),
                listed("t2", "Two", "s2"),
                listed("t3", "Three", "s1"),
            ],
            from_cache: false,
        },
    );

    assert_eq!(
        shell.update(cx, |view, _| view.visible_task_names()),
        vec!["One".to_string(), "Three".to_string(), "Two".to_string()]
    );

    shell.update(cx, |view, cx| view.toggle_section("s1", cx));
    assert!(shell.update(cx, |view, _| view.section_collapsed("s1")));
    assert_eq!(
        shell.update(cx, |view, _| view.visible_task_names()),
        vec!["Two".to_string()],
        "the folded section keeps its header but not its tasks"
    );
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the folded list");

    shell.update(cx, |view, cx| view.toggle_section("s2", cx));
    assert_eq!(
        shell.update(cx, |view, _| view.visible_task_names()),
        Vec::<String>::new()
    );

    shell.update(cx, |view, cx| view.toggle_section("s1", cx));
    assert_eq!(
        shell.update(cx, |view, _| view.visible_task_names()),
        vec!["One".to_string(), "Three".to_string()],
        "unfolding restores only that section's rows"
    );
}

/// Toasts become System notices; the badge belongs to Asana's Inbox, not to them.
#[gpui_kit::test]
fn toasts_land_in_the_system_inbox(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    apply(
        cx,
        window,
        &shell,
        CoreEvent::Toast {
            level: ToastLevel::Error,
            message: "could not refresh the view".into(),
        },
    );
    assert_eq!(shell.update(cx, |view, _| view.notification_count()), 1);
    assert_eq!(
        shell.update(cx, |view, _| view.unread_notifications()),
        0,
        "local notices must not drive the server badge"
    );

    // The server side arrives as its own event.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items: vec![
                inbox_item("n1", false, "Ship it"),
                inbox_item("n2", true, "Older"),
            ],
            unread: 1,
            error: None,
        },
    );
    assert_eq!(shell.update(cx, |view, _| view.inbox_item_count()), 2);
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 1);

    shell.update(cx, |view, cx| view.select_system_inbox(cx));
    assert!(shell.update(cx, |view, _| view.inbox_open()));

    // Rendering either side must not panic.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the system inbox");
    shell.update(cx, |view, cx| view.select_inbox(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the activity inbox");
}

/// A response for a container the user already left must not replace the
/// visible rows or close the drawer; that is what made the pane jump while
/// requests were still in flight.
#[gpui_kit::test]
fn a_payload_for_another_container_is_ignored(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SnapshotLoaded {
            workspaces: Vec::new(),
            active_workspace_gid: None,
            projects: Vec::new(),
            users: Vec::new(),
            active_container_gid: Some("p1".into()),
            view_id: 1,
            sections: Vec::new(),
            tasks: vec![task("t1", "Ship it")],
            searchable_tasks: Vec::new(),
            view_mode: ViewMode::List,
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 2,
            container_gid: "p2".into(),
            sections: Vec::new(),
            tasks: vec![task("stale", "Other project task")],
            from_cache: false,
        },
    );

    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Ship it".to_string()],
        "a stale container payload must not replace the list"
    );
}

/// Marking read is the only split the Notifications API offers: the badge clears
/// and the rows move to Read.
#[gpui_kit::test]
fn marking_read_clears_the_badge_and_moves_rows(cx: &mut TestAppContext) {
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events_tx, events) = async_channel::bounded(8);
    let (window, shell) = open_shell(cx, CoreHandle::new_detached(commands, events));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items: vec![
                inbox_item("n1", false, "Ship it"),
                inbox_item("n2", false, "Older"),
            ],
            unread: 2,
            error: None,
        },
    );
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 2);

    shell.update(cx, |view, cx| view.mark_item_read("n1", cx));
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 1);
    assert_eq!(
        shell.update(cx, |view, _| view.read_notification_count()),
        1
    );

    shell.update(cx, |view, cx| view.mark_all_read(cx));
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 0);
    assert_eq!(
        shell.update(cx, |view, _| view.read_notification_count()),
        2
    );

    let mut single = 0;
    let mut all = 0;
    while let Ok(command) = sent.try_recv() {
        match command {
            asana_core::CoreCommand::MarkNotificationsRead { gids }
                if gids == vec!["n1".to_string()] =>
            {
                single += 1
            }
            asana_core::CoreCommand::MarkAllNotificationsRead => all += 1,
            _ => {}
        }
    }
    assert_eq!(
        (single, all),
        (1, 1),
        "one row marks one id, then everything"
    );
}

#[gpui_kit::test]
fn palette_opens_and_closes(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    assert!(!shell.update(cx, |view, _| view.palette_open()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |view, cx| view.show_palette(window, cx));
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the open palette");
    assert!(shell.update(cx, |view, _| view.palette_open()));
}

/// Enter opens the best hit for the query, which is the keyboard path the palette
/// needs to be usable at all.
#[gpui_kit::test]
fn enter_opens_the_best_palette_hit(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SnapshotLoaded {
            workspaces: Vec::new(),
            active_workspace_gid: None,
            projects: Vec::new(),
            users: Vec::new(),
            active_container_gid: None,
            view_id: 0,
            sections: Vec::new(),
            tasks: Vec::new(),
            searchable_tasks: vec![SearchTaskEntry {
                gid: "t1".into(),
                name: "Ship it".into(),
                project_name: Some("Roadmap".into()),
                completed: false,
            }],
            view_mode: ViewMode::List,
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |view, cx| {
            view.show_palette(window, cx);
            view.submit_palette_top(window, cx);
            assert!(!view.palette_open(), "choosing a hit closes the palette");
            assert_eq!(
                view.selected_task(),
                Some("t1"),
                "Enter must open the task's drawer"
            );
        })
    })
    .expect("submit the palette");
}
#[gpui_kit::test]
fn failed_sign_in_always_leaves_the_connecting_state(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.begin_connecting());
    assert!(shell.update(cx, |view, _| view.is_connecting()));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::Toast {
            level: ToastLevel::Error,
            message: "could not open the cache".into(),
        },
    );
    assert!(
        !shell.update(cx, |view, _| view.is_connecting()),
        "an error must not leave the UI spinning"
    );

    shell.update(cx, |view, _| view.begin_connecting());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthRequired {
            reason: Some("401".into()),
        },
    );
    assert!(!shell.update(cx, |view, _| view.is_connecting()));
}

fn listed(gid: &str, name: &str, section: &str) -> TaskListItem {
    let mut item = task(gid, name);
    item.section_gid = Some(section.to_string());
    item
}

/// Every settled write re-emits TaskUpdated, including writes on tasks this pane
/// never listed (a subtask, or a task homed elsewhere). Those must not appear as
/// rows: only TaskCreated inserts one.
#[gpui_kit::test]
fn a_task_update_for_an_unlisted_task_does_not_add_a_row(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: vec![listed("t1", "Real task", "s1")],
            from_cache: false,
        },
    );

    let mut subtask = task("sub1", "A subtask");
    subtask.section_gid = None;
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskUpdated {
            task: subtask,
            detail: None,
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Real task".to_string()],
        "a task the container does not list must not be appended"
    );

    // A created task that joined no container (a subtask) is not a row either.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskCreated {
            container_gid: None,
            temp_gid: Some("temp:1".into()),
            task: task("temp:1", "Another subtask"),
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Real task".to_string()],
        "an unowned create must not be appended"
    );

    // A create that did join the container is a row.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskCreated {
            container_gid: Some("p1".into()),
            temp_gid: Some("temp:2".into()),
            task: listed("temp:2", "Brand new", "s1"),
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.task_names()),
        vec!["Real task".to_string(), "Brand new".to_string()]
    );
}

/// The optimistic comment and its server twin are the same comment: re-keying the
/// temp gid and upserting by gid must leave exactly one entry in the feed.
#[gpui_kit::test]
fn posting_a_comment_renders_it_once(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));

    let story = |gid: &str, text: &str| StoryItem {
        gid: gid.to_string(),
        created_by_name: Some("Ada".into()),
        text_md: text.to_string(),
        resource_subtype: "comment_added".into(),
        created_at: None,
        sync_pending: false,
    };

    for event in [
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: TaskDetail {
                gid: "t1".into(),
                name: "Ship it".into(),
                completed: false,
                notes_md: String::new(),
                due_on: None,
                due_at: None,
                overdue: false,
                parent_gid: None,
                assignee: None,
                projects: Vec::new(),
                section_gid: None,
                modified_at: None,
                sync_pending: false,

                fields: Vec::new(),
            },
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
        CoreEvent::StoryAdded {
            task_gid: "t1".into(),
            temp_gid: Some("temp:1".into()),
            story: story("temp:1", "hello"),
        },
        CoreEvent::TempIdReplaced {
            temp_gid: "temp:1".into(),
            gid: "st1".into(),
        },
        CoreEvent::StoryAdded {
            task_gid: "t1".into(),
            temp_gid: None,
            story: story("st1", "hello"),
        },
    ] {
        apply(cx, window, &shell, event);
    }

    assert_eq!(
        shell.update(cx, |view, _| view.comment_feed()),
        vec!["hello".to_string()],
        "the posted comment must render once"
    );
}

/// A composer that keeps its text after Send posts the same comment again on the
/// next click. One command per submission, and the field empties.
#[gpui_kit::test]
fn submitting_a_comment_clears_the_composer(cx: &mut TestAppContext) {
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events_tx, events) = async_channel::bounded(8);
    let (window, shell) = open_shell(cx, CoreHandle::new_detached(commands, events));
    shell.update(cx, |view, _| view.request_task("t1".into()));
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: TaskDetail {
                gid: "t1".into(),
                name: "Ship it".into(),
                completed: false,
                notes_md: String::new(),
                due_on: None,
                due_at: None,
                overdue: false,
                parent_gid: None,
                assignee: None,
                projects: Vec::new(),
                section_gid: None,
                modified_at: None,
                sync_pending: false,

                fields: Vec::new(),
            },
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |view, cx| {
            view.set_comment_draft("hello", window, cx);
            view.submit_comment(window, cx);
            assert_eq!(
                view.comment_draft(cx),
                "",
                "the composer must empty after submitting"
            );
            // A second press with the empty box must not post anything.
            view.submit_comment(window, cx);
        })
    })
    .expect("submit the comment");

    let mut posted = 0;
    while let Ok(command) = sent.try_recv() {
        if matches!(command, asana_core::CoreCommand::AddComment { .. }) {
            posted += 1;
        }
    }
    assert_eq!(posted, 1, "one submission, one comment");
}

/// Enter records an intent and the next render finishes it, because the
/// subscription has no window. This covers that hand-off.
#[gpui_kit::test]
fn enter_in_the_composer_posts_on_the_next_render(cx: &mut TestAppContext) {
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events_tx, events) = async_channel::bounded(8);
    let (window, shell) = open_shell(cx, CoreHandle::new_detached(commands, events));
    shell.update(cx, |view, _| view.request_task("t1".into()));
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: TaskDetail {
                gid: "t1".into(),
                name: "Ship it".into(),
                completed: false,
                notes_md: String::new(),
                due_on: None,
                due_at: None,
                overdue: false,
                parent_gid: None,
                assignee: None,
                projects: Vec::new(),
                section_gid: None,
                modified_at: None,
                sync_pending: false,

                fields: Vec::new(),
            },
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |view, cx| {
            view.set_comment_draft("hello", window, cx);
            // What the Enter subscription does; no window in hand.
            view.request_comment_submit(cx);
        });
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render after Enter");

    assert_eq!(
        shell.update(cx, |view, cx| view.comment_draft(cx)),
        "",
        "the render pass must finish the Enter request"
    );
    let mut posted = 0;
    while let Ok(command) = sent.try_recv() {
        if matches!(command, asana_core::CoreCommand::AddComment { .. }) {
            posted += 1;
        }
    }
    assert_eq!(posted, 1, "Enter posts exactly one comment");
}

/// Switching tasks must not close and reopen the drawer: the pane stays mounted
/// with a skeleton until the next detail arrives.
#[gpui_kit::test]
fn switching_tasks_keeps_the_drawer_open_with_a_skeleton(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    shell.update(cx, |view, _| view.request_task("t1".into()));
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail("t1", "Ship it"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    assert!(!shell.update(cx, |view, _| view.drawer_loading()));

    // Selecting another task clears the payload but not the pane.
    shell.update(cx, |view, _| view.request_task("t2".into()));
    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        Some("t2".to_string())
    );
    assert!(
        shell.update(cx, |view, _| view.drawer_loading()),
        "the drawer must stay mounted while the detail is in flight"
    );

    // The placeholder must paint without panicking.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the skeleton");

    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t2".into(),
            task: detail("t2", "Other task"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    assert!(
        !shell.update(cx, |view, _| view.drawer_loading()),
        "the detail replaces the skeleton in place"
    );
}

/// A press that starts on a task row is a switch, not a dismissal: the drawer must
/// survive it, and only a genuine outside press closes it.
#[gpui_kit::test]
fn a_press_on_a_task_does_not_close_the_drawer(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail("t1", "Ship it"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        Some("t1".to_string())
    );

    // The row claims the press before it bubbles to the body pane.
    shell.update(cx, |view, _| view.claim_press());
    shell.update(cx, |view, cx| view.press_outside(cx));
    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        Some("t1".to_string()),
        "a press on a row must not close the drawer"
    );

    // A real press outside still closes it, and the claim does not linger.
    shell.update(cx, |view, cx| view.press_outside(cx));
    assert_eq!(
        shell.update(cx, |view, _| view.selected_task().map(str::to_string)),
        None,
        "a press outside the drawer still closes it"
    );
}

/// The header toggle is one control that flips both ways.
#[gpui_kit::test]
fn the_view_toggle_flips_between_list_and_board(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    assert_eq!(shell.update(cx, |view, _| view.view_mode()), ViewMode::List);

    shell.update(cx, |view, cx| view.toggle_view(cx));
    assert_eq!(
        shell.update(cx, |view, _| view.view_mode()),
        ViewMode::Board,
        "one press switches to the board"
    );

    shell.update(cx, |view, cx| view.toggle_view(cx));
    assert_eq!(
        shell.update(cx, |view, _| view.view_mode()),
        ViewMode::List,
        "the same control switches back"
    );

    // Both modes must paint with a drawer open.
    shell.update(cx, |view, cx| {
        view.request_task("t1".into());
        view.toggle_view(cx);
    });
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail("t1", "Ship it"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the board with a drawer");
}

/// The shell ships Catppuccin Macchiato, not the library default palette.
#[gpui_kit::test]
fn the_theme_is_catppuccin_macchiato(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        asana_app::theme::apply(cx);
        let theme = gpui_kit::component::Theme::global(cx);
        assert!(theme.is_dark(), "Macchiato is the dark side of the palette");
        assert_eq!(theme.background, gpui_kit::rgb(0x24273a).into());
        assert_eq!(theme.foreground, gpui_kit::rgb(0xcad3f5).into());
        assert_eq!(theme.border, gpui_kit::rgb(0x494d64).into());
        assert_eq!(theme.sidebar, gpui_kit::rgb(0x1e2030).into());
        assert_eq!(theme.primary, gpui_kit::rgb(0x8aadf4).into());
        assert_eq!(theme.colors.list_active, gpui_kit::rgb(0x494d64).into());
    });
}

/// Priority and Status chips render in both list rows and board cards.
#[gpui_kit::test]
fn custom_fields_render_in_both_views(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    let mut first = listed("t1", "First task", "s1");
    first.assignee_name = Some("Marco".into());
    first.fields = vec![
        FieldValue {
            gid: "cf1".into(),
            name: "Priority".into(),
            value: "High".into(),
            color: Some("magenta".into()),
        },
        FieldValue {
            gid: "cf1".into(),
            name: "Status".into(),
            value: "On track".into(),
            color: Some("green".into()),
        },
    ];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: vec![first],
            from_cache: false,
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the list with chips");

    shell.update(cx, |view, cx| view.toggle_view(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the board with chips");
}

/// A failed Inbox load explains itself, and Retry is one click away.
#[gpui_kit::test]
fn a_failed_inbox_load_is_reported_in_the_pane(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items: Vec::new(),
            unread: 0,
            error: Some("Asana refused the Inbox request (Forbidden).".into()),
        },
    );
    assert_eq!(
        shell.update(cx, |view, _| view.inbox_error().map(str::to_string)),
        Some("Asana refused the Inbox request (Forbidden).".to_string())
    );

    shell.update(cx, |view, cx| view.select_inbox(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the error banner");

    // A successful load clears it.
    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items: vec![inbox_item("n1", false, "Ship it")],
            unread: 1,
            error: None,
        },
    );
    assert!(
        shell
            .update(cx, |view, _| view.inbox_error().map(str::to_string))
            .is_none()
    );
}

/// The left circle toggles read state both ways, and each way reaches the core.
#[gpui_kit::test]
fn the_inbox_circle_toggles_read_and_unread(cx: &mut TestAppContext) {
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events_tx, events) = async_channel::bounded(8);
    let (window, shell) = open_shell(cx, CoreHandle::new_detached(commands, events));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items: vec![inbox_item("n1", true, "Ship it")],
            unread: 0,
            error: None,
        },
    );
    assert_eq!(shell.update(cx, |view, _| view.inbox_item_count()), 1);

    shell.update(cx, |view, cx| view.toggle_inbox_read("n1", cx));
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 1);
    shell.update(cx, |view, cx| view.toggle_inbox_read("n1", cx));
    assert_eq!(shell.update(cx, |view, _| view.unread_notifications()), 0);

    let mut unread = 0;
    let mut read = 0;
    while let Ok(command) = sent.try_recv() {
        match command {
            asana_core::CoreCommand::MarkNotificationsUnread { .. } => unread += 1,
            asana_core::CoreCommand::MarkNotificationsRead { .. } => read += 1,
            _ => {}
        }
    }
    assert_eq!((unread, read), (1, 1), "both directions reach the core");
}

/// The drawer renders custom-field chips and the due-date picker control.
#[gpui_kit::test]
fn the_drawer_shows_custom_fields(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    let mut task = detail("t1", "Ship it");
    task.fields = vec![
        FieldValue {
            gid: "cf1".into(),
            name: "Priority".into(),
            value: "High".into(),
            color: Some("magenta".into()),
        },
        FieldValue {
            gid: "cf1".into(),
            name: "Status".into(),
            value: "On track".into(),
            color: Some("green".into()),
        },
    ];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task,
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the drawer with fields and the date picker");
}

/// A board chip is editable: each click sends the next option for its field.
#[gpui_kit::test]
fn a_board_chip_cycles_the_next_option(cx: &mut TestAppContext) {
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events_tx, events) = async_channel::bounded(8);
    let (window, shell) = open_shell(cx, CoreHandle::new_detached(commands, events));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::CustomFieldsLoaded {
            fields: vec![CustomFieldDefinition {
                gid: "cf1".into(),
                name: "Priority".into(),
                kind: Some("enum".into()),
                options: vec![
                    FieldOption {
                        gid: "o1".into(),
                        name: "Low".into(),
                        color: Some("green".into()),
                    },
                    FieldOption {
                        gid: "o2".into(),
                        name: "High".into(),
                        color: Some("magenta".into()),
                    },
                ],

                projects: Vec::new(),
            }],
        },
    );
    let mut first = listed("t1", "First task", "s1");
    first.fields = vec![FieldValue {
        gid: "cf1".into(),
        name: "Priority".into(),
        value: "Low".into(),
        color: Some("green".into()),
    }];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: vec![first],
            from_cache: false,
        },
    );

    shell.update(cx, |view, cx| view.cycle_task_field("t1", "cf1", cx));

    let mut next = None;
    while let Ok(command) = sent.try_recv() {
        if let asana_core::CoreCommand::SetCustomField { values, .. } = command {
            next = Some(values);
        }
    }
    assert_eq!(next, Some(vec!["o2".to_string()]), "Low cycles to High");
}

/// The move button opens the section dropdown rather than jumping sections.
#[gpui_kit::test]
fn the_move_button_opens_the_section_menu(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![
                SectionSummary {
                    gid: "s1".into(),
                    name: "To do".into(),
                    position: 0,
                },
                SectionSummary {
                    gid: "s2".into(),
                    name: "Doing".into(),
                    position: 1,
                },
            ],
            tasks: vec![listed("t1", "First task", "s1")],
            from_cache: false,
        },
    );

    shell.update(cx, |view, cx| view.open_section_menu("t1", cx));
    assert!(shell.update(cx, |view, _| view.field_dropdown_open()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the section menu");
}

/// A field with options opens a dropdown, which renders above the list.
#[gpui_kit::test]
fn a_field_opens_a_dropdown(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    apply(
        cx,
        window,
        &shell,
        CoreEvent::CustomFieldsLoaded {
            fields: vec![CustomFieldDefinition {
                gid: "cf1".into(),
                name: "Priority".into(),
                kind: Some("enum".into()),
                options: vec![
                    FieldOption {
                        gid: "o1".into(),
                        name: "Low".into(),
                        color: Some("green".into()),
                    },
                    FieldOption {
                        gid: "o2".into(),
                        name: "High".into(),
                        color: Some("magenta".into()),
                    },
                ],

                projects: Vec::new(),
            }],
        },
    );
    let mut task = listed("t1", "First task", "s1");
    task.fields = vec![FieldValue {
        gid: "cf1".into(),
        name: "Priority".into(),
        value: "Low".into(),
        color: Some("green".into()),
    }];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: vec![task],
            from_cache: false,
        },
    );

    shell.update(cx, |view, cx| view.open_field_dropdown("t1", "cf1", cx));
    assert!(shell.update(cx, |view, _| view.field_dropdown_open()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the dropdown");
}

/// Copying a task link puts the Asana URL on the clipboard.
#[gpui_kit::test]
fn copying_a_task_link_uses_the_asana_url(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail("t1", "Task 1"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    shell.update(cx, |view, cx| view.copy_task_link(cx));

    let item = cx.read_from_clipboard().expect("a clipboard entry");
    assert_eq!(
        item.text().as_deref(),
        Some("https://app.asana.com/0/0/t1/f")
    );
}

/// Projects in the drawer collapse individually and group their fields.
#[gpui_kit::test]
fn the_drawer_groups_fields_by_project(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    apply(
        cx,
        window,
        &shell,
        CoreEvent::CustomFieldsLoaded {
            fields: vec![CustomFieldDefinition {
                gid: "cf1".into(),
                name: "Priority".into(),
                kind: Some("enum".into()),
                options: vec![FieldOption {
                    gid: "o1".into(),
                    name: "Low".into(),
                    color: Some("green".into()),
                }],
                projects: vec!["p1".into()],
            }],
        },
    );
    shell.update(cx, |view, _| view.request_task("t1".into()));
    let mut task = detail("t1", "Task 1");
    task.projects = vec![
        asana_core::ProjectRef {
            gid: "p1".into(),
            name: "Marco's first project".into(),
        },
        asana_core::ProjectRef {
            gid: "p2".into(),
            name: "Test".into(),
        },
    ];
    task.section_gid = Some("s1".into());
    task.fields = vec![FieldValue {
        gid: "cf1".into(),
        name: "Priority".into(),
        value: "Low".into(),
        color: Some("green".into()),
    }];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task,
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );

    shell.update(cx, |view, cx| view.toggle_project("p1", cx));
    assert!(shell.update(cx, |view, _| view.project_collapsed("p1")));
    shell.update(cx, |view, cx| view.toggle_project("p1", cx));
    assert!(!shell.update(cx, |view, _| view.project_collapsed("p1")));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the grouped projects");
}

/// A non-active project in the drawer offers its own sections.
#[gpui_kit::test]
fn a_second_project_offers_its_sections(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    let mut task = detail("t1", "Task 1");
    task.projects = vec![
        asana_core::ProjectRef {
            gid: "p1".into(),
            name: "Marco's first project".into(),
        },
        asana_core::ProjectRef {
            gid: "p2".into(),
            name: "Test".into(),
        },
    ];
    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task,
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ProjectSectionsLoaded {
            task_gid: "t1".into(),
            projects: vec![asana_core::ProjectSections {
                project_gid: "p2".into(),
                project_name: "Test".into(),
                current_section_gid: Some("s9".into()),
                sections: vec![
                    SectionSummary {
                        gid: "s9".into(),
                        name: "Backlogs".into(),
                        position: 0,
                    },
                    SectionSummary {
                        gid: "s10".into(),
                        name: "Doing".into(),
                        position: 1,
                    },
                ],
            }],
        },
    );

    shell.update(cx, |view, cx| {
        view.open_project_section_menu("t1", "p2", cx)
    });
    assert!(shell.update(cx, |view, _| view.field_dropdown_open()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the second project's section menu");
}

/// The detail event ends the loading state, so skeletons do not stick.
#[gpui_kit::test]
fn a_loaded_detail_clears_the_loading_state(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, _| view.request_task("t1".into()));
    assert!(shell.update(cx, |view, _| view.detail_pending()));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::TaskDetailLoaded {
            requested_gid: "t1".into(),
            task: detail("t1", "Task 1"),
            subtasks: Vec::new(),
            stories: Vec::new(),
        },
    );
    assert!(
        !shell.update(cx, |view, _| view.detail_pending()),
        "loading must end when the detail arrives"
    );

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the loaded drawer");
}

/// The loading cover stays until the first sync attempt finishes.
#[gpui_kit::test]
fn the_first_sync_cover_lifts_when_the_sync_ends(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    assert!(!shell.update(cx, |view, _| view.first_sync_finished()));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthSucceeded {
            me: UserSummary {
                gid: "u1".into(),
                name: "Ada".into(),
                email: None,
            },
        },
    );
    assert!(
        !shell.update(cx, |view, _| view.first_sync_finished()),
        "signing in starts the cover again"
    );

    // Render the cover itself.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the loading cover");

    apply(
        cx,
        window,
        &shell,
        CoreEvent::SyncStateChanged {
            syncing: false,
            last_synced_at: Some(0),
            progress: None,
        },
    );
    assert!(
        shell.update(cx, |view, _| view.first_sync_finished()),
        "the cover lifts when the first sync ends"
    );
}

/// The settings menu opens and offers clearing the cache.
#[gpui_kit::test]
fn the_settings_menu_offers_clearing_the_cache(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    shell.update(cx, |view, cx| view.open_settings_menu(cx));
    assert!(shell.update(cx, |view, _| view.field_dropdown_open()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the settings menu");
}

/// A field is only shown under the project that declares it, and not before its
/// attribution is known.
#[gpui_kit::test]
fn fields_wait_for_their_project_attribution(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());

    // Unknown until the definitions arrive: never shown under a project.
    assert!(!shell.update(cx, |view, _| {
        view.field_visible_for_project("Test", "p1")
    }));

    apply(
        cx,
        window,
        &shell,
        CoreEvent::CustomFieldsLoaded {
            fields: vec![
                CustomFieldDefinition {
                    gid: "cf1".into(),
                    name: "Test".into(),
                    kind: Some("enum".into()),
                    options: vec![FieldOption {
                        gid: "o1".into(),
                        name: "A".into(),
                        color: None,
                    }],
                    projects: vec!["p2".into()],
                },
                CustomFieldDefinition {
                    gid: "cf2".into(),
                    name: "Unattributed".into(),
                    kind: Some("enum".into()),
                    options: Vec::new(),
                    projects: Vec::new(),
                },
            ],
        },
    );

    assert!(!shell.update(cx, |view, _| {
        view.field_visible_for_project("Test", "p1")
    }));
    assert!(
        !shell.update(cx, |view, _| {
            view.field_visible_for_project("Unattributed", "p1")
        }),
        "a field with no attribution is not a workspace-wide field"
    );
    assert!(!shell.update(cx, |view, _| {
        view.field_visible_for_project("Other", "p1")
    }));
    assert!(shell.update(cx, |view, _| {
        view.field_visible_for_project("Test", "p2")
    }));
}

/// The PAT gate waits for the core's auth decision instead of flashing first.
#[gpui_kit::test]
fn the_pat_gate_waits_for_the_auth_decision(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    assert!(!shell.update(cx, |view, _| view.auth_decided()));

    // Before the decision the window shows the cover, not the PAT form.
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the cover before auth is decided");

    apply(cx, window, &shell, CoreEvent::AuthRequired { reason: None });
    assert!(shell.update(cx, |view, _| view.auth_decided()));

    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the PAT gate once auth is decided");
}

/// The settings menu lists saved accounts.
#[gpui_kit::test]
fn the_settings_menu_lists_accounts(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::AccountsChanged {
            accounts: vec![AccountSummary {
                gid: "u1".into(),
                name: "Ada".into(),
                email: Some("ada@example.com".into()),
            }],
            current: Some("u1".into()),
        },
    );
    assert_eq!(shell.update(cx, |view, _| view.account_count()), 1);

    shell.update(cx, |view, cx| view.open_settings_menu(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the account switcher");
}

/// The Activity pane must scroll with the wheel, not just clip its rows.
#[gpui_kit::test]
fn wheel_scrolls_the_inbox(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthSucceeded {
            me: UserSummary {
                gid: "u1".into(),
                name: "Ada".into(),
                email: None,
            },
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SyncStateChanged {
            syncing: false,
            last_synced_at: None,
            progress: None,
        },
    );
    let items = (0..40)
        .map(|i| inbox_item(&format!("n{i}"), false, &format!("Notice {i}")))
        .collect();
    apply(
        cx,
        window,
        &shell,
        CoreEvent::InboxLoaded {
            items,
            unread: 40,
            error: None,
        },
    );
    shell.update(cx, |view, cx| view.select_inbox(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the activity inbox");

    {
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_event(ScrollEvent {
            position: point(px(450.), px(400.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
    }

    let (offset, max, height, top) = shell.update(cx, |view, _| view.inbox_scroll_metrics());
    assert!(
        max > 0.,
        "the inbox viewport must be bounded (height {height} at {top})"
    );
    assert!(
        offset < 0.,
        "wheel should move the inbox up, got {offset} (max {max})"
    );
}

/// Each board column must scroll its own cards with the wheel.
#[gpui_kit::test]
fn wheel_scrolls_a_board_column(cx: &mut TestAppContext) {
    let (window, shell) = open_shell(cx, fake_core());
    apply(
        cx,
        window,
        &shell,
        CoreEvent::AuthSucceeded {
            me: UserSummary {
                gid: "u1".into(),
                name: "Ada".into(),
                email: None,
            },
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::SyncStateChanged {
            syncing: false,
            last_synced_at: None,
            progress: None,
        },
    );
    apply(
        cx,
        window,
        &shell,
        CoreEvent::ViewTasksLoaded {
            view_id: 1,
            container_gid: "p1".into(),
            sections: vec![SectionSummary {
                gid: "s1".into(),
                name: "To do".into(),
                position: 0,
            }],
            tasks: (0..30)
                .map(|i| listed(&format!("t{i}"), &format!("Task {i}"), "s1"))
                .collect(),
            from_cache: false,
        },
    );
    shell.update(cx, |view, cx| view.toggle_view(cx));
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |_view, cx| cx.notify());
        window.refresh();
    })
    .expect("render the board");

    {
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_event(ScrollEvent {
            position: point(px(400.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
    }

    let (offset, max, height, top, left, width) =
        shell.update(cx, |view, _| view.board_column_scroll_metrics("s1"));
    assert!(
        offset < 0.,
        "wheel should move a board column, got {offset} (max {max}, viewport {width}x{height} at {left},{top})"
    );
}
