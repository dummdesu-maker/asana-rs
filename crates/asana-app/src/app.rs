//! The three-pane workspace shell: auth gate, sidebar and virtualized task list.
//!
//! The shell owns no domain logic. It sends [`asana_core::CoreCommand`]s and
//! renders whatever [`asana_core::CoreEvent`]s arrive, filtering stale
//! selections by `view_id`.

use std::rc::Rc;
use std::time::Instant;

use chrono::{DateTime, Local, NaiveDate, Timelike};

use asana_core::{
    AccountSummary, CoreCommand, CoreEvent, CoreHandle, CustomFieldDefinition, DueUpdate,
    FieldValue, InboxItem, ProjectSections, ProjectSummary, SearchTaskEntry, SectionSummary,
    StoryItem, TaskDetail, TaskListItem, ToastLevel, UserSummary, ViewMode, WorkspaceSummary,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::VirtualListScrollHandle;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    date_picker::{DatePicker, DatePickerEvent, DatePickerState, DateTime as PickerDateTime},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    label::Label,
    notification::{Notification, NotificationType},
    scroll::ScrollableElement as _,
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    text::TextView,
    v_flex, v_virtual_list,
};
use gpui_kit::*;

actions!(asana_app_shortcuts, [TogglePalette, CloseOverlay]);

/// Work an input asks for on Enter.
///
/// Input subscriptions are handed a context but no window, and clearing an
/// InputState (or opening the drawer pickers) needs one, so the intent is
/// recorded here and executed by the next render, which has both.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingSubmit {
    /// Commit the PAT from the auth gate.
    SignIn,
    /// Create the subtask typed into the composer.
    Subtask,
    /// Post the comment typed into the composer.
    Comment,
    /// Open the best palette hit for the current query.
    PaletteTop,
}

/// One app-local notice: sign-in, sync failures, rejected writes, connectivity.
#[derive(Clone)]
struct NotificationEntry {
    id: u64,
    level: ToastLevel,
    title: String,
    body: String,
    at: DateTime<Local>,
}

/// Which inbox is showing: Asana's server-side Inbox, or the app's own notices.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InboxSource {
    Activity,
    System,
}

/// Which half of the server-side Inbox is showing. The Notifications API has no
/// archive, so read/unread is the only split.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InboxFilter {
    Inbox,
    Read,
}

/// One flattened row of the center list: a section header or a task.
#[derive(Clone)]
enum Row {
    Section { gid: String, name: String },
    Task(TaskListItem),
}

/// Root view of the application.
pub struct AppShell {
    core: CoreHandle,
    pat_input: Entity<InputState>,
    pat_error: Option<String>,
    authenticated: bool,
    connecting: bool,
    workspaces: Vec<WorkspaceSummary>,
    users: Vec<UserSummary>,
    active_workspace: Option<String>,
    projects: Vec<ProjectSummary>,
    sections: Vec<SectionSummary>,
    collapsed_sections: Vec<String>,
    tasks: Vec<TaskListItem>,
    active_container: Option<String>,
    view_mode: ViewMode,
    syncing: bool,
    status: Option<(ToastLevel, String)>,
    view_id: u64,
    rows: Vec<Row>,
    row_sizes: Rc<Vec<Size<Pixels>>>,
    bench_start: Option<Instant>,
    bench_reported: bool,
    detail: Option<TaskDetail>,
    subtasks: Vec<TaskListItem>,
    stories: Vec<StoryItem>,
    search_index: Vec<SearchTaskEntry>,
    palette_open: bool,
    palette_input: Option<Entity<InputState>>,
    selected_task: Option<String>,
    /// The gid the drawer is waiting on, so a detail response that arrives after
    /// the drawer closed cannot reopen it.
    pending_detail: Option<String>,
    title_edit: Option<Entity<InputState>>,
    notes_edit: Option<Entity<TextareaState>>,
    pending_toasts: Vec<(ToastLevel, String)>,
    /// Set by a press that starts on a task row or card, so the body pane does not
    /// treat it as a press outside the drawer.
    drawer_press_claimed: bool,
    /// Enter pressed somewhere; resolved by the next render, which has a window.
    pending_submit: Option<PendingSubmit>,
    _activation: Option<Subscription>,
    _pat_subscription: Option<Subscription>,
    _subtask_subscription: Option<Subscription>,
    _comment_subscription: Option<Subscription>,
    _palette_subscription: Option<Subscription>,
    subtask_input: Entity<InputState>,
    comment_input: Entity<InputState>,
    notifications: Vec<NotificationEntry>,
    /// Asana's Inbox for the active workspace, newest first.
    inbox_items: Vec<InboxItem>,
    inbox_unread: usize,
    /// Why the last Inbox load failed, shown in the pane when it is empty.
    inbox_error: Option<String>,
    /// True once the first sync after sign-in has finished (success or not).
    first_sync_done: bool,
    /// The workspace's custom fields, with the options an edit can choose from.
    custom_fields: Vec<CustomFieldDefinition>,
    /// gid -> definition and name -> gid: a chip lookup must not scan 300+.
    field_by_gid: std::collections::HashMap<String, CustomFieldDefinition>,
    field_gid_by_name: std::collections::HashMap<String, String>,
    /// Native scroll handles: with the fast renderer, a tracked overflow
    /// element is what actually moves on the wheel.
    drawer_scroll: ScrollHandle,
    inbox_scroll: ScrollHandle,
    /// One vertical scroll handle per board column, keyed by section gid.
    column_scrolls: std::collections::HashMap<String, ScrollHandle>,
    list_scroll: VirtualListScrollHandle,
    /// Native scroll handles: with the fast renderer, a tracked overflow
    /// element is what actually moves on the wheel.
    /// Whether the sidebar shows every project or just the recent few.
    show_all_projects: bool,
    /// Native scroll handles: gpui keeps the scroll state in the handle.
    /// How many projects the expanded list and each board column show.
    project_limit: usize,
    board_card_limit: usize,
    inbox_row_limit: usize,
    /// Whether the core has decided about auth yet; until then the window shows
    /// the loading screen instead of flashing the PAT gate.
    auth_checked: bool,
    /// Saved accounts for the settings switcher, and which one is current.
    accounts: Vec<AccountSummary>,
    current_account: Option<String>,
    /// Sections of every project the open task belongs to.
    project_sections: Vec<ProjectSections>,
    /// The open dropdown menu, and where the click landed.
    field_menu: Option<OptionMenu>,
    /// Set when a menu action ran: its click must not reach the row or reopen a
    /// menu. Timed, because a one-shot flag could swallow a later real click.
    suppress_click_until: Option<Instant>,
    /// Projects whose field list the drawer has collapsed.
    collapsed_projects: Vec<String>,
    /// The calendar under the drawer's due row.
    date_picker: Option<Entity<DatePickerState>>,
    _date_subscription: Option<Subscription>,
    show_inbox: bool,
    inbox_source: InboxSource,
    inbox_filter: InboxFilter,
    next_notification_id: u64,
    bootstrapped: bool,
    _pump: Task<()>,
}

impl AppShell {
    /// Builds the shell, starts the event pump and asks the core to load.
    pub fn new(core: CoreHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pat_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Paste your Asana PAT"));

        let subtask_input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a subtask"));
        let comment_input = cx.new(|cx| InputState::new(window, cx).placeholder("Write a comment"));

        cx.bind_keys([
            KeyBinding::new("ctrl-k", TogglePalette, None),
            KeyBinding::new("cmd-k", TogglePalette, None),
            KeyBinding::new("escape", CloseOverlay, None),
        ]);

        // Enter is the only keyboard path into these inputs. The handler cannot
        // touch a window, so it records the intent and the render pass finishes
        // the job.
        let subscribe_enter = |input: &Entity<InputState>,
                               submit: PendingSubmit,
                               cx: &mut Context<Self>|
         -> Subscription {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.pending_submit = Some(submit);
                    cx.notify();
                }
            })
        };
        let pat_subscription = subscribe_enter(&pat_input, PendingSubmit::SignIn, cx);
        let subtask_subscription = subscribe_enter(&subtask_input, PendingSubmit::Subtask, cx);
        let comment_subscription = subscribe_enter(&comment_input, PendingSubmit::Comment, cx);

        let activation = cx.observe_window_activation(window, |this, window, cx| {
            let focused = window.is_window_active();
            this.send(CoreCommand::SetWindowFocused(focused));
            cx.notify();
        });

        let events = core.events.clone();
        let pump = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |shell, cx| {
                    shell.apply(event, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        let _ = core.commands.send(CoreCommand::Init);

        Self {
            core,
            pat_input,
            pat_error: None,
            authenticated: false,
            connecting: false,
            workspaces: Vec::new(),
            users: Vec::new(),
            active_workspace: None,
            projects: Vec::new(),
            sections: Vec::new(),
            collapsed_sections: Vec::new(),
            tasks: Vec::new(),
            active_container: None,
            view_mode: ViewMode::List,
            syncing: false,
            status: None,
            view_id: 0,
            rows: Vec::new(),
            row_sizes: Rc::new(Vec::new()),
            bench_start: None,
            bench_reported: false,
            detail: None,
            subtasks: Vec::new(),
            stories: Vec::new(),
            search_index: Vec::new(),
            palette_open: false,
            palette_input: None,
            selected_task: None,
            pending_detail: None,
            title_edit: None,
            notes_edit: None,
            pending_toasts: Vec::new(),
            drawer_press_claimed: false,
            pending_submit: None,
            _pat_subscription: Some(pat_subscription),
            _subtask_subscription: Some(subtask_subscription),
            _comment_subscription: Some(comment_subscription),
            _palette_subscription: None,
            subtask_input,
            comment_input,
            notifications: Vec::new(),
            inbox_items: Vec::new(),
            inbox_unread: 0,
            inbox_error: None,
            first_sync_done: false,
            custom_fields: Vec::new(),
            field_by_gid: std::collections::HashMap::new(),
            field_gid_by_name: std::collections::HashMap::new(),
            show_all_projects: false,
            drawer_scroll: ScrollHandle::new(),
            inbox_scroll: ScrollHandle::new(),
            column_scrolls: std::collections::HashMap::new(),
            list_scroll: VirtualListScrollHandle::new(),
            project_limit: 60,
            board_card_limit: 60,
            inbox_row_limit: 60,
            auth_checked: false,
            accounts: Vec::new(),
            current_account: None,
            project_sections: Vec::new(),
            field_menu: None,
            suppress_click_until: None,
            collapsed_projects: Vec::new(),
            date_picker: None,
            _date_subscription: None,
            show_inbox: false,
            inbox_source: InboxSource::Activity,
            inbox_filter: InboxFilter::Inbox,
            next_notification_id: 1,
            bootstrapped: false,
            _activation: Some(activation),
            _pump: pump,
        }
    }

    /// Enables `--bench-startup` reporting from this instant.
    pub fn set_bench_start(&mut self, start: Option<Instant>) {
        self.bench_start = start;
    }

    /// Whether the auth gate has been cleared.
    pub fn authenticated(&self) -> bool {
        self.authenticated
    }

    /// Titles currently rendered in the center list.
    pub fn task_names(&self) -> Vec<String> {
        self.tasks.iter().map(|task| task.name.clone()).collect()
    }

    /// Whether a sign-in attempt is in flight.
    pub fn is_connecting(&self) -> bool {
        self.connecting
    }

    /// Simulates pressing Connect without a live core (UI tests only).
    #[doc(hidden)]
    pub fn begin_connecting(&mut self) {
        self.connecting = true;
        self.pat_error = None;
    }

    /// Types into the comment composer (UI tests only).
    #[doc(hidden)]
    pub fn set_comment_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.comment_input
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Current comment composer text (UI tests only).
    #[doc(hidden)]
    pub fn comment_draft(&self, cx: &App) -> String {
        self.comment_input.read(cx).value().to_string()
    }

    /// Submits the comment composer the way its Send button and Enter do.
    #[doc(hidden)]
    pub fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_comment(window, cx);
    }

    /// Records what the comment composer's Enter handler records, so a test can
    /// exercise the render pass that finishes it (UI tests only).
    #[doc(hidden)]
    pub fn request_comment_submit(&mut self, cx: &mut Context<Self>) {
        self.pending_submit = Some(PendingSubmit::Comment);
        cx.notify();
    }

    /// Task currently open in the detail drawer.
    pub fn selected_task(&self) -> Option<&str> {
        self.selected_task.as_deref()
    }

    /// Whether the drawer is mounted with a placeholder instead of a task
    /// (UI tests only).
    #[doc(hidden)]
    pub fn drawer_loading(&self) -> bool {
        self.selected_task.is_some() && self.detail.is_none()
    }

    /// Number of app-local notices (the System side of the Inbox).
    pub fn notification_count(&self) -> usize {
        self.notifications.len()
    }

    /// Unread count of the server-side Inbox, which is the sidebar badge.
    pub fn unread_notifications(&self) -> usize {
        self.inbox_unread
    }

    /// Number of server-side Inbox rows.
    pub fn inbox_item_count(&self) -> usize {
        self.inbox_items.len()
    }

    /// Board column diagnostics: (offset, max offset, height, top, x, width).
    #[doc(hidden)]
    pub fn board_column_scroll_metrics(&self, section_gid: &str) -> (f32, f32, f32, f32, f32, f32) {
        let Some(handle) = self.column_scrolls.get(section_gid) else {
            return (0., 0., 0., 0., 0., 0.);
        };
        let bounds = handle.bounds();
        (
            handle.offset().y.into(),
            handle.max_offset().y.into(),
            bounds.size.height.into(),
            bounds.origin.y.into(),
            bounds.origin.x.into(),
            bounds.size.width.into(),
        )
    }

    /// Inbox scroll diagnostics: (offset, max offset, viewport height, viewport top).
    #[doc(hidden)]
    pub fn inbox_scroll_metrics(&self) -> (f32, f32, f32, f32) {
        let bounds = self.inbox_scroll.bounds();
        (
            self.inbox_scroll.offset().y.into(),
            self.inbox_scroll.max_offset().y.into(),
            bounds.size.height.into(),
            bounds.origin.y.into(),
        )
    }

    /// Number of read rows, for the Read half of the Activity list.
    pub fn read_notification_count(&self) -> usize {
        self.inbox_items.iter().filter(|item| item.is_read).count()
    }

    /// Whether the inbox view is showing.
    pub fn inbox_open(&self) -> bool {
        self.show_inbox
    }

    /// Comment texts currently rendered in the drawer (UI tests only).
    #[doc(hidden)]
    pub fn comment_feed(&self) -> Vec<String> {
        self.stories
            .iter()
            .map(|story| story.text_md.clone())
            .collect()
    }

    /// Opens the palette (UI tests only).
    #[doc(hidden)]
    pub fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(window, cx);
    }

    /// Opens the best palette hit, exactly as Enter does (UI tests only).
    #[doc(hidden)]
    pub fn submit_palette_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_pending_submit(PendingSubmit::PaletteTop, window, cx);
    }

    /// Current center-pane mode (UI tests only).
    #[doc(hidden)]
    pub fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    /// Whether the command palette is open.
    pub fn palette_open(&self) -> bool {
        self.palette_open
    }

    /// Current selection generation.
    pub fn current_view_id(&self) -> u64 {
        self.view_id
    }

    /// Applies one core event (also used by UI tests).
    #[doc(hidden)]
    pub fn handle_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        self.apply(event, cx);
    }

    /// Seeds list state without going through the core (UI tests only).
    #[doc(hidden)]
    pub fn set_test_state(&mut self, view_id: u64, tasks: Vec<TaskListItem>) {
        self.view_id = view_id;
        self.tasks = tasks;
        self.rebuild_rows();
    }

    fn send(&self, command: CoreCommand) {
        let _ = self.core.commands.send(command);
    }

    fn apply(&mut self, event: CoreEvent, _cx: &mut Context<Self>) {
        match event {
            CoreEvent::AuthRequired { reason } => {
                self.auth_checked = true;
                self.authenticated = false;
                self.connecting = false;
                self.pat_error = reason;
                self.bootstrapped = false;
                self.show_inbox = false;
                self.selected_task = None;
                self.pending_detail = None;
                self.detail = None;
                self.first_sync_done = false;
            }
            CoreEvent::AuthSucceeded { me } => {
                self.auth_checked = true;
                self.authenticated = true;
                self.connecting = false;
                self.pat_error = None;
                self.first_sync_done = false;
                if !self
                    .notifications
                    .first()
                    .is_some_and(|entry| entry.title == "Signed in")
                {
                    self.record_notification(
                        ToastLevel::Info,
                        "Signed in".to_string(),
                        format!("You are signed in as {}.", me.name),
                    );
                }
            }
            CoreEvent::SnapshotLoaded {
                workspaces,
                active_workspace_gid,
                projects,
                users,
                active_container_gid,
                view_id,
                sections,
                tasks,
                searchable_tasks,
                view_mode,
            } => {
                self.workspaces = workspaces;
                self.users = users;
                self.active_workspace = active_workspace_gid;
                self.projects = projects;
                self.search_index = searchable_tasks;
                // Only the first snapshot decides where the user is and how the
                // pane is rendered; later ones must not yank the pane back to the
                // persisted container or view mode mid-interaction.
                if !self.bootstrapped {
                    self.bootstrapped = true;
                    self.active_container = active_container_gid;
                    self.view_id = view_id;
                    self.sections = sections;
                    self.tasks = tasks;
                    self.view_mode = view_mode;
                }
                self.rebuild_rows();
                #[cfg(debug_assertions)]
                if self.selected_task.is_none()
                    && let Ok(gid) = std::env::var("ASANA_DEBUG_OPEN_TASK")
                    && !gid.trim().is_empty()
                {
                    // Diagnostics: open the drawer for a gid without clicking.
                    self.request_task(gid.trim().to_string());
                }
            }
            CoreEvent::WorkspaceDataUpdated {
                workspace_gid: _,
                projects,
                users,
            } => {
                self.projects = projects;
                self.users = users;
            }
            CoreEvent::ViewTasksLoaded {
                view_id,
                container_gid,
                sections,
                tasks,
                from_cache,
            } => {
                if view_id < self.view_id {
                    return;
                }
                // A response for a container the user has left must not rebind the
                // pane, close the drawer, or replace the visible rows.
                if let Some(active) = &self.active_container
                    && active != &container_gid
                {
                    return;
                }
                self.active_container = Some(container_gid);
                self.view_id = view_id;
                self.sections = sections;
                self.tasks = tasks;
                if !from_cache {
                    self.syncing = false;
                    self.status = None;
                }
                let entries: Vec<SearchTaskEntry> =
                    self.tasks.iter().map(Self::search_entry).collect();
                for entry in entries {
                    self.merge_search_entry(entry);
                }
                self.rebuild_rows();
            }
            CoreEvent::TaskUpdated { task, detail } => {
                if let Some(detail) = detail
                    && self.selected_task.as_deref() == Some(detail.gid.as_str())
                {
                    self.detail = Some(detail);
                }
                self.merge_search_entry(Self::search_entry(&task));
                self.replace_task(task);
            }
            CoreEvent::TaskCreated {
                container_gid,
                task,
                ..
            } => {
                self.merge_search_entry(Self::search_entry(&task));
                // A create that joined no container (a subtask) has no row in the
                // list; pushing it here is what ghosted subtasks into the pane.
                let belongs = matches!(
                    (&container_gid, &self.active_container),
                    (Some(created), Some(active)) if created == active
                );
                if belongs {
                    self.tasks.push(task);
                    self.rebuild_rows();
                }
            }
            CoreEvent::TempIdReplaced { temp_gid, gid } => {
                for task in &mut self.tasks {
                    if task.gid == temp_gid {
                        task.gid = gid.clone();
                    }
                }
                for subtask in &mut self.subtasks {
                    if subtask.gid == temp_gid {
                        subtask.gid = gid.clone();
                    }
                }
                for story in &mut self.stories {
                    if story.gid == temp_gid {
                        story.gid = gid.clone();
                    }
                }
                if let Some(entry) = self
                    .search_index
                    .iter_mut()
                    .find(|entry| entry.gid == temp_gid)
                {
                    entry.gid = gid.clone();
                }
                if self.selected_task.as_deref() == Some(temp_gid.as_str()) {
                    self.selected_task = Some(gid.clone());
                    self.pending_detail = Some(gid.clone());
                }
                if let Some(detail) = self.detail.as_mut()
                    && detail.gid == temp_gid
                {
                    detail.gid = gid.clone();
                }
                self.rebuild_rows();
            }
            CoreEvent::TaskDeleted { task_gid } => {
                self.tasks.retain(|task| task.gid != task_gid);
                self.search_index.retain(|entry| entry.gid != task_gid);
                self.rebuild_rows();
            }
            CoreEvent::TaskDetailLoaded {
                requested_gid,
                task,
                subtasks,
                stories,
            } => {
                if self.pending_detail.as_deref() != Some(requested_gid.as_str())
                    && self.selected_task.as_deref() != Some(requested_gid.as_str())
                {
                    return;
                }
                // A refresh of the task already on screen (a new comment) must
                // not throw away an edit in progress.
                let switching = self.selected_task.as_deref() != Some(requested_gid.as_str());
                self.selected_task = Some(requested_gid.clone());
                // The detail arrived: skeletons give way to the real content.
                self.pending_detail = None;
                if switching {
                    self.title_edit = None;
                    self.notes_edit = None;
                }
                // Only the project being viewed starts unfolded; the task's
                // other projects stay tucked away until asked for. With no open
                // project (My Tasks) there is nothing to unfold against.
                if let Some(active) = self.active_container.clone() {
                    for project in &task.projects {
                        if project.gid != active
                            && !self
                                .collapsed_projects
                                .iter()
                                .any(|gid| gid == &project.gid)
                        {
                            self.collapsed_projects.push(project.gid.clone());
                        }
                    }
                }
                self.detail = Some(task);
                self.subtasks = subtasks;
                self.stories = stories;
            }
            CoreEvent::StoryAdded {
                task_gid, story, ..
            } => {
                if self.selected_task.as_deref() == Some(task_gid.as_str()) {
                    self.upsert_story(story);
                }
            }
            CoreEvent::CustomFieldsLoaded { fields } => {
                self.custom_fields = fields;
                self.field_by_gid = self
                    .custom_fields
                    .iter()
                    .map(|definition| (definition.gid.clone(), definition.clone()))
                    .collect();
                self.field_gid_by_name = self
                    .custom_fields
                    .iter()
                    .map(|definition| (definition.name.clone(), definition.gid.clone()))
                    .collect();
            }
            CoreEvent::AccountsChanged { accounts, current } => {
                self.accounts = accounts;
                self.current_account = current;
            }
            CoreEvent::ProjectSectionsLoaded { task_gid, projects } => {
                if self.selected_task.as_deref() == Some(task_gid.as_str()) {
                    self.project_sections = projects;
                }
            }
            CoreEvent::InboxLoaded {
                items,
                unread,
                error,
            } => {
                self.inbox_items = items;
                self.inbox_unread = unread;
                self.inbox_error = error;
            }
            CoreEvent::SyncStateChanged { syncing, .. } => {
                self.syncing = syncing;
                // The very first refresh has finished (even if it failed): the
                // loading cover can give way to the real UI.
                if !syncing && self.authenticated {
                    self.first_sync_done = true;
                }
            }
            CoreEvent::Toast { level, message } => {
                self.connecting = false;
                if !self.authenticated && level == ToastLevel::Error {
                    self.pat_error = Some(message.clone());
                }
                self.push_notification(level, message);
            }
        }
    }

    /// Replaces a row that is already on screen.
    ///
    /// TaskUpdated fires for every settled write, including tasks the active
    /// container does not list (a subtask, or a task homed in another project).
    /// Appending those ghosted them into the pane until the next refresh, so a
    /// gid the list has never shown is ignored here: TaskCreated is the only
    /// event that inserts a row.
    fn replace_task(&mut self, task: TaskListItem) {
        if let Some(existing) = self.tasks.iter_mut().find(|item| item.gid == task.gid) {
            *existing = task;
            self.rebuild_rows();
        }
    }

    /// Adds or replaces one comment in the drawer feed.
    ///
    /// The same comment arrives twice, first optimistically under a temp gid and
    /// then from the server. Re-keying the temp gid plus upserting by gid is what
    /// keeps it from rendering twice.
    fn upsert_story(&mut self, story: StoryItem) {
        if let Some(existing) = self.stories.iter_mut().find(|item| item.gid == story.gid) {
            *existing = story;
        } else {
            self.stories.push(story);
        }
    }

    /// Palette entry for a list row (the index is kept incrementally, per
    /// SPEC4 section 4.3, so the palette does not go stale between snapshots).
    fn search_entry(task: &TaskListItem) -> SearchTaskEntry {
        SearchTaskEntry {
            gid: task.gid.clone(),
            name: task.name.clone(),
            project_name: None,
            completed: task.completed,
        }
    }

    fn merge_search_entry(&mut self, mut entry: SearchTaskEntry) {
        match self
            .search_index
            .iter_mut()
            .find(|item| item.gid == entry.gid)
        {
            Some(existing) => {
                // List rows carry no project name; dropping the indexed one
                // would empty the palette subtitle until the next snapshot.
                if entry.project_name.is_none() {
                    entry.project_name = existing.project_name.take();
                }
                *existing = entry;
            }
            None => self.search_index.push(entry),
        }
    }

    fn rebuild_rows(&mut self) {
        let mut rows: Vec<Row> = Vec::new();
        for section in &self.sections {
            rows.push(Row::Section {
                gid: section.gid.clone(),
                name: section.name.clone(),
            });
            if self.section_is_collapsed(&section.gid) {
                continue;
            }
            for task in self
                .tasks
                .iter()
                .filter(|task| task.section_gid.as_deref() == Some(section.gid.as_str()))
            {
                rows.push(Row::Task(task.clone()));
            }
        }
        for task in self.tasks.iter().filter(|task| task.section_gid.is_none()) {
            rows.push(Row::Task(task.clone()));
        }

        let unchanged = self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(rows.iter())
                .all(|(old, new)| match (old, new) {
                    (Row::Section { gid: a, name: b }, Row::Section { gid: c, name: d }) => {
                        a == c && b == d
                    }
                    (Row::Task(a), Row::Task(b)) => a == b,
                    _ => false,
                });
        if unchanged {
            return;
        }

        self.row_sizes = Rc::new(
            rows.iter()
                .map(|row| Size {
                    width: px(1200.),
                    height: match row {
                        Row::Section { .. } => px(40.),
                        Row::Task(_) => px(46.),
                    },
                })
                .collect(),
        );
        self.rows = rows;
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let token = self.pat_input.read(cx).value().to_string();
        if token.trim().is_empty() {
            self.pat_error = Some("The personal access token is empty".to_string());
            return;
        }
        self.connecting = true;
        self.pat_error = None;
        self.send(CoreCommand::SavePat(token.trim().into()));
    }

    fn select_project(&mut self, project_gid: String, cx: &mut Context<Self>) {
        self.show_inbox = false;
        self.close_drawer(cx);
        self.view_id += 1;
        self.active_container = Some(project_gid.clone());
        self.send(CoreCommand::SelectProject {
            view_id: self.view_id,
            project_gid,
        });
        cx.notify();
    }

    /// Records a notice for the System side of the Inbox and shows it as a toast.
    fn push_notification(&mut self, level: ToastLevel, message: String) {
        let (title, body) = split_notification(&message);
        self.record_notification(level, title, body);
        self.pending_toasts.push((level, message.clone()));
        self.status = Some((level, message));
    }

    /// Adds a System entry without a toast; used for events that already have
    /// their own UI (sign-in) or repeat too often to interrupt.
    fn record_notification(&mut self, level: ToastLevel, title: String, body: String) {
        let id = self.next_notification_id;
        self.next_notification_id += 1;
        self.notifications.insert(
            0,
            NotificationEntry {
                id,
                level,
                title,
                body,
                at: Local::now(),
            },
        );
        // The System side is a session log, not a queue: keep it bounded.
        self.notifications.truncate(200);
    }

    /// Opens the Inbox on Asana's Activity list and refreshes it.
    #[doc(hidden)]
    pub fn select_inbox(&mut self, cx: &mut Context<Self>) {
        self.show_inbox = true;
        self.inbox_source = InboxSource::Activity;
        self.send(CoreCommand::RefreshInbox);
        cx.notify();
    }

    /// Records a press that started on drawer chrome — a row, a card or a header
    /// control (UI tests only).
    #[doc(hidden)]
    pub fn claim_press(&mut self) {
        self.claim_drawer_press();
    }

    /// Runs the press-outside decision (UI tests only).
    #[doc(hidden)]
    pub fn press_outside(&mut self, cx: &mut Context<Self>) {
        self.press_outside_drawer(cx);
    }

    /// Records that the current press started on a task row or card.
    fn claim_drawer_press(&mut self) {
        self.drawer_press_claimed = true;
    }

    /// What a press outside the drawer does: close it, unless the press started
    /// on a row, which is a task switch and not a dismissal.
    ///
    /// Rows claim the press on mouse-down, before this bubbles, so the drawer
    /// never unmounts between clicking one task and clicking the next.
    fn press_outside_drawer(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.drawer_press_claimed) {
            return;
        }
        if self.selected_task.is_some() {
            self.close_drawer(cx);
        }
    }

    /// Marks one Activity row read (UI tests drive this).
    #[doc(hidden)]
    pub fn mark_item_read(&mut self, gid: &str, cx: &mut Context<Self>) {
        self.mark_inbox_item_read(gid.to_string(), cx);
    }

    /// Marks the whole Activity list read (UI tests drive this).
    #[doc(hidden)]
    pub fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        self.mark_all_inbox_read(cx);
    }

    /// Toggles one Activity row's read state (UI tests drive this).
    #[doc(hidden)]
    pub fn toggle_inbox_read(&mut self, gid: &str, cx: &mut Context<Self>) {
        self.toggle_inbox_item(gid.to_string(), cx);
    }

    /// The last Inbox load failure, as shown in the pane (UI tests only).
    #[doc(hidden)]
    pub fn inbox_error(&self) -> Option<&str> {
        self.inbox_error.as_deref()
    }

    /// Opens the Inbox on the System side (UI tests only).
    #[doc(hidden)]
    pub fn select_system_inbox(&mut self, cx: &mut Context<Self>) {
        self.show_inbox = true;
        self.select_inbox_source(InboxSource::System, cx);
    }

    /// Switches between Asana's Inbox and the app's own notices.
    fn select_inbox_source(&mut self, source: InboxSource, cx: &mut Context<Self>) {
        self.inbox_source = source;
        if source == InboxSource::Activity {
            self.send(CoreCommand::RefreshInbox);
        }
        cx.notify();
    }

    fn select_inbox_filter(&mut self, filter: InboxFilter, cx: &mut Context<Self>) {
        self.inbox_filter = filter;
        cx.notify();
    }

    /// Marks one server notification read, optimistically and then via the core.
    fn mark_inbox_item_read(&mut self, gid: String, cx: &mut Context<Self>) {
        let Some(item) = self.inbox_items.iter_mut().find(|item| item.gid == gid) else {
            return;
        };
        if item.is_read {
            return;
        }
        item.is_read = true;
        self.inbox_unread = self.inbox_unread.saturating_sub(1);
        self.send(CoreCommand::MarkNotificationsRead { gids: vec![gid] });
        cx.notify();
    }

    /// Marks one server notification unread again, optimistically then via the core.
    fn mark_inbox_item_unread(&mut self, gid: String, cx: &mut Context<Self>) {
        let Some(item) = self.inbox_items.iter_mut().find(|item| item.gid == gid) else {
            return;
        };
        if !item.is_read {
            return;
        }
        item.is_read = false;
        self.inbox_unread = self.inbox_unread.saturating_add(1);
        self.send(CoreCommand::MarkNotificationsUnread { gids: vec![gid] });
        cx.notify();
    }

    /// The left-hand circle on an Activity row: read when unread, unread when read.
    fn toggle_inbox_item(&mut self, gid: String, cx: &mut Context<Self>) {
        let read = self
            .inbox_items
            .iter()
            .find(|item| item.gid == gid)
            .map(|item| item.is_read);
        match read {
            Some(true) => self.mark_inbox_item_unread(gid, cx),
            Some(false) => self.mark_inbox_item_read(gid, cx),
            None => {}
        }
    }

    /// Marks the whole Activity list read, optimistically and then via the core.
    fn mark_all_inbox_read(&mut self, cx: &mut Context<Self>) {
        if self.inbox_unread == 0 {
            return;
        }
        for item in &mut self.inbox_items {
            item.is_read = true;
        }
        self.inbox_unread = 0;
        self.send(CoreCommand::MarkAllNotificationsRead);
        cx.notify();
    }

    fn clear_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifications.clear();
        cx.notify();
    }

    fn container_title(&self) -> String {
        let Some(container) = &self.active_container else {
            return "Select a project".to_string();
        };
        self.projects
            .iter()
            .find(|project| &project.gid == container)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "My Tasks".to_string())
    }

    // ---------------------------------------------------------------- drawer

    fn open_task(&mut self, task_gid: String, window: &mut Window, cx: &mut Context<Self>) {
        self.request_task(task_gid);
        self.date_picker = None;
        self._date_subscription = None;
        self.build_date_picker(window, cx);
        cx.notify();
    }

    /// Selects a task and asks the core for its detail.
    ///
    /// Split from [`Self::open_task`] because the pickers need a `Window`;
    /// tests drive this exact path.
    #[doc(hidden)]
    pub fn request_task(&mut self, task_gid: String) {
        self.selected_task = Some(task_gid.clone());
        self.pending_detail = Some(task_gid.clone());
        self.title_edit = None;
        self.notes_edit = None;
        self.detail = None;
        self.subtasks.clear();
        self.stories.clear();
        self.project_sections.clear();
        self.send(CoreCommand::SelectTask {
            requested_gid: task_gid.clone(),
            task_gid,
        });
    }

    /// Closes the drawer and forgets the in-flight detail request.
    #[doc(hidden)]
    pub fn close_drawer(&mut self, cx: &mut Context<Self>) {
        self.selected_task = None;
        self.pending_detail = None;
        self.detail = None;
        self.title_edit = None;
        self.notes_edit = None;
        cx.notify();
    }

    /// Rebuilds the assignee and section pickers for the open task.
    fn begin_title_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.clone() else {
            return;
        };
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(detail.name.clone(), window, cx);
            state
        });
        self.title_edit = Some(input);
        cx.notify();
    }

    fn save_title(&mut self, cx: &mut Context<Self>) {
        let (Some(input), Some(task_gid)) = (self.title_edit.clone(), self.selected_task.clone())
        else {
            return;
        };
        let name = input.read(cx).value().to_string();
        if name.trim().is_empty() {
            return;
        }
        // Nothing changed: a PUT here would only churn the echo registry.
        if self
            .detail
            .as_ref()
            .is_some_and(|detail| detail.name == name)
        {
            self.title_edit = None;
            cx.notify();
            return;
        }
        self.send(CoreCommand::UpdateTask {
            task_gid,
            name: Some(name),
            notes: None,
            due: None,
            assignee_gid: None,
        });
        self.title_edit = None;
        cx.notify();
    }

    fn begin_notes_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.clone() else {
            return;
        };
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).rows(8);
            state.set_value(detail.notes_md.clone(), window, cx);
            state
        });
        self.notes_edit = Some(input);
        cx.notify();
    }

    fn save_notes(&mut self, cx: &mut Context<Self>) {
        let (Some(input), Some(task_gid)) = (self.notes_edit.clone(), self.selected_task.clone())
        else {
            return;
        };
        let notes = input.read(cx).value().to_string();
        // Same text as the drawer already shows: a PUT here would only churn
        // the echo registry and the poll.
        if self
            .detail
            .as_ref()
            .is_some_and(|detail| detail.notes_md == notes)
        {
            self.notes_edit = None;
            cx.notify();
            return;
        }
        self.send(CoreCommand::UpdateTask {
            task_gid,
            name: None,
            notes: Some(notes),
            due: None,
            assignee_gid: None,
        });
        self.notes_edit = None;
        cx.notify();
    }

    fn add_subtask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent_gid) = self.selected_task.clone() else {
            return;
        };
        let name = self.subtask_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        // Clearing before the network round-trip is what keeps a second Enter
        // from creating a duplicate; the optimistic row is the feedback.
        self.subtask_input
            .update(cx, |state, cx| state.clean(window, cx));
        self.send(CoreCommand::CreateTask {
            container_gid: self.active_container.clone(),
            section_gid: None,
            parent_gid: Some(parent_gid),
            name,
            notes: None,
            due: None,
            assignee_gid: None,
        });
        cx.notify();
    }

    fn send_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task_gid) = self.selected_task.clone() else {
            return;
        };
        let text = self.comment_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.comment_input
            .update(cx, |state, cx| state.clean(window, cx));
        self.send(CoreCommand::AddComment { task_gid, text });
        cx.notify();
    }

    /// Finishes an Enter press that needed a window.
    fn run_pending_submit(
        &mut self,
        submit: PendingSubmit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match submit {
            PendingSubmit::SignIn => self.connect(cx),
            PendingSubmit::Subtask => self.add_subtask(window, cx),
            PendingSubmit::Comment => self.send_comment(window, cx),
            PendingSubmit::PaletteTop => {
                if let Some(entry) = self.palette_results(cx).into_iter().next() {
                    self.close_palette(cx);
                    self.open_task(entry.gid, window, cx);
                }
            }
        }
    }

    // --------------------------------------------------------------- palette

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search tasks..."));
            self._palette_subscription =
                Some(cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.pending_submit = Some(PendingSubmit::PaletteTop);
                        cx.notify();
                    }
                }));
            self.palette_input = Some(input);
        }
        self.palette_open = true;
        cx.notify();
    }

    fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.palette_input = None;
        self._palette_subscription = None;
        cx.notify();
    }

    fn palette_results(&self, cx: &App) -> Vec<SearchTaskEntry> {
        let Some(input) = &self.palette_input else {
            return Vec::new();
        };
        let query = input.read(cx).value().to_string();
        // Borrow the names: cloning every title per keystroke is avoidable work
        // at the 10k-task fixture SPEC4 section 1.1 measures.
        let names: Vec<&str> = self
            .search_index
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        crate::search::rank(&query, &names)
            .into_iter()
            .take(8)
            .filter_map(|index| self.search_index.get(index).cloned())
            .collect()
    }

    fn render_palette(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let results = self.palette_results(cx);
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let popover = cx.theme().popover;

        let mut list = v_flex().w_full().gap_1();
        if results.is_empty() {
            list = list.child(
                h_flex()
                    .py_8()
                    .justify_center()
                    .child(Label::new("No matching tasks").text_sm().text_color(muted)),
            );
        }
        for entry in results {
            let gid = entry.gid.clone();
            let icon = if entry.completed {
                IconName::CircleCheckBig
            } else {
                IconName::CircleDashed
            };
            list = list.child(
                h_flex()
                    .id(ElementId::Name(format!("palette-{}", entry.gid).into()))
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .child(Icon::new(icon).w(px(14.)).h(px(14.)).text_color(muted))
                    .child(Label::new(entry.name).text_sm().flex_1().truncate())
                    .children(entry.project_name.map(|name| {
                        Label::new(name)
                            .text_xs()
                            .text_color(muted)
                            .into_any_element()
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.claim_drawer_press()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_palette(cx);
                        this.open_task(gid.clone(), window, cx);
                    })),
            );
        }

        let mut head = h_flex().gap_2().items_center();
        if let Some(input) = self.palette_input.clone() {
            head = head
                .child(
                    Icon::new(IconName::Search)
                        .w(px(15.))
                        .h(px(15.))
                        .text_color(muted),
                )
                .child(div().flex_1().child(Input::new(&input)));
        }
        head = head.child(
            button("close-palette")
                .icon(IconName::X)
                .compact()
                .tooltip("Close")
                .on_click(cx.listener(|this, _, _, cx| this.close_palette(cx))),
        );

        let panel = v_flex()
            .w(px(560.))
            .max_h(px(460.))
            .gap_3()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(popover)
            .child(head)
            .child(div().h(px(1.)).bg(border))
            .child(div().flex_1().overflow_y_scrollbar().child(list));

        div()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .bg(cx.theme().background)
            .child(panel)
            .into_any_element()
    }

    fn render_drawer(
        &mut self,
        window: &mut Window,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.selected_task.as_ref()?;
        let Some(detail) = self.detail.clone() else {
            return Some(self.render_drawer_skeleton(layout, cx));
        };
        // The cached copy is on screen while the network refresh is in flight.
        let loading = self.pending_detail.as_deref() == Some(detail.gid.as_str());

        let task_gid = self
            .selected_task
            .clone()
            .unwrap_or_else(|| detail.gid.clone());

        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let popover = cx.theme().popover;
        let muted_bg = cx.theme().muted;
        let warning = cx.theme().warning;

        let header = h_flex()
            .items_center()
            .gap_2()
            .pb_3()
            .border_b_1()
            .border_color(border)
            .child({
                let complete_gid = task_gid.clone();
                let completed = detail.completed;
                button(ElementId::Name(format!("complete-{complete_gid}").into()))
                    .icon(if completed {
                        IconName::CircleCheckBig
                    } else {
                        IconName::Circle
                    })
                    .label(if completed {
                        "Completed"
                    } else {
                        "Mark complete"
                    })
                    .compact()
                    .tooltip(if completed {
                        "Reopen the task"
                    } else {
                        "Complete the task"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(CoreCommand::ToggleTaskComplete {
                            task_gid: complete_gid.clone(),
                            completed: !completed,
                        });
                        cx.notify();
                    }))
            })
            .child(div().flex_1())
            .children(detail.sync_pending.then(|| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(warning.opacity(0.14))
                    .child(
                        Icon::new(IconName::CircleDashed)
                            .w(px(11.))
                            .h(px(11.))
                            .text_color(warning),
                    )
                    .child(Label::new("Saving").text_xs().text_color(warning))
                    .into_any_element()
            }))
            .child(
                button("copy-task-link")
                    .icon(IconName::Link)
                    .compact()
                    .tooltip("Copy task link")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_task_link(cx))),
            )
            .child(
                button("close-drawer")
                    .icon(IconName::X)
                    .compact()
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.close_drawer(cx))),
            );
        let title_area = match self.title_edit.clone() {
            Some(input) => h_flex()
                .gap_2()
                .items_start()
                .child(div().flex_1().child(Input::new(&input)))
                .child(
                    button("save-title")
                        .label("Save")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.save_title(cx))),
                )
                .into_any_element(),
            None => h_flex()
                .gap_2()
                .items_start()
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        Label::new(detail.name.clone())
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    ),
                )
                .child(
                    button("edit-title")
                        .icon(IconName::SquarePen)
                        .compact()
                        .tooltip("Edit title")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.begin_title_edit(window, cx)),
                        ),
                )
                .into_any_element(),
        };

        let notes_area = match self.notes_edit.clone() {
            Some(input) => v_flex()
                .gap_2()
                .child(Textarea::new(&input))
                .child(
                    button("save-notes")
                        .label("Save notes")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.save_notes(cx))),
                )
                .into_any_element(),
            None => v_flex()
                .gap_2()
                .child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(muted_bg)
                        .child(TextView::markdown("notes", detail.notes_md.clone())),
                )
                .child(
                    button("edit-notes")
                        .icon(IconName::SquarePen)
                        .label("Edit")
                        .compact()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.begin_notes_edit(window, cx)),
                        ),
                )
                .into_any_element(),
        };

        let notes_area: AnyElement = if loading && self.notes_edit.is_none() {
            v_flex()
                .gap_2()
                .child(skeleton_line(muted_bg))
                .child(skeleton_line(muted_bg))
                .child(skeleton_line(muted_bg))
                .into_any_element()
        } else {
            notes_area
        };

        let subtask_rows: Vec<AnyElement> = self
            .subtasks
            .iter()
            .map(|subtask| {
                let gid = subtask.gid.clone();
                let completed = subtask.completed;
                h_flex()
                    .id(ElementId::Name(format!("subtask-{}", subtask.gid).into()))
                    .gap_2()
                    .py_1()
                    .items_center()
                    .child(
                        checkbox(ElementId::Name(
                            format!("subtask-check-{}", subtask.gid).into(),
                        ))
                        .checked(completed)
                        .on_change(cx.listener(
                            move |this, checked, _, _| {
                                this.send(CoreCommand::ToggleTaskComplete {
                                    task_gid: gid.clone(),
                                    completed: *checked,
                                });
                            },
                        )),
                    )
                    .child(
                        Label::new(subtask.name.clone())
                            .text_sm()
                            .flex_1()
                            .truncate(),
                    )
                    .into_any_element()
            })
            .collect();
        let subtask_rows: Vec<AnyElement> = if loading && self.subtasks.is_empty() {
            (0..2)
                .map(|_| {
                    h_flex()
                        .gap_2()
                        .py_1()
                        .items_center()
                        .child(skeleton_box(15., 15., muted_bg))
                        .child(skeleton_line(muted_bg))
                        .into_any_element()
                })
                .collect()
        } else {
            subtask_rows
        };

        let comment_rows: Vec<AnyElement> = self
            .stories
            .iter()
            .map(|story| {
                let author = story.created_by_name.clone().unwrap_or_default();
                h_flex()
                    .id(ElementId::Name(format!("story-{}", story.gid).into()))
                    .gap_2()
                    .items_start()
                    .py_1()
                    .child(avatar(&author, 22.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(Label::new(author).text_xs().text_color(muted))
                                    .children(
                                        story
                                            .created_at
                                            .as_deref()
                                            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                                            .map(|instant| {
                                                Label::new(
                                                    instant
                                                        .with_timezone(&Local)
                                                        .format("%b %d, %H:%M")
                                                        .to_string(),
                                                )
                                                .text_xs()
                                                .text_color(muted)
                                                .into_any_element()
                                            }),
                                    ),
                            )
                            .child(TextView::markdown(
                                format!("story-text-{}", story.gid),
                                story.text_md.clone(),
                            )),
                    )
                    .into_any_element()
            })
            .collect();

        let due = due_display(
            detail.due_on.as_deref(),
            detail.due_at.as_deref(),
            Local::now().date_naive(),
        );
        let due_text = due
            .as_ref()
            .map(|(text, _)| text.clone())
            .unwrap_or_else(|| "No due date".to_string());
        let due_colour = due
            .as_ref()
            .map(|(_, tone)| {
                due_tone_colour(
                    *tone,
                    cx.theme().warning,
                    cx.theme().success,
                    cx.theme().danger,
                    cx.theme().foreground,
                )
            })
            .unwrap_or(muted);
        if self.date_picker.is_none() {
            self.build_date_picker(window, cx);
        }
        let due_control = h_flex()
            .gap_2()
            .items_center()
            .child(
                Icon::new(IconName::CalendarDays)
                    .w(px(14.))
                    .h(px(14.))
                    .text_color(due_colour),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .children(self.date_picker.clone().map(|picker| {
                        DatePicker::new(&picker)
                            .appearance(false)
                            .placeholder(due_text.clone())
                            .cursor_pointer()
                            .into_any_element()
                    })),
            )
            // The date opens the calendar; the caret opens the quick choices.
            .child(
                self.with_menu(
                    &format!("drawer-due-{}", detail.gid),
                    MenuKind::Due {
                        task_gid: detail.gid.clone(),
                    },
                    cx,
                    Icon::new(IconName::ChevronDown)
                        .w(px(14.))
                        .h(px(14.))
                        .text_color(muted)
                        .into_any_element(),
                ),
            )
            .into_any_element();

        let assignee_name = detail
            .assignee
            .as_ref()
            .map(|assignee| assignee.name.clone())
            .unwrap_or_else(|| "Unassigned".to_string());
        let assignee_control = h_flex()
            .gap_2()
            .items_center()
            .child(
                Icon::new(IconName::CircleUserRound)
                    .w(px(14.))
                    .h(px(14.))
                    .text_color(muted),
            )
            .child(
                self.with_menu(
                    &format!("drawer-assignee-{}", detail.gid),
                    MenuKind::Assignee {
                        task_gid: detail.gid.clone(),
                    },
                    cx,
                    Label::new(assignee_name)
                        .text_sm()
                        .text_color(muted)
                        .into_any_element(),
                ),
            )
            .into_any_element();

        // Custom fields: a name column plus the chip; clicking a chip with
        // options opens the dropdown.
        let flat_limit = if detail.projects.is_empty() { 6 } else { 0 };
        let field_rows: Vec<AnyElement> = detail
            .fields
            .iter()
            .take(flat_limit)
            .map(|field| {
                h_flex()
                    .gap_3()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div().w(px(104.)).flex_shrink_0().child(
                            Label::new(field.name.clone())
                                .id(ElementId::Name(
                                    format!("field-label-{}-{}", detail.gid, field.name).into(),
                                ))
                                .text_xs()
                                .text_color(muted),
                        ),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(self.field_chip_for(
                        &detail.gid,
                        &format!("drawer-{}", detail.gid),
                        field,
                        detail.sync_pending,
                        cx,
                    )))
                    .into_any_element()
            })
            .collect();
        let field_rows: Vec<AnyElement> = if loading && detail.fields.is_empty() {
            (0..2).map(|_| skeleton_field_row(muted_bg)).collect()
        } else {
            field_rows
        };
        let comment_rows: Vec<AnyElement> = if loading && self.stories.is_empty() {
            (0..2)
                .map(|_| {
                    h_flex()
                        .gap_2()
                        .items_start()
                        .py_1()
                        .child(skeleton_box(22., 22., muted_bg))
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(skeleton_box(90., 9., muted_bg))
                                .child(skeleton_line(muted_bg)),
                        )
                        .into_any_element()
                })
                .collect()
        } else {
            comment_rows
        };

        let section_label = |icon: IconName, text: &str| {
            h_flex()
                .gap_2()
                .items_center()
                .child(Icon::new(icon).w(px(14.)).h(px(14.)).text_color(muted))
                .child(
                    Label::new(text.to_string())
                        .id(ElementId::Name(format!("section-label-{text}").into()))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted),
                )
                .into_any_element()
        };

        // One collapsible group per project, each with its own section and the
        // fields that project declares.
        let mut project_rows: Vec<AnyElement> = Vec::new();
        if !detail.projects.is_empty() {
            project_rows.push(section_label(IconName::ListChecks, "Projects"));
            for project in &detail.projects {
                let collapsed = self
                    .collapsed_projects
                    .iter()
                    .any(|gid| gid == &project.gid);
                let is_active = self.active_container.as_deref() == Some(project.gid.as_str());
                let section_name = if is_active {
                    detail
                        .section_gid
                        .as_ref()
                        .and_then(|gid| {
                            self.sections
                                .iter()
                                .find(|section| &section.gid == gid)
                                .map(|section| section.name.clone())
                        })
                        .unwrap_or_else(|| "No section".to_string())
                } else {
                    "-".to_string()
                };
                let project_info = self
                    .project_sections
                    .iter()
                    .find(|info| info.project_gid == project.gid);
                let section_name = project_info
                    .and_then(|info| {
                        info.sections
                            .iter()
                            .find(|section| Some(&section.gid) == info.current_section_gid.as_ref())
                            .map(|section| section.name.clone())
                    })
                    .unwrap_or(section_name);
                let section_control: AnyElement = if project_info.is_none() && loading {
                    skeleton_box(46., 14., muted_bg)
                } else if project_info
                    .map(|info| !info.sections.is_empty())
                    .unwrap_or(false)
                {
                    self.with_menu(
                        &format!("project-section-{}", project.gid),
                        MenuKind::ProjectSection {
                            task_gid: detail.gid.clone(),
                            project_gid: project.gid.clone(),
                        },
                        cx,
                        Label::new(section_name)
                            .text_xs()
                            .text_color(muted)
                            .into_any_element(),
                    )
                } else if is_active {
                    self.with_menu(
                        &format!("project-section-{}", project.gid),
                        MenuKind::Section {
                            task_gid: detail.gid.clone(),
                        },
                        cx,
                        Label::new(section_name)
                            .text_xs()
                            .text_color(muted)
                            .into_any_element(),
                    )
                } else {
                    Label::new(section_name)
                        .text_xs()
                        .text_color(muted)
                        .into_any_element()
                };
                // The whole head is the toggle; the section control stays its own
                // target, so its click does not collapse the group.
                let header = h_flex()
                    .id(ElementId::Name(
                        format!("project-row-{}", project.gid).into(),
                    ))
                    .w_full()
                    .gap_2()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child({
                        let name_gid = project.gid.clone();
                        h_flex()
                            .id(ElementId::Name(
                                format!("project-head-{}", project.gid).into(),
                            ))
                            .flex_1()
                            .min_w(px(0.))
                            .gap_2()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_project_collapsed(&name_gid, cx);
                            }))
                            .child(
                                Icon::new(if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .w(px(14.))
                                .h(px(14.))
                                .flex_shrink_0()
                                .text_color(muted),
                            )
                            .child(
                                div()
                                    .w(px(14.))
                                    .h(px(14.))
                                    .rounded_sm()
                                    .flex_shrink_0()
                                    .bg(crate::theme::avatar(&project.name).0),
                            )
                            .child(
                                Label::new(project.name.clone())
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM),
                            )
                    })
                    .child(section_control);
                project_rows.push(header.into_any_element());
                if !collapsed {
                    project_rows.extend(self.field_rows_for_project(&detail, &project.gid, cx));
                }
            }
        }

        Some(
            div()
                .id(ElementId::Name("drawer-pane".into()))
                .w(layout.drawer)
                .flex_shrink_0()
                .h_full()
                .min_h(px(0.))
                .overflow_hidden()
                .opacity(if self.syncing { 0.55 } else { 1.0 })
                .relative()
                .bg(popover)
                .border_l_1()
                .border_color(border)
                .child(
                    v_flex()
                        .id(ElementId::Name("drawer-scroll".into()))
                        // A fixed box: a percentage height would grow with the
                        // content and never scroll.
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h_full()
                        .gap_3()
                        .p_4()
                        .overflow_y_scroll()
                        .track_scroll(&self.drawer_scroll)
                        .child(header)
                        .child(title_area)
                        .child(div().h(px(1.)).bg(border))
                        .child(property_row(
                            IconName::CalendarDays,
                            "Due date",
                            due_control,
                            border,
                            muted,
                        ))
                        .child(property_row(
                            IconName::CircleUserRound,
                            "Assignee",
                            assignee_control,
                            border,
                            muted,
                        ))
                        .children(project_rows)
                        .children(field_rows)
                        .child(section_label(IconName::Type, "Description"))
                        .child(notes_area)
                        .child(div().h(px(1.)).bg(border))
                        .child(section_label(IconName::ListChecks, "Subtasks"))
                        .children(subtask_rows)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().child(Input::new(&self.subtask_input)))
                                .child(
                                    button("add-subtask")
                                        .icon(IconName::Plus)
                                        .label("Add")
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_subtask(window, cx)
                                        })),
                                ),
                        )
                        .child(div().h(px(1.)).bg(border))
                        .child(section_label(IconName::MessageSquare, "Comments"))
                        .children(comment_rows)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().child(Input::new(&self.comment_input)))
                                .child(
                                    button("send-comment")
                                        .icon(IconName::Send)
                                        .label("Send")
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.send_comment(window, cx)
                                        })),
                                ),
                        )
                        .into_any_element(),
                )
                .into_any_element(),
        )
    }

    /// The drawer while a task's detail is in flight.
    ///
    /// Keeping the pane, its width and its close button on screen is what makes
    /// switching tasks feel like a content change rather than a close and reopen.
    fn render_drawer_skeleton(&mut self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let popover = cx.theme().popover;
        let block = cx.theme().secondary;
        let inner = (layout.drawer.as_f32() - 32.0).max(120.0);

        v_flex()
            .w(layout.drawer)
            .flex_shrink_0()
            .h_full()
            .gap_3()
            .p_4()
            .bg(popover)
            .border_l_1()
            .border_color(border)
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .pb_3()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Icon::new(IconName::SquareCheckBig)
                            .w(px(15.))
                            .h(px(15.))
                            .text_color(muted),
                    )
                    .child(
                        Label::new("Loading task...")
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted),
                    )
                    .child(div().flex_1())
                    .child(
                        button("close-drawer")
                            .icon(IconName::X)
                            .compact()
                            .tooltip("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_drawer(cx))),
                    ),
            )
            .child(skeleton_bar(inner * 0.72, 22., block))
            .child(skeleton_bar(inner * 0.38, 12., block))
            .child(div().h(px(1.)).bg(border))
            .child(skeleton_property_row(inner * 0.5, block, border))
            .child(skeleton_property_row(inner * 0.36, block, border))
            .child(skeleton_property_row(inner * 0.3, block, border))
            .child(div().h(px(1.)).bg(border))
            .child(skeleton_bar(inner * 0.26, 10., block))
            .child(skeleton_bar(inner, 12., block))
            .child(skeleton_bar(inner * 0.92, 12., block))
            .child(skeleton_bar(inner * 0.58, 12., block))
            .into_any_element()
    }

    fn render_auth_gate(&self, cx: &mut Context<Self>) -> AnyElement {
        let message = self
            .pat_error
            .clone()
            .unwrap_or_else(|| "Sign in with a Personal Access Token".to_string());
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let popover = cx.theme().popover;
        let primary = cx.theme().primary;

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .w(px(420.))
                    .gap_3()
                    .p_6()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(popover)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(px(28.))
                                    .h(px(28.))
                                    .rounded_md()
                                    .bg(primary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::CircleCheckBig).w(px(16.)).h(px(16.)),
                                    ),
                            )
                            .child(
                                Label::new("asana-rs")
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .child(Label::new(message).text_sm().text_color(muted))
                    .child(Input::new(&self.pat_input))
                    .child(
                        button("connect")
                            .primary()
                            .label(if self.connecting {
                                "Connecting..."
                            } else {
                                "Connect"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        let workspace_name = self
            .workspaces
            .iter()
            .find(|workspace| Some(&workspace.gid) == self.active_workspace.as_ref())
            .map(|workspace| workspace.name.clone())
            .unwrap_or_else(|| "No workspace".to_string());
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let primary_fg = cx.theme().primary_foreground;
        let dot = if self.syncing {
            cx.theme().warning
        } else {
            cx.theme().success
        };

        let unread = self.inbox_unread;

        // The projects you actually use first; the long tail collapses under
        // one row so a workspace with hundreds cannot bury the sidebar.
        let recent_limit = 6.min(self.projects.len());
        let shown = if self.show_all_projects {
            self.projects.len().min(self.project_limit)
        } else {
            recent_limit
        };
        let mut projects: Vec<SidebarMenuItem> = self.projects[..shown]
            .iter()
            .map(|project| {
                let gid = project.gid.clone();
                let active = !self.show_inbox
                    && self.active_container.as_deref() == Some(project.gid.as_str());
                sidebar_item(project.name.clone())
                    .icon(IconName::Hash)
                    .active(active)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_project(gid.clone(), cx)),
                    )
            })
            .collect();
        if self.projects.len() > recent_limit {
            projects.push(
                sidebar_item(if self.show_all_projects {
                    "Show fewer projects".to_string()
                } else {
                    format!("More projects ({})", self.projects.len() - recent_limit)
                })
                .icon(if self.show_all_projects {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_all_projects = !this.show_all_projects;
                    cx.notify();
                })),
            );
        }
        if self.show_all_projects {
            projects.extend(self.projects[shown..].iter().map(|project| {
                let gid = project.gid.clone();
                let active = !self.show_inbox
                    && self.active_container.as_deref() == Some(project.gid.as_str());
                sidebar_item(project.name.clone())
                    .icon(IconName::Hash)
                    .active(active)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_project(gid.clone(), cx)),
                    )
            }));
            if shown < self.projects.len() {
                projects.push(
                    sidebar_item(format!(
                        "Show more projects ({})",
                        self.projects.len() - shown
                    ))
                    .icon(IconName::ChevronDown)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.project_limit += 60;
                        cx.notify();
                    })),
                );
            }
        }

        let header_avatar = div()
            .w(px(26.))
            .h(px(26.))
            .flex_shrink_0()
            .rounded_md()
            .bg(primary)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Label::new("A")
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(primary_fg),
            );

        Sidebar::<SidebarGroup<SidebarMenu>>::new("sidebar")
            .header(
                SidebarHeader::new().child(
                    h_flex().gap_2().items_center().child(header_avatar).child(
                        v_flex()
                            .gap_1()
                            .child(
                                Label::new("asana-rs")
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .children((!layout.compact).then(|| {
                                Label::new(workspace_name.clone())
                                    .text_xs()
                                    .text_color(muted)
                                    .truncate()
                                    .into_any_element()
                            })),
                    ),
                ),
            )
            .child(
                SidebarGroup::<SidebarMenu>::new("Work").child(
                    SidebarMenu::new().child(
                        sidebar_item("Inbox")
                            .icon(IconName::Inbox)
                            .active(self.show_inbox)
                            .suffix(move |_window: &mut Window, cx: &mut App| {
                                if unread == 0 {
                                    return div().into_any_element();
                                }
                                div()
                                    .px_1()
                                    .rounded_full()
                                    .bg(cx.theme().primary)
                                    .child(
                                        Label::new(unread.to_string())
                                            .text_xs()
                                            .text_color(cx.theme().primary_foreground),
                                    )
                                    .into_any_element()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.select_inbox(cx))),
                    ),
                ),
            )
            .child(
                SidebarGroup::<SidebarMenu>::new("Projects")
                    .child(SidebarMenu::new().children(projects)),
            )
            .footer(
                SidebarFooter::new().child(
                    h_flex()
                        .w_full()
                        .h(px(28.))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot))
                        .child(
                            Label::new(if self.syncing {
                                "Syncing..."
                            } else {
                                "Up to date"
                            })
                            .text_xs()
                            .text_color(muted),
                        )
                        .child(div().flex_1())
                        .child(
                            self.with_menu(
                                "settings",
                                MenuKind::Settings,
                                cx,
                                button(ElementId::Name("settings-button".into()))
                                    .icon(IconName::Settings)
                                    .compact()
                                    .ghost()
                                    .tooltip("Settings")
                                    .into_any_element(),
                            ),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.rows.get(index).cloned() {
            Some(Row::Section { gid, name }) => {
                let muted = cx.theme().muted_foreground;
                let count = self
                    .tasks
                    .iter()
                    .filter(|task| task.section_gid.as_deref() == Some(gid.as_str()))
                    .count();
                let collapsed = self.section_is_collapsed(&gid);
                let click_gid = gid.clone();
                h_flex()
                    .id(ElementId::Name(format!("section-{gid}").into()))
                    .w_full()
                    .h(px(40.))
                    .px_4()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_section_collapsed(&click_gid, cx);
                    }))
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .w(px(13.))
                        .h(px(13.))
                        .text_color(muted),
                    )
                    .child(
                        Label::new(name)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1(),
                    )
                    .child(
                        Label::new(count.to_string())
                            .id(ElementId::Name(format!("section-count-{gid}").into()))
                            .text_xs()
                            .text_color(muted),
                    )
                    .into_any_element()
            }
            Some(Row::Task(task)) => {
                let gid = task.gid.clone();
                let completed = task.completed;
                self.render_task_row(&task, gid, completed, cx)
                    .into_any_element()
            }
            None => div().into_any_element(),
        }
    }

    fn render_task_row(
        &self,
        task: &TaskListItem,
        gid: String,
        completed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let accent = cx.theme().accent;
        let chip_bg = cx.theme().secondary;
        let border = cx.theme().border;
        // Priority, Status and friends, capped at four: the rest become "+N"
        // so the due date and the assignee always keep their space.
        let visible_fields: Vec<&FieldValue> = task
            .fields
            .iter()
            .filter(|field| self.field_in_view(field))
            .collect();
        let field_chips: Vec<AnyElement> = visible_fields
            .iter()
            .take(4)
            .map(|field| {
                self.field_chip_for(
                    &task.gid,
                    &format!("row-{}", task.gid),
                    field,
                    task.sync_pending,
                    cx,
                )
            })
            .collect();
        let extra_fields = visible_fields.len().saturating_sub(4);
        let selected = self.selected_task.as_deref() == Some(task.gid.as_str());
        let warning = cx.theme().warning;
        let success = cx.theme().success;
        let plain = cx.theme().foreground;
        let due = due_display(
            task.due_on.as_deref(),
            task.due_at.as_deref(),
            Local::now().date_naive(),
        );

        let title = Label::new(task.name.clone()).text_sm();
        let title = if completed {
            title.text_color(muted)
        } else {
            title
        };

        let mut row = h_flex()
            .id(ElementId::Name(format!("task-{}", task.gid).into()))
            .w_full()
            .overflow_hidden()
            .opacity(if task.sync_pending { 0.55 } else { 1.0 })
            .h(px(46.))
            .px_4()
            .gap_3()
            .items_center()
            // A hairline per row, so a long list reads as rows and not as one
            // block of text.
            .border_b_1()
            .border_color(border)
            .cursor_pointer();
        if selected {
            row = row.bg(accent);
        }

        // Claim the press: a click that starts on a row switches the drawer, it
        // does not dismiss it. The body pane checks this before closing.
        row = row.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.claim_drawer_press()),
        );

        row.on_click(cx.listener({
            let gid = task.gid.clone();
            move |this, _, window, cx| {
                // The chip's mouse-down already opened a dropdown, or the click
                // belongs to a menu that just closed.
                if this.field_menu.is_some() || this.click_suppressed() {
                    return;
                }
                this.open_task(gid.clone(), window, cx);
            }
        }))
        .child(
            checkbox(ElementId::Name(format!("check-{}", task.gid).into()))
                .checked(completed)
                .on_change(cx.listener(move |this, checked, _, _| {
                    this.send(CoreCommand::ToggleTaskComplete {
                        task_gid: gid.clone(),
                        completed: *checked,
                    });
                })),
        )
        // Cap the title so the row does not read as edge-to-edge justified, but
        // stay shrinkable so narrow panes still truncate instead of overflowing.
        .child(div().flex_1().max_w(px(460.)).min_w(px(0.)).child(title))
        .children(field_chips)
        .children((extra_fields > 0).then(|| more_chip(extra_fields, muted, chip_bg)))
        .child(
            self.with_menu(
                &format!("view-section-{}", task.gid),
                MenuKind::Section {
                    task_gid: task.gid.clone(),
                },
                cx,
                button(ElementId::Name(format!("move-{}", task.gid).into()))
                    .icon(IconName::ArrowRightLeft)
                    .compact()
                    .ghost()
                    .into_any_element(),
            ),
        )
        .children(due.map(|(text, tone)| {
            self.with_menu(
                &format!("view-due-{}", task.gid),
                MenuKind::Due {
                    task_gid: task.gid.clone(),
                },
                cx,
                due_chip(
                    text,
                    due_tone_colour(tone, warning, success, danger, plain),
                    chip_bg,
                    "row",
                ),
            )
        }))
        .children(
            (task.num_subtasks > 0)
                .then(|| count_chip(task.num_subtasks, IconName::ListChecks, muted, chip_bg)),
        )
        // The name, not just the initial: the list is where you scan for who
        // owns what, and the screenshot column exists for the same reason.
        .child(
            self.with_menu(
                &format!("view-assignee-{}", task.gid),
                MenuKind::Assignee {
                    task_gid: task.gid.clone(),
                },
                cx,
                task.assignee_name
                    .clone()
                    .map(|name| {
                        h_flex()
                            .flex_shrink_0()
                            .gap_2()
                            .items_center()
                            .child(avatar(&name, 20.))
                            .child(
                                Label::new(name.clone())
                                    .id(ElementId::Name(
                                        format!("assignee-{}-{}", task.gid, name).into(),
                                    ))
                                    .text_xs()
                                    .text_color(muted)
                                    .max_w(px(96.))
                                    .truncate(),
                            )
                            .into_any_element()
                    })
                    .unwrap_or_else(|| {
                        Label::new("Unassigned")
                            .text_xs()
                            .text_color(muted)
                            .into_any_element()
                    }),
            ),
        )
        .into_any_element()
    }

    /// Whether a list section's tasks are folded under its header.
    fn section_is_collapsed(&self, section_gid: &str) -> bool {
        self.collapsed_sections.iter().any(|gid| gid == section_gid)
    }

    /// Folds one list section; its header stays so it can be unfolded.
    fn toggle_section_collapsed(&mut self, section_gid: &str, cx: &mut Context<Self>) {
        if let Some(index) = self
            .collapsed_sections
            .iter()
            .position(|gid| gid == section_gid)
        {
            self.collapsed_sections.remove(index);
        } else {
            self.collapsed_sections.push(section_gid.to_string());
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Toggles one project group in the drawer.
    fn toggle_project_collapsed(&mut self, project_gid: &str, cx: &mut Context<Self>) {
        if let Some(index) = self
            .collapsed_projects
            .iter()
            .position(|gid| gid == project_gid)
        {
            self.collapsed_projects.remove(index);
        } else {
            self.collapsed_projects.push(project_gid.to_string());
        }
        cx.notify();
    }

    /// The field rows that belong to one project, editable in place.
    fn field_rows_for_project(
        &self,
        detail: &TaskDetail,
        project_gid: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if detail.fields.is_empty() && self.pending_detail.as_deref() == Some(detail.gid.as_str()) {
            return (0..2)
                .map(|_| skeleton_field_row(cx.theme().muted))
                .collect();
        }
        // Every field this project declares gets a row, even before it has a
        // value: an empty chip is information ("not set" here).
        let mut fields: Vec<FieldValue> = Vec::new();
        for definition in &self.custom_fields {
            if !definition_declared_in(definition, project_gid) {
                continue;
            }
            let existing = detail.fields.iter().find(|field| {
                field.gid == definition.gid
                    || (field.gid.is_empty() && field.name == definition.name)
            });
            fields.push(existing.cloned().unwrap_or_else(|| FieldValue {
                gid: definition.gid.clone(),
                name: definition.name.clone(),
                value: String::new(),
                color: None,
            }));
        }
        fields
            .iter()
            .map(|field| {
                h_flex()
                    .gap_3()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div().w(px(104.)).flex_shrink_0().child(
                            Label::new(field.name.clone())
                                .id(ElementId::Name(
                                    format!(
                                        "field-label-{}-{}-{}",
                                        detail.gid, project_gid, field.name
                                    )
                                    .into(),
                                ))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                        ),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(self.field_chip_for(
                        &detail.gid,
                        &format!("drawer-{}-{}", detail.gid, project_gid),
                        field,
                        detail.sync_pending,
                        cx,
                    )))
                    .into_any_element()
            })
            .collect()
    }

    /// Toggles one project group (UI tests drive this).
    #[doc(hidden)]
    pub fn toggle_project(&mut self, project_gid: &str, cx: &mut Context<Self>) {
        self.toggle_project_collapsed(project_gid, cx);
    }

    /// Whether the first sync has finished (UI tests drive this).
    #[doc(hidden)]
    pub fn first_sync_finished(&self) -> bool {
        self.first_sync_done
    }

    /// Whether the open task's detail is still in flight (UI tests drive this).
    #[doc(hidden)]
    pub fn detail_pending(&self) -> bool {
        self.pending_detail.is_some()
    }

    /// Folds one list section (UI tests drive this).
    #[doc(hidden)]
    pub fn toggle_section(&mut self, section_gid: &str, cx: &mut Context<Self>) {
        self.toggle_section_collapsed(section_gid, cx);
    }

    /// Whether a list section is folded (UI tests drive this).
    #[doc(hidden)]
    pub fn section_collapsed(&self, section_gid: &str) -> bool {
        self.section_is_collapsed(section_gid)
    }

    /// Task titles currently represented by rows, i.e. not folded away.
    #[doc(hidden)]
    pub fn visible_task_names(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                Row::Task(task) => Some(task.name.clone()),
                Row::Section { .. } => None,
            })
            .collect()
    }

    /// Whether the drawer has collapsed one project group.
    #[doc(hidden)]
    pub fn project_collapsed(&self, project_gid: &str) -> bool {
        self.collapsed_projects.iter().any(|gid| gid == project_gid)
    }

    /// Copies the open task's web link.
    #[doc(hidden)]
    pub fn copy_task_link(&mut self, cx: &mut Context<Self>) {
        let Some(task_gid) = self.selected_task.clone() else {
            return;
        };
        let link = format!("https://app.asana.com/0/0/{task_gid}/f");
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        self.push_notification(ToastLevel::Success, "Task link copied".to_string());
        cx.notify();
    }

    /// Builds the calendar used by the drawer's due row.
    fn build_date_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Match the format the rest of the app shows for due dates.
        let picker = cx.new(|cx| DatePickerState::new(window, cx).date_format("%Y-%m-%d"));
        let subscription = cx.subscribe(&picker, |this, _picker, event: &DatePickerEvent, cx| {
            let DatePickerEvent::Change(value) = event;
            let Some(task_gid) = this.selected_task.clone() else {
                return;
            };
            let due = match value {
                PickerDateTime::Single(Some(value)) => {
                    DueUpdate::Date(value.date().strftime("%Y-%m-%d").to_string())
                }
                PickerDateTime::Single(None) | PickerDateTime::Range(None, _) => DueUpdate::Clear,
                _ => return,
            };
            this.send(CoreCommand::UpdateTask {
                task_gid,
                name: None,
                notes: None,
                due: Some(due),
                assignee_gid: None,
            });
            cx.notify();
        });
        self.date_picker = Some(picker);
        self._date_subscription = Some(subscription);
    }
    /// Whether a click that just closed a menu is still being dispatched.
    fn click_suppressed(&self) -> bool {
        self.suppress_click_until
            .map(|at| at.elapsed() < std::time::Duration::from_millis(250))
            .unwrap_or(false)
    }

    /// Whether a field is declared in the project being viewed.
    /// Whether a field is declared in one project. Unknown attribution stays
    /// hidden: a stale or unseen definition must not put another project's field
    /// under the open one before the settings arrive.
    fn definition_for(&self, field: &FieldValue) -> Option<&CustomFieldDefinition> {
        self.field_by_gid.get(&field.gid).or_else(|| {
            self.field_gid_by_name
                .get(&field.name)
                .and_then(|gid| self.field_by_gid.get(gid))
        })
    }

    fn field_belongs_to_project(&self, field: &FieldValue, project_gid: &str) -> bool {
        self.definition_for(field)
            .map(|definition| definition_declared_in(definition, project_gid))
            .unwrap_or(false)
    }

    fn field_in_view(&self, field: &FieldValue) -> bool {
        let Some(container) = self.active_container.as_deref() else {
            return true;
        };
        let definition = self.definition_for(field);
        // A task list has no project to prove membership against; its fields are
        // already scoped by the task itself.
        if !self.projects.iter().any(|project| project.gid == container) {
            return definition.is_some();
        }
        definition
            .map(|definition| definition_declared_in(definition, container))
            // While viewing a project, a field with no known definition cannot be
            // proven to belong here, so it stays hidden rather than flashing in.
            .unwrap_or(false)
    }

    /// The chip for a custom field: clickable when the field has options, in which
    /// case clicking opens the dropdown anchored at the click.
    fn field_chip_for(
        &self,
        task_gid: &str,
        scope: &str,
        field: &FieldValue,
        pending: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chip = field_chip(field, scope);
        // Until the server confirms the last change, another edit would race it.
        if pending {
            return chip.into_any_element();
        }
        let Some(definition) = self.definition_for(field) else {
            return chip.into_any_element();
        };
        if definition.options.is_empty() {
            return chip.into_any_element();
        }
        let task = task_gid.to_string();
        let field_gid = definition.gid.clone();
        self.with_menu(
            &format!("field-{scope}-{field_gid}"),
            MenuKind::Field {
                task_gid: task,
                field_gid,
            },
            cx,
            chip.into_any_element(),
        )
    }

    /// Wraps a control so clicking it opens the dropdown at the click.
    fn with_menu(
        &self,
        id: &str,
        kind: MenuKind,
        cx: &mut Context<Self>,
        content: AnyElement,
    ) -> AnyElement {
        let kind = kind.clone();
        div()
            .id(ElementId::Name(format!("menu-trigger-{id}").into()))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if this.click_suppressed() {
                        return;
                    }
                    this.field_menu = Some(OptionMenu::new(kind.clone(), event.position));
                    cx.notify();
                }),
            )
            .child(content)
            .into_any_element()
    }

    /// The dropdown panel, drawn above everything at the click position.
    fn render_field_menu(&self, _window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.field_menu.as_ref()?;
        let task_gid = menu.task_gid().to_string();
        let task = self.tasks.iter().find(|task| task.gid == task_gid);
        let mut items: Vec<AnyElement> = Vec::new();
        match &menu.kind {
            MenuKind::Field { field_gid, .. } => {
                let definition = self.field_by_gid.get(field_gid)?;
                for option in &definition.options {
                    let selected = task
                        .and_then(|task| {
                            task.fields
                                .iter()
                                .find(|field| field.name == definition.name)
                        })
                        .map(|field| field.value == option.name)
                        .unwrap_or(false);
                    let colour =
                        crate::theme::annotation(option.color.as_deref().unwrap_or_default());
                    items.push(self.menu_item(
                        format!("field-option-{}-{}", definition.gid, option.gid),
                        option.name.clone(),
                        Some(colour),
                        selected,
                        MenuAction::SetFieldOption(option.gid.clone()),
                        cx,
                    ));
                }
            }
            MenuKind::Section { .. } => {
                let current = task.and_then(|task| task.section_gid.clone());
                for section in &self.sections {
                    let selected = current.as_deref() == Some(section.gid.as_str());
                    items.push(self.menu_item(
                        format!("section-option-{}", section.gid),
                        section.name.clone(),
                        None,
                        selected,
                        MenuAction::MoveToSection(section.gid.clone()),
                        cx,
                    ));
                }
            }
            MenuKind::ProjectSection { project_gid, .. } => {
                if let Some(info) = self
                    .project_sections
                    .iter()
                    .find(|info| &info.project_gid == project_gid)
                {
                    for section in &info.sections {
                        let selected =
                            info.current_section_gid.as_deref() == Some(section.gid.as_str());
                        items.push(self.menu_item(
                            format!("psec-{}-{}", info.project_gid, section.gid),
                            section.name.clone(),
                            None,
                            selected,
                            MenuAction::MoveToProjectSection {
                                project_gid: info.project_gid.clone(),
                                section_gid: section.gid.clone(),
                            },
                            cx,
                        ));
                    }
                }
            }
            MenuKind::Settings => {
                for account in &self.accounts {
                    let selected = self.current_account.as_deref() == Some(account.gid.as_str());
                    items.push(self.menu_item(
                        format!("account-{}", account.gid),
                        account.name.clone(),
                        None,
                        selected,
                        MenuAction::SwitchAccount(account.gid.clone()),
                        cx,
                    ));
                }
                items.push(self.menu_item(
                    "add-account".to_string(),
                    "Add account".to_string(),
                    None,
                    false,
                    MenuAction::AddAccount,
                    cx,
                ));
                items.push(self.menu_item(
                    "sign-out".to_string(),
                    "Sign out".to_string(),
                    None,
                    false,
                    MenuAction::SignOut,
                    cx,
                ));
                items.push(self.menu_item(
                    "clear-cache".to_string(),
                    "Clear cache".to_string(),
                    None,
                    false,
                    MenuAction::ClearCache,
                    cx,
                ));
            }
            MenuKind::Assignee { .. } => {
                let current = task.and_then(|task| task.assignee_name.clone());
                items.push(self.menu_item(
                    "assignee-none".to_string(),
                    "Unassigned".to_string(),
                    None,
                    current.is_none(),
                    MenuAction::Assign(None),
                    cx,
                ));
                for user in &self.users {
                    items.push(self.menu_item(
                        format!("assignee-{}", user.gid),
                        user.name.clone(),
                        None,
                        current.as_deref() == Some(user.name.as_str()),
                        MenuAction::Assign(Some(user.gid.clone())),
                        cx,
                    ));
                }
            }
            MenuKind::Due { .. } => {
                let today = Local::now().date_naive();
                let current = task.and_then(|task| task.due_on.clone());
                for (label, offset) in [("Today", 0i64), ("Tomorrow", 1), ("Next week", 7)] {
                    let date = today + chrono::Duration::days(offset);
                    let formatted = date.format("%Y-%m-%d").to_string();
                    items.push(self.menu_item(
                        format!("due-{offset}"),
                        label.to_string(),
                        None,
                        current.as_deref() == Some(formatted.as_str()),
                        MenuAction::SetDue(DueUpdate::Date(formatted)),
                        cx,
                    ));
                }
                items.push(self.menu_item(
                    "due-clear".to_string(),
                    "Clear due date".to_string(),
                    None,
                    current.is_none(),
                    MenuAction::SetDue(DueUpdate::Clear),
                    cx,
                ));
            }
        }
        Some(
            deferred(
                anchored().position(menu.anchor).child(
                    v_flex()
                        .w(px(190.))
                        .max_h(px(260.))
                        .overflow_y_scrollbar()
                        .p_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .children(items),
                ),
            )
            .into_any_element(),
        )
    }

    fn menu_item(
        &self,
        id: String,
        label: String,
        colour: Option<Hsla>,
        selected: bool,
        action: MenuAction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let action = Rc::new(action);
        h_flex()
            .id(ElementId::Name(format!("menu-item-{id}").into()))
            .w_full()
            .gap_2()
            .px_2()
            .py_2()
            .rounded_md()
            .items_center()
            .cursor_pointer()
            .bg(if selected {
                cx.theme().accent
            } else {
                cx.theme().transparent
            })
            .children(colour.map(|colour| {
                div()
                    .w(px(8.))
                    .h(px(8.))
                    .rounded_full()
                    .bg(colour)
                    .into_any_element()
            }))
            .child(Label::new(label).text_xs())
            .child(div().flex_1())
            .children(selected.then(|| {
                Icon::new(IconName::Check)
                    .w(px(12.))
                    .h(px(12.))
                    .into_any_element()
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.apply_menu_action(action.clone(), cx);
                }),
            )
            .into_any_element()
    }

    fn apply_menu_action(&mut self, action: Rc<MenuAction>, cx: &mut Context<Self>) {
        let Some(menu) = self.field_menu.take() else {
            return;
        };
        // The click belongs to this menu, not to the row or trigger under it.
        self.suppress_click_until = Some(Instant::now());
        // One change at a time: the previous write must be confirmed first.
        if self.selected_task.as_deref() == Some(menu.task_gid())
            && self
                .detail
                .as_ref()
                .map(|detail| detail.sync_pending)
                .unwrap_or(false)
        {
            cx.notify();
            return;
        }
        let task_gid = menu.task_gid().to_string();
        match action.as_ref() {
            MenuAction::SetFieldOption(option_gid) => {
                let MenuKind::Field { field_gid, .. } = &menu.kind else {
                    return;
                };
                let field_gid = field_gid.clone();
                self.send(CoreCommand::SetCustomField {
                    task_gid,
                    field_gid,
                    values: vec![option_gid.clone()],
                });
            }
            MenuAction::MoveToSection(section_gid) => {
                let Some(container) = self.active_container.clone() else {
                    return;
                };
                if let Some(info) = self
                    .project_sections
                    .iter_mut()
                    .find(|info| info.project_gid == container)
                {
                    info.current_section_gid = Some(section_gid.clone());
                }
                self.send(CoreCommand::MoveTaskToSection {
                    container_gid: container,
                    task_gid,
                    target_section_gid: section_gid.clone(),
                });
            }
            MenuAction::MoveToProjectSection {
                project_gid,
                section_gid,
            } => {
                // Reflect the move immediately: the drawer's label reads from
                // this list, not from the active container's detail.
                if let Some(info) = self
                    .project_sections
                    .iter_mut()
                    .find(|info| &info.project_gid == project_gid)
                {
                    info.current_section_gid = Some(section_gid.clone());
                }
                self.send(CoreCommand::MoveTaskToSection {
                    container_gid: project_gid.clone(),
                    task_gid,
                    target_section_gid: section_gid.clone(),
                });
            }
            MenuAction::ClearCache => {
                self.send(CoreCommand::ClearCache);
            }
            MenuAction::SwitchAccount(gid) => {
                self.send(CoreCommand::SwitchAccount { gid: gid.clone() });
            }
            MenuAction::AddAccount => {
                self.send(CoreCommand::AddAccount);
            }
            MenuAction::SignOut => {
                self.send(CoreCommand::SignOut);
            }
            MenuAction::Assign(gid) => {
                self.send(CoreCommand::UpdateTask {
                    task_gid,
                    name: None,
                    notes: None,
                    due: None,
                    assignee_gid: Some(gid.clone()),
                });
            }
            MenuAction::SetDue(due) => {
                self.send(CoreCommand::UpdateTask {
                    task_gid,
                    name: None,
                    notes: None,
                    due: Some(due.clone()),
                    assignee_gid: None,
                });
            }
        }
        cx.notify();
    }

    /// A full-window backdrop that closes the dropdown on the next click.
    fn render_field_backdrop(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.field_menu.as_ref()?;
        let size = window.viewport_size();
        Some(
            deferred(
                anchored().position(Point::default()).child(
                    div()
                        .id(ElementId::Name("field-menu-backdrop".into()))
                        .w(size.width)
                        .h(size.height)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.field_menu = None;
                                this.suppress_click_until = Some(Instant::now());
                                cx.notify();
                            }),
                        ),
                ),
            )
            .into_any_element(),
        )
    }

    /// Cycles an enum field to its next option, so a board chip is editable.
    fn cycle_field(&mut self, task_gid: String, field_gid: String, cx: &mut Context<Self>) {
        let Some(definition) = self
            .custom_fields
            .iter()
            .find(|definition| definition.gid == field_gid)
        else {
            return;
        };
        if definition.options.is_empty() {
            return;
        }
        let current = self
            .tasks
            .iter()
            .find(|task| task.gid == task_gid)
            .and_then(|task| task.fields.iter().find(|field| field.gid == field_gid))
            .map(|field| field.value.clone());
        let next = current
            .and_then(|value| {
                definition
                    .options
                    .iter()
                    .position(|option| option.name == value)
            })
            .map(|index| (index + 1) % definition.options.len())
            .unwrap_or(0);
        let option = definition.options[next].gid.clone();
        self.send(CoreCommand::SetCustomField {
            task_gid,
            field_gid,
            values: vec![option],
        });
        cx.notify();
    }

    /// Opens a dropdown without a real click (UI tests drive this).
    #[doc(hidden)]
    pub fn open_field_dropdown(&mut self, task_gid: &str, field_gid: &str, cx: &mut Context<Self>) {
        self.field_menu = Some(OptionMenu::new(
            MenuKind::Field {
                task_gid: task_gid.to_string(),
                field_gid: field_gid.to_string(),
            },
            Point::default(),
        ));
        cx.notify();
    }

    /// Whether the core has reported an auth outcome (UI tests drive this).
    #[doc(hidden)]
    pub fn auth_decided(&self) -> bool {
        self.auth_checked
    }

    /// Number of accounts in the settings switcher (UI tests drive this).
    #[doc(hidden)]
    pub fn account_count(&self) -> usize {
        self.accounts.len()
    }

    /// Whether a named field belongs to one project (UI tests drive this).
    #[doc(hidden)]
    pub fn field_visible_for_project(&self, field_name: &str, project_gid: &str) -> bool {
        let field = FieldValue {
            gid: String::new(),
            name: field_name.to_string(),
            value: String::new(),
            color: None,
        };
        self.field_belongs_to_project(&field, project_gid)
    }

    /// Opens the settings menu (UI tests drive this).
    #[doc(hidden)]
    pub fn open_settings_menu(&mut self, cx: &mut Context<Self>) {
        self.field_menu = Some(OptionMenu::new(MenuKind::Settings, Point::default()));
        cx.notify();
    }

    /// Opens one project's section menu (UI tests drive this).
    #[doc(hidden)]
    pub fn open_project_section_menu(
        &mut self,
        task_gid: &str,
        project_gid: &str,
        cx: &mut Context<Self>,
    ) {
        self.field_menu = Some(OptionMenu::new(
            MenuKind::ProjectSection {
                task_gid: task_gid.to_string(),
                project_gid: project_gid.to_string(),
            },
            Point::default(),
        ));
        cx.notify();
    }

    /// Opens the section menu for a task.
    #[doc(hidden)]
    pub fn open_section_menu(&mut self, task_gid: &str, cx: &mut Context<Self>) {
        self.field_menu = Some(OptionMenu::new(
            MenuKind::Section {
                task_gid: task_gid.to_string(),
            },
            Point::default(),
        ));
        cx.notify();
    }

    /// Whether the dropdown is open.
    #[doc(hidden)]
    pub fn field_dropdown_open(&self) -> bool {
        self.field_menu.is_some()
    }

    /// Cycles an enum field (UI tests drive this).
    #[doc(hidden)]
    pub fn cycle_task_field(&mut self, task_gid: &str, field_gid: &str, cx: &mut Context<Self>) {
        self.cycle_field(task_gid.to_string(), field_gid.to_string(), cx);
    }

    /// Flips between list and board, which is what the single header button does.
    fn toggle_view_mode(&mut self, cx: &mut Context<Self>) {
        let next = match self.view_mode {
            ViewMode::List => ViewMode::Board,
            ViewMode::Board => ViewMode::List,
        };
        self.switch_view(next, cx);
    }

    /// Flips the view mode (UI tests drive this).
    #[doc(hidden)]
    pub fn toggle_view(&mut self, cx: &mut Context<Self>) {
        self.toggle_view_mode(cx);
    }

    fn switch_view(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        self.send(CoreCommand::SaveViewMode(mode));
        cx.notify();
    }

    fn render_board(&mut self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        let mut buckets: Vec<(String, String, Vec<TaskListItem>)> = self
            .sections
            .iter()
            .map(|section| {
                let tasks = self
                    .tasks
                    .iter()
                    .filter(|task| task.section_gid.as_deref() == Some(section.gid.as_str()))
                    .cloned()
                    .collect();
                (section.gid.clone(), section.name.clone(), tasks)
            })
            .collect();
        let unsectioned: Vec<TaskListItem> = self
            .tasks
            .iter()
            .filter(|task| task.section_gid.is_none())
            .cloned()
            .collect();
        if !unsectioned.is_empty() {
            buckets.push((
                "unsectioned".to_string(),
                "No section".to_string(),
                unsectioned,
            ));
        }

        if buckets.is_empty() {
            if self.syncing {
                let block = cx.theme().muted;
                let background = cx.theme().secondary;
                return h_flex()
                    .gap_3()
                    .p_4()
                    .size_full()
                    .overflow_hidden()
                    .children((0..3).map(|_| {
                        v_flex()
                            .w(px(260.))
                            .flex_shrink_0()
                            .gap_2()
                            .rounded_lg()
                            .bg(background.opacity(0.25))
                            .p_3()
                            .child(skeleton_box(80., 12., block))
                            .child(skeleton_box(236., 70., block))
                            .child(skeleton_box(236., 70., block))
                            .into_any_element()
                    }))
                    .into_any_element();
            }
            return empty_state(IconName::Kanban, "No sections yet", cx);
        }

        let columns: Vec<AnyElement> = buckets
            .into_iter()
            .map(|(gid, name, tasks)| self.render_column(gid, name, tasks, layout, cx))
            .collect();

        h_flex()
            .size_full()
            .gap_3()
            .p_3()
            .items_start()
            .overflow_scrollbar()
            .children(columns)
            .into_any_element()
    }

    fn render_column(
        &mut self,
        section_gid: String,
        title: String,
        tasks: Vec<TaskListItem>,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let column_bg = cx.theme().muted;
        let count = tasks.len();
        // A column with hundreds of cards renders a batch; the rest arrive on
        // demand instead of building every card on every frame.
        let shown = tasks.len().min(self.board_card_limit);
        let cards: Vec<AnyElement> = tasks
            .into_iter()
            .take(shown)
            .map(|task| self.render_card(task, cx))
            .collect();
        let hidden = count.saturating_sub(shown);

        let mut body = v_flex().gap_2();
        if hidden > 0 {
            body = body.child(
                div().py_1().flex().justify_center().child(
                    button(ElementId::Name(format!("board-more-{section_gid}").into()))
                        .label(format!("Show {} more", hidden.min(60)))
                        .compact()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.board_card_limit += 60;
                            cx.notify();
                        })),
                ),
            );
        }
        if cards.is_empty() {
            body = body.child(
                div()
                    .py_4()
                    .flex()
                    .justify_center()
                    .child(Label::new("No tasks").text_xs().text_color(muted)),
            );
        }
        body = body.children(cards);

        // The column owns its vertical scroll: the board scrolls sideways, each
        // column scrolls its own cards.
        let scroll = self
            .column_scrolls
            .entry(section_gid.clone())
            .or_default()
            .clone();

        v_flex()
            .id(ElementId::Name(format!("column-{section_gid}").into()))
            .w(layout.column)
            .h_full()
            .min_h(px(0.))
            .flex_shrink_0()
            .gap_2()
            .p_2()
            .rounded_lg()
            .bg(column_bg)
            .border_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .px_1()
                    .py_1()
                    .child(
                        Label::new(title)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .truncate(),
                    )
                    .child(Label::new(count.to_string()).text_xs().text_color(muted)),
            )
            .child(
                div()
                    .id(ElementId::Name(
                        format!("column-scroll-{section_gid}").into(),
                    ))
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(body),
            )
            .into_any_element()
    }

    fn render_card(&mut self, task: TaskListItem, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let border = cx.theme().border;
        let card_bg = cx.theme().popover;
        let chip_bg = cx.theme().secondary;
        let check_gid = task.gid.clone();
        let open_gid = task.gid.clone();
        let completed = task.completed;
        let warning = cx.theme().warning;
        let success = cx.theme().success;
        let plain = cx.theme().foreground;
        let due = due_display(
            task.due_on.as_deref(),
            task.due_at.as_deref(),
            Local::now().date_naive(),
        );
        let assignee = task.assignee_name.clone();
        let subtasks = task.num_subtasks;
        let visible_fields: Vec<&FieldValue> = task
            .fields
            .iter()
            .filter(|field| self.field_in_view(field))
            .collect();
        let field_chips: Vec<AnyElement> = visible_fields
            .iter()
            .take(4)
            .map(|field| {
                self.field_chip_for(
                    &task.gid,
                    &format!("card-{}", task.gid),
                    field,
                    task.sync_pending,
                    cx,
                )
            })
            .collect();
        let extra_fields = visible_fields.len().saturating_sub(4);

        let title = Label::new(task.name.clone()).text_sm().truncate();
        let title = if completed {
            title.text_color(muted)
        } else {
            title
        };

        let mut card = h_flex()
            .id(ElementId::Name(format!("card-{}", task.gid).into()))
            .w_full()
            .items_start()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .cursor_pointer();

        card = card
            .child(
                checkbox(ElementId::Name(format!("card-check-{}", task.gid).into()))
                    .checked(completed)
                    .on_change(cx.listener(move |this, checked, _, _| {
                        this.send(CoreCommand::ToggleTaskComplete {
                            task_gid: check_gid.clone(),
                            completed: *checked,
                        });
                    })),
            )
            .child(
                v_flex().flex_1().min_w(px(0.)).gap_2().child(title).child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .children(field_chips)
                        .children(
                            (extra_fields > 0).then(|| more_chip(extra_fields, muted, chip_bg)),
                        )
                        .children(due.map(|(text, tone)| {
                            self.with_menu(
                                &format!("view-due-{}", task.gid),
                                MenuKind::Due {
                                    task_gid: task.gid.clone(),
                                },
                                cx,
                                due_chip(
                                    text,
                                    due_tone_colour(tone, warning, success, danger, plain),
                                    chip_bg,
                                    "card",
                                ),
                            )
                        }))
                        .children(
                            (subtasks > 0).then(|| {
                                count_chip(subtasks, IconName::ListChecks, muted, chip_bg)
                            }),
                        )
                        .child(div().flex_1())
                        .child(
                            self.with_menu(
                                &format!("view-assignee-{}", task.gid),
                                MenuKind::Assignee {
                                    task_gid: task.gid.clone(),
                                },
                                cx,
                                assignee
                                    .clone()
                                    .map(|name| avatar(&name, 18.))
                                    .unwrap_or_else(|| {
                                        Label::new("Unassigned")
                                            .text_xs()
                                            .text_color(muted)
                                            .into_any_element()
                                    }),
                            ),
                        ),
                ),
            );

        card.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.claim_drawer_press()),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.field_menu.is_some() || this.click_suppressed() {
                return;
            }
            this.open_task(open_gid.clone(), window, cx);
        }))
        .into_any_element()
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            if self.syncing {
                // Nothing cached yet: show that rows are on their way.
                let block = cx.theme().muted;
                return v_flex()
                    .flex_1()
                    .size_full()
                    .overflow_hidden()
                    .py_2()
                    .children((0..6).map(|_| skeleton_row(block)))
                    .into_any_element();
            }
            return empty_state(IconName::ListChecks, "No tasks yet", cx);
        }

        let row_sizes = self.row_sizes.clone();
        div()
            .id(ElementId::Name("list-scroll".into()))
            .flex_1()
            .size_full()
            .overflow_hidden()
            .py_2()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "task-rows",
                    row_sizes,
                    |shell, range, _, cx| {
                        range
                            .map(|index| shell.render_row(index, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.list_scroll)
                .size_full(),
            )
            .into_any_element()
    }

    fn maybe_report_bench(&mut self) {
        if self.bench_reported {
            return;
        }
        let Some(start) = self.bench_start else {
            return;
        };
        if self.tasks.is_empty() {
            return;
        }

        self.bench_reported = true;
        let elapsed = start.elapsed();
        let rss_mib = current_rss_mib();
        match rss_mib {
            Some(rss) => println!(
                "bench-startup: {:.1} ms to first painted task list, {:.1} MiB RSS, {} tasks",
                elapsed.as_secs_f64() * 1000.0,
                rss,
                self.tasks.len()
            ),
            None => println!(
                "bench-startup: {:.1} ms to first painted task list, {} tasks",
                elapsed.as_secs_f64() * 1000.0,
                self.tasks.len()
            ),
        }
        std::process::exit(0);
    }

    /// Full-window cover shown until the first sync finishes.
    fn render_loading_screen(&self, cx: &mut Context<Self>) -> AnyElement {
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let border = cx.theme().border;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_5()
            .bg(background)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(skeleton_box(26., 26., accent))
                    .child(
                        Label::new("asana-rs")
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground),
                    ),
            )
            .child(
                v_flex()
                    .w(px(320.))
                    .gap_3()
                    .items_center()
                    .child(
                        Label::new("Syncing your workspace")
                            .text_sm()
                            .text_color(foreground),
                    )
                    .child(
                        Label::new("Projects, tasks and fields, one moment...")
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(border)
                            .child(div().w(px(140.)).h(px(4.)).rounded_full().bg(accent)),
                    ),
            )
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let background = cx.theme().status_bar;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;

        let mut row = h_flex()
            .h(px(26.))
            .px_3()
            .gap_2()
            .items_center()
            .bg(background)
            .border_t_1()
            .border_color(border)
            .child(
                Icon::new(if self.syncing {
                    IconName::CircleDashed
                } else {
                    IconName::CircleCheckBig
                })
                .w(px(12.))
                .h(px(12.))
                .text_color(if self.syncing { warning } else { muted }),
            )
            .child(
                Label::new(if self.syncing {
                    "Syncing..."
                } else {
                    "Up to date"
                })
                .text_xs()
                .font_weight(if self.syncing {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if self.syncing { warning } else { muted }),
            );

        if let Some((level, message)) = &self.status
            && matches!(level, ToastLevel::Warning | ToastLevel::Error)
        {
            let color = if *level == ToastLevel::Error {
                danger
            } else {
                warning
            };
            row = row
                .child(div().flex_1())
                .child(Label::new(message.clone()).text_xs().text_color(color));
        }

        row.into_any_element()
    }

    fn render_inbox(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let success = cx.theme().success;

        let activity_total = self.inbox_items.len();
        let unread = self.inbox_items.iter().filter(|item| !item.is_read).count();
        let read = activity_total.saturating_sub(unread);
        let system_total = self.notifications.len();
        let showing_activity = self.inbox_source == InboxSource::Activity;

        let action = if showing_activity {
            (unread > 0).then(|| {
                button("mark-all-read")
                    .icon(IconName::CheckCheck)
                    .label("Mark all read")
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.mark_all_inbox_read(cx)))
                    .into_any_element()
            })
        } else {
            (system_total > 0).then(|| {
                button("clear-inbox")
                    .icon(IconName::Trash)
                    .label("Clear all")
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.clear_notifications(cx)))
                    .into_any_element()
            })
        };

        let header = h_flex()
            .px_6()
            .pt_5()
            .pb_2()
            .items_center()
            .gap_3()
            .child(
                Label::new("Inbox")
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(div().flex_1())
            .children(action);

        // Source: Asana's server-side Inbox, or the app's own session notices.
        let mut sources = h_flex().px_6().pb_2().gap_1().items_center();
        for (target, label, count) in [
            (InboxSource::Activity, "Activity", activity_total),
            (InboxSource::System, "System", system_total),
        ] {
            let mut button = button(ElementId::Name(format!("inbox-source-{label}").into()))
                .label(format!("{label} {count}"))
                .compact();
            button = if self.inbox_source == target {
                button.primary()
            } else {
                button.ghost()
            };
            sources = sources.child(button.on_click(cx.listener(move |this, _, _, cx| {
                this.select_inbox_source(target, cx);
            })));
        }

        // The Notifications API has no archive, so read state is the only split.
        let filters = showing_activity.then(|| {
            let mut filters = h_flex().px_6().pb_2().gap_1().items_center();
            for (target, label, count) in [
                (InboxFilter::Inbox, "Inbox", unread),
                (InboxFilter::Read, "Read", read),
            ] {
                let mut button = button(ElementId::Name(format!("inbox-filter-{label}").into()))
                    .label(format!("{label} {count}"))
                    .compact();
                button = if self.inbox_filter == target {
                    button.primary()
                } else {
                    button.ghost()
                };
                filters = filters.child(button.on_click(cx.listener(move |this, _, _, cx| {
                    this.select_inbox_filter(target, cx);
                })));
            }
            filters.into_any_element()
        });

        let toolbar = h_flex()
            .px_6()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                Icon::new(IconName::ListFilter)
                    .w(px(13.))
                    .h(px(13.))
                    .text_color(muted),
            )
            .child(Label::new("Sort: Newest").text_xs().text_color(muted))
            .child(div().flex_1())
            .child(
                Label::new(if showing_activity {
                    format!("{unread} unread")
                } else {
                    format!("{system_total} notices")
                })
                .text_xs()
                .text_color(muted),
            );

        // When the last load failed, say so instead of claiming the user is
        // caught up: an empty pane must explain itself.
        let banner = (showing_activity && self.inbox_error.is_some()).then(|| {
            let message = self.inbox_error.clone().unwrap_or_default();
            div()
                .px_6()
                .pb_2()
                .child(
                    h_flex()
                        .p_3()
                        .gap_2()
                        .items_center()
                        .rounded_md()
                        .bg(danger.opacity(0.12))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .w(px(15.))
                                .h(px(15.))
                                .text_color(danger),
                        )
                        .child(
                            Label::new(message)
                                .text_xs()
                                .text_color(danger)
                                .flex_1()
                                .min_w(px(0.)),
                        )
                        .child(button("retry-inbox").label("Retry").compact().on_click(
                            cx.listener(|this, _, _, cx| {
                                this.send(CoreCommand::RefreshInbox);
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element()
        });

        let today = Local::now().date_naive();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_date: Option<NaiveDate> = None;

        if showing_activity {
            let listed: Vec<InboxItem> = self
                .inbox_items
                .iter()
                .filter(|item| match self.inbox_filter {
                    InboxFilter::Inbox => !item.is_read,
                    InboxFilter::Read => item.is_read,
                })
                .cloned()
                .collect();
            for item in listed {
                if let Some(created) = item_created_at(&item) {
                    let date = created.date_naive();
                    if last_date != Some(date) {
                        rows.push(day_heading(date, today, border));
                        last_date = Some(date);
                    }
                }
                rows.push(self.render_inbox_row(&item, muted, primary, cx));
            }
            if rows.is_empty() {
                let text = if self.inbox_error.is_some() {
                    "No notifications loaded"
                } else {
                    match self.inbox_filter {
                        InboxFilter::Inbox => "You are all caught up",
                        InboxFilter::Read => "Nothing read yet",
                    }
                };
                rows.push(empty_state(IconName::Inbox, text, cx));
            }
        } else {
            for entry in self.notifications.clone() {
                let date = entry.at.date_naive();
                if last_date != Some(date) {
                    rows.push(day_heading(date, today, border));
                    last_date = Some(date);
                }
                rows.push(render_system_row(&entry, muted, danger, warning, success));
            }
            if rows.is_empty() {
                rows.push(empty_state(
                    IconName::Inbox,
                    "No notices from this session",
                    cx,
                ));
            }
        }

        // Long Inbox histories render in batches too, like the board columns.
        if rows.len() > self.inbox_row_limit {
            let hidden = rows.len() - self.inbox_row_limit;
            rows.truncate(self.inbox_row_limit);
            rows.push(
                h_flex()
                    .justify_center()
                    .py_2()
                    .child(
                        button(ElementId::Name("inbox-more".into()))
                            .label(format!("Show {hidden} more"))
                            .compact()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.inbox_row_limit += 60;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }

        v_flex()
            .size_full()
            .min_h(px(0.))
            .child(header)
            .child(sources)
            .children(filters)
            .children(banner)
            .child(toolbar)
            .child(
                div()
                    .id(ElementId::Name("inbox-scroll".into()))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.inbox_scroll)
                    .child(
                        h_flex().justify_center().child(
                            v_flex()
                                .w_full()
                                .max_w(px(760.))
                                .px_6()
                                .py_2()
                                .children(rows),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_inbox_row(
        &mut self,
        item: &InboxItem,
        muted: Hsla,
        primary: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border = cx.theme().border;
        let gid = item.gid.clone();
        let unread = !item.is_read;
        let actor = item
            .actor_name
            .clone()
            .unwrap_or_else(|| "Asana".to_string());
        let title = inbox_title(item);
        let body = inbox_body(item);
        let stamp = item_created_at(item).map(stamp_label);
        let toggle_gid = gid.clone();

        h_flex()
            .id(ElementId::Name(format!("inbox-item-{gid}").into()))
            .w_full()
            .items_start()
            .gap_3()
            .px_2()
            .py_3()
            .rounded_md()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_inbox_item(toggle_gid.clone(), cx);
            }))
            .child(
                // The left circle is the read toggle, as in the web Inbox.
                div()
                    .mt_1()
                    .w(px(16.))
                    .h(px(16.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_1()
                    .border_color(if unread { primary } else { border })
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(unread.then(|| {
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(primary)
                            .into_any_element()
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_1()
                    .child(
                        Label::new(title)
                            .id(ElementId::Name(format!("inbox-title-{gid}").into()))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(avatar(&actor, 18.))
                            .child(
                                Label::new(actor.clone())
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .children(inbox_meta_action(item).map(|action| {
                                Label::new(action)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .into_any_element()
                            }))
                            .children(stamp.map(|stamp| {
                                Label::new(format!("· {stamp}"))
                                    .id(ElementId::Name(format!("inbox-stamp-{gid}").into()))
                                    .text_xs()
                                    .text_color(muted)
                                    .into_any_element()
                            })),
                    )
                    .children(body.map(|body| {
                        Label::new(body)
                            .id(ElementId::Name(format!("inbox-body-{gid}").into()))
                            .text_sm()
                            .text_color(muted)
                            .into_any_element()
                    })),
            )
            .into_any_element()
    }

    fn render_main(&mut self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        if self.show_inbox {
            return self.render_inbox(cx);
        }

        let border = cx.theme().border;

        let header = h_flex()
            .h(px(48.))
            .px_4()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            // The header is chrome, not empty space: pressing Refresh, Search or
            // the view toggle must reach the button instead of dismissing the
            // drawer out from under the click.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.claim_drawer_press()),
            )
            .child(
                Label::new(self.container_title())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate(),
            )
            .child(div().flex_1())
            .children(self.syncing.then(|| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(cx.theme().warning.opacity(0.14))
                    .child(
                        Icon::new(IconName::CircleDashed)
                            .w(px(11.))
                            .h(px(11.))
                            .text_color(cx.theme().warning),
                    )
                    .child(
                        Label::new("Syncing")
                            .text_xs()
                            .text_color(cx.theme().warning),
                    )
                    .into_any_element()
            }))
            .child(
                button("refresh")
                    .icon(IconName::RefreshCw)
                    .compact()
                    .loading(self.syncing)
                    .tooltip(if self.syncing {
                        "Syncing..."
                    } else {
                        "Refresh"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.syncing {
                            return;
                        }
                        this.send(CoreCommand::RefreshView {
                            view_id: this.view_id,
                        });
                        cx.notify();
                    })),
            )
            .child(
                button("open-palette")
                    .icon(IconName::Search)
                    .label("Search")
                    .compact()
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(border))
            .child(
                // One control: the icon is the mode it switches to, the tooltip
                // names it, and the click flips the mode.
                button("view-toggle")
                    .icon(match self.view_mode {
                        ViewMode::List => IconName::Kanban,
                        ViewMode::Board => IconName::List,
                    })
                    .compact()
                    .tooltip(match self.view_mode {
                        ViewMode::List => "Switch to board",
                        ViewMode::Board => "Switch to list",
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_view_mode(cx))),
            );

        let body = match self.view_mode {
            ViewMode::List => self.render_list(cx),
            ViewMode::Board => self.render_board(layout, cx),
        };

        let activity = if self.syncing {
            div()
                .h(px(2.))
                .w_full()
                .bg(cx.theme().primary)
                .into_any_element()
        } else {
            div().h(px(2.)).w_full().bg(border).into_any_element()
        };

        v_flex()
            .size_full()
            .child(header)
            .child(activity)
            .child(div().flex_1().overflow_hidden().child(body))
            .into_any_element()
    }
}

impl Drop for AppShell {
    fn drop(&mut self) {
        // The window is going away: tell the core to checkpoint and stop.
        let _ = self.core.commands.send(CoreCommand::Shutdown);
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.maybe_report_bench();

        for (level, message) in std::mem::take(&mut self.pending_toasts) {
            let kind = match level {
                ToastLevel::Info => NotificationType::Info,
                ToastLevel::Success => NotificationType::Success,
                ToastLevel::Warning => NotificationType::Warning,
                ToastLevel::Error => NotificationType::Error,
            };
            window.push_notification(Notification::new().message(message).with_type(kind), cx);
        }

        if let Some(submit) = self.pending_submit.take() {
            self.run_pending_submit(submit, window, cx);
        }

        // Before the core reports an auth outcome, show the cover: the PAT gate
        // must not flash for a signed-in user on every start.
        if !self.authenticated && !self.auth_checked {
            return self.render_loading_screen(cx);
        }
        if !self.authenticated {
            return self.render_auth_gate(cx);
        }

        if !self.first_sync_done {
            return self.render_loading_screen(cx);
        }

        // Reserve the drawer as soon as a task is selected: while the next
        // detail is in flight the pane keeps its width and shows a skeleton
        // instead of unmounting and remounting, which made switching janky.
        let drawer_open = self.selected_task.is_some();
        let layout = Layout::for_window(
            window.viewport_size(),
            drawer_open,
            self.sections.len().max(1),
        );
        let sidebar = self.render_sidebar(&layout, cx);
        let body = if self.palette_open {
            self.render_palette(cx)
        } else {
            self.render_main(&layout, cx)
        };
        let drawer = self.render_drawer(window, &layout, cx);
        let footer = self.render_footer(cx);

        let border = cx.theme().border;
        let sidebar_bg = cx.theme().sidebar;
        let background = cx.theme().background;

        let main = h_flex()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id(ElementId::Name("sidebar-pane".into()))
                    .w(layout.sidebar)
                    .flex_shrink_0()
                    .h_full()
                    .bg(sidebar_bg)
                    .border_r_1()
                    .border_color(border)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.selected_task.is_some() {
                                this.close_drawer(cx);
                            }
                        }),
                    )
                    .child(sidebar),
            )
            .child(
                div()
                    .id(ElementId::Name("body-pane".into()))
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .h_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.press_outside_drawer(cx)),
                    )
                    .opacity(if self.syncing { 0.55 } else { 1.0 })
                    .child(body),
            )
            .children(drawer);

        let field_backdrop = self.render_field_backdrop(window, cx);
        let field_menu = self.render_field_menu(window, cx);

        let mut root = v_flex()
            .size_full()
            .bg(background)
            .child(main)
            .child(footer)
            .children(field_backdrop)
            .children(field_menu);

        root = root.on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
            if this.palette_open {
                this.close_palette(cx);
            } else {
                this.open_palette(window, cx);
            }
        }));
        root = root.on_action(cx.listener(|this, _: &CloseOverlay, _window, cx| {
            if this.palette_open {
                this.close_palette(cx);
            } else if this.selected_task.is_some() {
                this.close_drawer(cx);
            }
        }));

        root.into_any_element()
    }
}

/// Geometry derived from the window so the shell adapts instead of clipping.
struct Layout {
    sidebar: Pixels,
    drawer: Pixels,
    column: Pixels,
    compact: bool,
}

impl Layout {
    fn for_window(viewport: Size<Pixels>, drawer_open: bool, columns: usize) -> Self {
        let width = viewport.width.as_f32();
        let compact = width < 1100.0;
        let sidebar = if compact { 200.0 } else { 248.0 };
        let drawer = if drawer_open {
            (width * 0.32).clamp(300.0, 440.0)
        } else {
            0.0
        };
        let board = (width - sidebar - drawer - 24.0).max(240.0);
        let column = if columns <= 1 {
            board.min(360.0)
        } else {
            (board / columns as f32).clamp(220.0, 360.0)
        };
        Self {
            sidebar: px(sidebar),
            drawer: px(drawer),
            column: px(column),
            compact,
        }
    }
}

fn split_notification(message: &str) -> (String, String) {
    if let Some((head, tail)) = message.split_once(": ") {
        let head = head.trim();
        if !head.is_empty() && head.chars().count() <= 60 {
            return (capitalize(head), tail.trim().to_string());
        }
    }
    let trimmed = message.trim();
    (capitalize(trimmed), trimmed.to_string())
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        "Today".to_string()
    } else if Some(date) == today.pred_opt() {
        "Yesterday".to_string()
    } else {
        date.format("%B %-d, %Y").to_string()
    }
}

fn stamp_label(at: DateTime<Local>) -> String {
    let today = Local::now().date_naive();
    let date = at.date_naive();
    let day = if date == today {
        "Today".to_string()
    } else if Some(date) == today.pred_opt() {
        "Yesterday".to_string()
    } else {
        at.format("%b %-d").to_string()
    };
    let (is_pm, hour) = at.hour12();
    let hour = if hour == 0 { 12 } else { hour };
    format!(
        "{day} at {hour}:{:02}{}",
        at.minute(),
        if is_pm { "pm" } else { "am" }
    )
}

/// One app-local notice. The System side is a log: nothing to mark, nothing to
/// archive, just the session's messages.
fn render_system_row(
    entry: &NotificationEntry,
    muted: Hsla,
    danger: Hsla,
    warning: Hsla,
    success: Hsla,
) -> AnyElement {
    let color = match entry.level {
        ToastLevel::Info => muted,
        ToastLevel::Success => success,
        ToastLevel::Warning => warning,
        ToastLevel::Error => danger,
    };
    let id = entry.id;
    let has_body = !entry.body.trim().is_empty() && entry.body != entry.title;

    h_flex()
        .id(ElementId::Name(format!("notification-{id}").into()))
        .w_full()
        .items_start()
        .gap_3()
        .px_2()
        .py_3()
        .rounded_md()
        .child(
            Icon::new(level_icon(entry.level))
                .w(px(16.))
                .h(px(16.))
                .text_color(color)
                .mt_1(),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_1()
                .child(
                    Label::new(entry.title.clone())
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1()
                        .truncate(),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(avatar("asana-rs", 20.))
                        .child(
                            Label::new("asana-rs")
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            Label::new(stamp_label(entry.at))
                                .text_xs()
                                .text_color(muted),
                        ),
                )
                .children(has_body.then(|| {
                    Label::new(entry.body.clone())
                        .text_sm()
                        .text_color(muted)
                        .into_any_element()
                })),
        )
        .into_any_element()
}

/// Parses a notification timestamp into local time.
fn item_created_at(item: &InboxItem) -> Option<DateTime<Local>> {
    let raw = item.created_at.as_deref()?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|instant| instant.with_timezone(&Local))
}

/// A day separator for the grouped inbox: a rule, then the label.
fn day_heading(date: NaiveDate, today: NaiveDate, border: Hsla) -> AnyElement {
    v_flex()
        .w_full()
        .gap_2()
        .pt_3()
        .pb_2()
        .child(div().h(px(1.)).w_full().bg(border))
        .child(
            Label::new(day_label(date, today))
                .id(ElementId::Name(format!("inbox-day-{date}").into()))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD),
        )
        .into_any_element()
}

/// The action a notification subtype represents, phrased without its subject.
fn inbox_action(subtype: Option<&str>) -> &'static str {
    match subtype {
        Some("comment_added") => "commented",
        Some("assigned") => "assigned a task to you",
        Some("added_to_project") => "added work to a project",
        Some("added_to_portfolio") => "added work to a portfolio",
        Some("completed") => "completed a task",
        Some("due_date_changed") => "changed a due date",
        Some("collaborator_added") => "added you as a collaborator",
        Some("custom_field_changed") => "changed a custom field",
        Some("status_update") => "posted a status update",
        Some("access_request") => "requested access",
        Some("mention") | Some("comment_mention") => "mentioned you",
        _ => "sent an update",
    }
}

/// A human label for a story subtype, including ones the shell does not know.
///
/// The Inbox returns whichever subtype produced the notification, and new ones
/// appear without notice; the raw value is readable enough once the underscores
/// are words and the first letter is capitalised.
fn inbox_subtype_label(subtype: Option<&str>) -> String {
    let Some(raw) = subtype.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return "Notification".to_string();
    };
    let known = match raw {
        "comment_added" => Some("Comment added"),
        "assigned" => Some("Assigned"),
        "added_to_project" => Some("Added to project"),
        "added_to_portfolio" => Some("Added to portfolio"),
        "completed" => Some("Completed"),
        "due_date_changed" => Some("Due date changed"),
        "collaborator_added" => Some("Added as collaborator"),
        "custom_field_changed" => Some("Field changed"),
        "status_update" => Some("Status update"),
        "access_request" => Some("Access requested"),
        "mention" | "comment_mention" => Some("Mentioned you"),
        "task_created" => Some("Task created"),
        "task_completed" => Some("Task completed"),
        "task_assigned" => Some("Task assigned"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_string();
    }
    let mut words = raw.split('_').filter(|word| !word.is_empty());
    let Some(first) = words.next() else {
        return "Notification".to_string();
    };
    let mut label = String::new();
    let mut chars = first.chars();
    if let Some(head) = chars.next() {
        label.extend(head.to_uppercase());
        label.push_str(chars.as_str());
    }
    for word in words {
        label.push(' ');
        label.push_str(word);
    }
    label
}

/// The bold line of an Activity row: the work object, else what happened.
fn inbox_title(item: &InboxItem) -> String {
    item.subject_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| inbox_subtype_label(item.subtype.as_deref()))
}

/// The action phrase for the meta line, only when the title is a work object;
/// without one the subtype already says what happened.
fn inbox_meta_action(item: &InboxItem) -> Option<&'static str> {
    item.subject_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .map(|_| inbox_action(item.subtype.as_deref()))
}

fn inbox_body(item: &InboxItem) -> Option<String> {
    let text = item
        .story_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())?
        .to_string();
    if text == inbox_title(item) {
        return None;
    }
    Some(text)
}

fn level_icon(level: ToastLevel) -> IconName {
    match level {
        ToastLevel::Info => IconName::Info,
        ToastLevel::Success => IconName::CircleCheckBig,
        ToastLevel::Warning => IconName::TriangleAlert,
        ToastLevel::Error => IconName::CircleX,
    }
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .next()
        .and_then(|word| word.chars().next())
        .map(|first| first.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

/// A coloured initial, keyed on the name so a person keeps the same colour.
fn avatar(name: &str, size: f32) -> AnyElement {
    let (background, foreground) = crate::theme::avatar(name);
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(background)
        .flex()
        .items_center()
        .justify_center()
        .child(
            Label::new(initials(name))
                .id(ElementId::Name(format!("avatar-{}", initials(name)).into()))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(foreground),
        )
        .into_any_element()
}

/// Whether a definition was declared by one project. An empty list means the
/// attribution has not been read, not that the field belongs everywhere.
fn definition_declared_in(definition: &CustomFieldDefinition, project_gid: &str) -> bool {
    definition.projects.iter().any(|gid| gid == project_gid)
}

/// The text a field chip shows. An unset field says so, because an empty
/// coloured pill is indistinguishable from a loading skeleton.
fn field_chip_text(field: &FieldValue) -> SharedString {
    if field.value.trim().is_empty() {
        "Not set".into()
    } else {
        field.value.clone().into()
    }
}

/// One custom-field value as a coloured chip, the way Asana colours its pills.
fn field_chip(field: &FieldValue, scope: &str) -> Stateful<Div> {
    let colour = crate::theme::annotation(field.color.as_deref().unwrap_or_default());
    let text = field_chip_text(field);
    h_flex()
        // A stateful id, so a card can attach a click to the chip itself.
        .id(ElementId::Name(
            format!("field-{scope}-{}-{}", field.name, field.value).into(),
        ))
        .flex_shrink_0()
        .max_w(px(120.))
        .px_2()
        .py_1()
        .rounded_md()
        .bg(colour.opacity(0.16))
        .items_center()
        .child(
            Label::new(text)
                .id(ElementId::Name(
                    format!("field-label-{scope}-{}-{}", field.name, field.value).into(),
                ))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(colour)
                .truncate(),
        )
}

/// "+2": how many custom fields the row is not showing.
fn more_chip(count: usize, muted: Hsla, background: Hsla) -> AnyElement {
    h_flex()
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(background)
        .items_center()
        .child(Label::new(format!("+{count}")).text_xs().text_color(muted))
        .into_any_element()
}

/// A button that shows the hand cursor.
///
/// The component default is the arrow; this shell uses a pointer for everything
/// clickable, which is what makes an affordance readable before the click.
fn button(id: impl Into<ElementId>) -> Button {
    gpui_kit::component::button::Button::new(id).cursor_pointer()
}

/// A checkbox that shows the hand cursor, same reason as the button helper.
fn checkbox(id: impl Into<ElementId>) -> Checkbox {
    gpui_kit::component::checkbox::Checkbox::new(id).cursor_pointer()
}

/// A sidebar row that shows the hand cursor, same reason as the button helper.
fn sidebar_item(label: impl Into<SharedString>) -> SidebarMenuItem {
    gpui_kit::component::sidebar::SidebarMenuItem::new(label).cursor_pointer()
}

/// What the open dropdown lists.
#[derive(Clone)]
enum MenuKind {
    Field {
        task_gid: String,
        field_gid: String,
    },
    Section {
        task_gid: String,
    },
    ProjectSection {
        task_gid: String,
        project_gid: String,
    },
    Assignee {
        task_gid: String,
    },
    Due {
        task_gid: String,
    },
    Settings,
}

/// The open dropdown and where it was opened.
struct OptionMenu {
    kind: MenuKind,
    anchor: Point<Pixels>,
}

impl OptionMenu {
    fn new(kind: MenuKind, anchor: Point<Pixels>) -> Self {
        Self { kind, anchor }
    }

    fn task_gid(&self) -> &str {
        match &self.kind {
            MenuKind::Field { task_gid, .. }
            | MenuKind::Section { task_gid }
            | MenuKind::ProjectSection { task_gid, .. }
            | MenuKind::Assignee { task_gid }
            | MenuKind::Due { task_gid } => task_gid,
            MenuKind::Settings => "",
        }
    }
}

/// What picking a menu row does.
enum MenuAction {
    SetFieldOption(String),
    MoveToSection(String),
    MoveToProjectSection {
        project_gid: String,
        section_gid: String,
    },
    Assign(Option<String>),
    SetDue(DueUpdate),
    ClearCache,
    SwitchAccount(String),
    AddAccount,
    SignOut,
}

/// How a due date reads and how it is coloured.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DueTone {
    Today,
    Tomorrow,
    Overdue,
    Later,
}

/// The calendar date a task is due, preferring due_on and falling back to the
/// date part of due_at so a due time is judged by its day.
fn due_date(due_on: Option<&str>, due_at: Option<&str>) -> Option<NaiveDate> {
    if let Some(date) = due_on
        .filter(|value| !value.is_empty())
        .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
    {
        return Some(date);
    }
    let raw = due_at.filter(|value| !value.is_empty())?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|instant| instant.date_naive())
}

/// The label and tone for a due date, the way Asana words them:
/// Yesterday (red), Today (yellow), Tomorrow (green), otherwise "Nov 30".
fn due_display(
    due_on: Option<&str>,
    due_at: Option<&str>,
    today: NaiveDate,
) -> Option<(String, DueTone)> {
    let date = due_date(due_on, due_at)?;
    let days = (date - today).num_days();
    let (text, tone) = match days {
        0 => ("Today".to_string(), DueTone::Today),
        1 => ("Tomorrow".to_string(), DueTone::Tomorrow),
        -1 => ("Yesterday".to_string(), DueTone::Overdue),
        days if days < 0 => (short_date(date), DueTone::Overdue),
        _ => (short_date(date), DueTone::Later),
    };
    Some((text, tone))
}

/// "Nov 30": the short form used once a date is not one of the three words.
fn short_date(date: NaiveDate) -> String {
    date.format("%b %-d").to_string()
}

fn due_tone_colour(tone: DueTone, pending: Hsla, success: Hsla, danger: Hsla, plain: Hsla) -> Hsla {
    match tone {
        DueTone::Today => pending,
        DueTone::Tomorrow => success,
        DueTone::Overdue => danger,
        // A date beyond tomorrow is not a warning: it reads as normal text.
        DueTone::Later => plain,
    }
}

fn due_chip(due: String, colour: Hsla, background: Hsla, scope: &str) -> AnyElement {
    let color = colour;
    h_flex()
        .flex_shrink_0()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(background)
        .items_center()
        .child(
            Icon::new(IconName::CalendarDays)
                .w(px(12.))
                .h(px(12.))
                .text_color(color),
        )
        .child(
            Label::new(due.clone())
                .id(ElementId::Name(format!("due-{scope}-{due}").into()))
                .text_xs()
                .text_color(color),
        )
        .into_any_element()
}

/// A grey bar used inside drawer skeletons.
fn skeleton_line(block: Hsla) -> AnyElement {
    div()
        .h(px(10.))
        .w_full()
        .rounded_sm()
        .bg(block)
        .into_any_element()
}

/// One placeholder row for a custom field still loading.
fn skeleton_field_row(block: Hsla) -> AnyElement {
    h_flex()
        .gap_3()
        .py_2()
        .items_center()
        .child(
            div()
                .w(px(104.))
                .flex_shrink_0()
                .child(skeleton_box(60., 9., block)),
        )
        .child(skeleton_box(64., 18., block))
        .into_any_element()
}

/// A fixed-size grey block for skeletons.
fn skeleton_box(width: f32, height: f32, block: Hsla) -> AnyElement {
    div()
        .w(px(width))
        .h(px(height))
        .rounded_sm()
        .bg(block)
        .into_any_element()
}

/// One placeholder row while the first load is in flight.
fn skeleton_row(block: Hsla) -> AnyElement {
    h_flex()
        .h(px(46.))
        .w_full()
        .gap_3()
        .px_4()
        .items_center()
        .border_b_1()
        .border_color(block.opacity(0.25))
        .child(div().w(px(15.)).h(px(15.)).rounded_sm().bg(block))
        .child(div().h(px(10.)).w(px(180.)).rounded_sm().bg(block))
        .child(div().flex_1())
        .child(div().h(px(18.)).w(px(54.)).rounded_md().bg(block))
        .child(div().w(px(20.)).h(px(20.)).rounded_full().bg(block))
        .into_any_element()
}

fn count_chip(count: i64, icon: IconName, muted: Hsla, background: Hsla) -> AnyElement {
    h_flex()
        .flex_shrink_0()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(background)
        .items_center()
        .child(Icon::new(icon).w(px(12.)).h(px(12.)).text_color(muted))
        .child(Label::new(count.to_string()).text_xs().text_color(muted))
        .into_any_element()
}

/// One grey block of the drawer skeleton.
fn skeleton_bar(width: f32, height: f32, block: Hsla) -> AnyElement {
    div()
        .h(px(height))
        .w(px(width))
        .rounded_md()
        .bg(block)
        .into_any_element()
}

/// A property row placeholder: label column and control, matching the real rows
/// so the pane does not jump when the detail arrives.
fn skeleton_property_row(width: f32, block: Hsla, border: Hsla) -> AnyElement {
    h_flex()
        .gap_3()
        .py_2()
        .items_center()
        .border_b_1()
        .border_color(border)
        .child(
            div()
                .w(px(104.))
                .flex_shrink_0()
                .child(skeleton_bar(64., 10., block)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(skeleton_bar(width, 14., block)),
        )
        .into_any_element()
}

fn property_row(
    icon: IconName,
    label: &str,
    control: AnyElement,
    border: Hsla,
    muted: Hsla,
) -> AnyElement {
    h_flex()
        .gap_3()
        .py_2()
        .items_center()
        .border_b_1()
        .border_color(border)
        .child(
            h_flex()
                .w(px(104.))
                .flex_shrink_0()
                .gap_2()
                .items_center()
                .child(Icon::new(icon).w(px(14.)).h(px(14.)).text_color(muted))
                .child(
                    Label::new(label.to_string())
                        .id(ElementId::Name(format!("property-{label}").into()))
                        .text_xs()
                        .text_color(muted),
                ),
        )
        .child(div().flex_1().min_w(px(0.)).child(control))
        .into_any_element()
}

fn empty_state(icon: IconName, text: &str, cx: &mut Context<AppShell>) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .child(Icon::new(icon).w(px(28.)).h(px(28.)).text_color(muted))
        .child(Label::new(text.to_string()).text_sm().text_color(muted))
        .into_any_element()
}

/// Resident set size of this process in MiB, when the platform reports it.
fn current_rss_mib() -> Option<f64> {
    let pid = sysinfo::get_current_pid().ok()?;
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]));
    let process = system.process(pid)?;
    Some(process.memory() as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    // Explicit imports: the crate glob would bring GPUI's test macro in and
    // shadow Rust's test attribute.
    use super::{
        FieldValue, InboxItem, field_chip_text, inbox_body, inbox_meta_action, inbox_subtype_label,
        inbox_title,
    };

    fn item(subject: Option<&str>, subtype: Option<&str>, story: Option<&str>) -> InboxItem {
        InboxItem {
            gid: "n1".to_string(),
            created_at: Some("2026-11-25T10:00:00.000Z".to_string()),
            is_read: false,
            actor_name: Some("Marco".to_string()),
            subtype: subtype.map(str::to_string),
            subject_gid: subject.map(|_| "t1".to_string()),
            subject_kind: subject.map(|_| "task".to_string()),
            subject_name: subject.map(str::to_string),
            story_text: story.map(str::to_string),
        }
    }

    /// The reported bug: with no work object, the title and the meta line both
    /// printed the same fallback phrase.
    #[test]
    fn a_notification_without_a_subject_names_its_subtype_once() {
        let item = item(None, Some("task_created"), None);
        assert_eq!(inbox_title(&item), "Task created");
        assert_eq!(
            inbox_meta_action(&item),
            None,
            "the subtype is the title, so the meta line only carries the actor"
        );
        assert_eq!(inbox_body(&item), None);
    }

    #[test]
    fn an_unknown_subtype_is_humanised() {
        assert_eq!(
            inbox_subtype_label(Some("some_new_event")),
            "Some new event"
        );
        assert_eq!(inbox_subtype_label(Some("")), "Notification");
        assert_eq!(inbox_subtype_label(None), "Notification");
    }

    #[test]
    fn a_work_object_is_the_title_and_the_action_is_the_meta() {
        let item = item(Some("Ship it"), Some("comment_added"), Some("looks good"));
        assert_eq!(inbox_title(&item), "Ship it");
        assert_eq!(inbox_meta_action(&item), Some("commented"));
        assert_eq!(inbox_body(&item).as_deref(), Some("looks good"));
    }

    /// The drawer used to draw an empty label in a coloured pill for every
    /// unset field, which read as a loading skeleton.
    #[test]
    fn an_unset_field_chip_says_not_set() {
        let mut field = FieldValue {
            gid: "cf1".into(),
            name: "Priority".into(),
            value: String::new(),
            color: None,
        };
        assert_eq!(field_chip_text(&field).as_ref(), "Not set");

        field.value = "   ".into();
        assert_eq!(
            field_chip_text(&field).as_ref(),
            "Not set",
            "whitespace-only values are unset too"
        );

        field.value = "High".into();
        assert_eq!(field_chip_text(&field).as_ref(), "High");
    }

    #[test]
    fn a_story_text_equal_to_the_title_is_not_repeated() {
        let item = item(None, Some("comment_added"), Some("Comment added"));
        assert_eq!(inbox_title(&item), "Comment added");
        assert_eq!(inbox_body(&item), None);
    }
}
