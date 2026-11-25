//! The three-pane workspace shell: auth gate, sidebar and virtualized task list.
//!
//! The shell owns no domain logic. It sends [`asana_core::CoreCommand`]s and
//! renders whatever [`asana_core::CoreEvent`]s arrive, filtering stale
//! selections by `view_id`.

use std::rc::Rc;
use std::time::Instant;

use asana_core::{
    CoreCommand, CoreEvent, CoreHandle, DueUpdate, ProjectSummary, SearchTaskEntry, SectionSummary,
    StoryItem, TaskDetail, TaskListItem, ToastLevel, UserSummary, ViewMode, WorkspaceSummary,
};
use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    date_picker::{DatePicker, DatePickerEvent, DatePickerState, DateTime as PickerDateTime},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    label::Label,
    notification::{Notification, NotificationType},
    scroll::ScrollableElement as _,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    text::TextView,
    v_flex, v_virtual_list,
};
use gpui_kit::component::{IndexPath, WindowExt as _};
use gpui_kit::*;

actions!(asana_app_shortcuts, [TogglePalette, CloseOverlay]);

/// One entry of an assignee or section picker.
#[derive(Clone)]
struct PickerItem {
    value: String,
    label: String,
}

impl SelectItem for PickerItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone().into()
    }

    fn value(&self) -> &String {
        &self.value
    }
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
    date_picker: Option<Entity<DatePickerState>>,
    _date_subscription: Option<Subscription>,
    assignee_select: Option<Entity<SelectState<SearchableVec<PickerItem>>>>,
    section_select: Option<Entity<SelectState<SearchableVec<PickerItem>>>>,
    _assignee_subscription: Option<Subscription>,
    _section_subscription: Option<Subscription>,
    pickers_preselected: bool,
    pending_toasts: Vec<(ToastLevel, String)>,
    _activation: Option<Subscription>,
    subtask_input: Entity<InputState>,
    comment_input: Entity<InputState>,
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
            date_picker: None,
            _date_subscription: None,
            assignee_select: None,
            section_select: None,
            _assignee_subscription: None,
            _section_subscription: None,
            pickers_preselected: false,
            pending_toasts: Vec::new(),
            subtask_input,
            comment_input,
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

    /// Task currently open in the detail drawer.
    pub fn selected_task(&self) -> Option<&str> {
        self.selected_task.as_deref()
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

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::AuthRequired { reason } => {
                self.authenticated = false;
                self.connecting = false;
                self.pat_error = reason;
            }
            CoreEvent::AuthSucceeded { me: _ } => {
                self.authenticated = true;
                self.connecting = false;
                self.pat_error = None;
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
                self.active_container = active_container_gid;
                self.view_id = view_id;
                self.sections = sections;
                self.tasks = tasks;
                self.view_mode = view_mode;
                self.search_index = searchable_tasks;
                self.rebuild_rows();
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
                if self.active_container.as_deref() != Some(container_gid.as_str()) {
                    self.active_container = Some(container_gid);
                    // The drawer belongs to the container that was on screen;
                    // keeping it open would show a task the list no longer has.
                    self.close_drawer(cx);
                }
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
            CoreEvent::TaskCreated { task, .. } => {
                self.merge_search_entry(Self::search_entry(&task));
                self.tasks.push(task);
                self.rebuild_rows();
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
                self.pending_detail = Some(requested_gid);
                if switching {
                    self.title_edit = None;
                    self.notes_edit = None;
                }
                self.detail = Some(task);
                self.subtasks = subtasks;
                self.stories = stories;
            }
            CoreEvent::StoryAdded {
                task_gid, story, ..
            } => {
                if self.selected_task.as_deref() == Some(task_gid.as_str()) {
                    self.stories.push(story);
                }
            }
            CoreEvent::SyncStateChanged { syncing, .. } => {
                self.syncing = syncing;
            }
            CoreEvent::Toast { level, message } => {
                self.connecting = false;
                if !self.authenticated && level == ToastLevel::Error {
                    self.pat_error = Some(message.clone());
                }
                self.pending_toasts.push((level, message.clone()));
                self.status = Some((level, message));
            }
        }
    }

    fn replace_task(&mut self, task: TaskListItem) {
        if let Some(existing) = self.tasks.iter_mut().find(|item| item.gid == task.gid) {
            *existing = task;
        } else if self.active_container.is_some() {
            self.tasks.push(task);
        }
        self.rebuild_rows();
    }

    /// Palette entry for a list row (the index is kept incrementally, per
    /// SPEC3 section 4.3, so the palette does not go stale between snapshots).
    fn search_entry(task: &TaskListItem) -> SearchTaskEntry {
        SearchTaskEntry {
            gid: task.gid.clone(),
            name: task.name.clone(),
            project_name: None,
            completed: task.completed,
        }
    }

    fn merge_search_entry(&mut self, entry: SearchTaskEntry) {
        match self
            .search_index
            .iter_mut()
            .find(|item| item.gid == entry.gid)
        {
            Some(existing) => *existing = entry,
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

        self.row_sizes = Rc::new(
            rows.iter()
                .map(|row| Size {
                    width: px(1200.),
                    height: match row {
                        Row::Section { .. } => px(34.),
                        Row::Task(_) => px(30.),
                    },
                })
                .collect(),
        );
        self.rows = rows;
    }

    fn connect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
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
        self.view_id += 1;
        self.active_container = Some(project_gid.clone());
        self.send(CoreCommand::SelectProject {
            view_id: self.view_id,
            project_gid,
        });
        cx.notify();
    }

    fn select_my_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.active_workspace.clone() else {
            return;
        };
        self.view_id += 1;
        self.send(CoreCommand::SelectMyTasks {
            view_id: self.view_id,
            workspace_gid: workspace,
        });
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
        self.rebuild_pickers(window, cx);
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
        self.pickers_preselected = false;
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
        self.assignee_select = None;
        self.section_select = None;
        self._assignee_subscription = None;
        self._section_subscription = None;
        self.date_picker = None;
        self._date_subscription = None;
        cx.notify();
    }

    /// Rebuilds the assignee and section pickers for the open task.
    fn rebuild_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut assignee_items = vec![PickerItem {
            value: String::new(),
            label: "Unassigned".to_string(),
        }];
        assignee_items.extend(self.users.iter().map(|user| PickerItem {
            value: user.gid.clone(),
            label: user.name.clone(),
        }));

        let assignee_state =
            cx.new(|cx| SelectState::new(SearchableVec::from(assignee_items), None, window, cx));
        self._assignee_subscription = Some(cx.subscribe(
            &assignee_state,
            |this, _state, event: &SelectEvent<SearchableVec<PickerItem>>, cx| {
                let SelectEvent::Confirm(Some(value)) = event else {
                    return;
                };
                let Some(task_gid) = this.selected_task.clone() else {
                    return;
                };
                let current = this
                    .detail
                    .as_ref()
                    .and_then(|detail| detail.assignee.as_ref().map(|user| user.gid.clone()))
                    .unwrap_or_default();
                if *value == current {
                    return;
                }
                let assignee_gid = if value.is_empty() {
                    Some(None)
                } else {
                    Some(Some(value.clone()))
                };
                this.send(CoreCommand::UpdateTask {
                    task_gid,
                    name: None,
                    notes: None,
                    due: None,
                    assignee_gid,
                });
                cx.notify();
            },
        ));
        self.assignee_select = Some(assignee_state);

        let section_items: Vec<PickerItem> = self
            .sections
            .iter()
            .map(|section| PickerItem {
                value: section.gid.clone(),
                label: section.name.clone(),
            })
            .collect();
        if section_items.is_empty() {
            self.section_select = None;
            self._section_subscription = None;
            return;
        }

        let section_state =
            cx.new(|cx| SelectState::new(SearchableVec::from(section_items), None, window, cx));
        self._section_subscription = Some(cx.subscribe(
            &section_state,
            |this, _state, event: &SelectEvent<SearchableVec<PickerItem>>, cx| {
                let SelectEvent::Confirm(Some(value)) = event else {
                    return;
                };
                let (Some(container_gid), Some(task_gid)) =
                    (this.active_container.clone(), this.selected_task.clone())
                else {
                    return;
                };
                let current = this
                    .detail
                    .as_ref()
                    .and_then(|detail| detail.section_gid.clone())
                    .unwrap_or_default();
                if *value == current {
                    return;
                }
                this.send(CoreCommand::MoveTaskToSection {
                    container_gid,
                    task_gid,
                    target_section_gid: value.clone(),
                });
                cx.notify();
            },
        ));
        self.section_select = Some(section_state);
    }

    fn open_date_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| DatePickerState::new(window, cx));
        let subscription = cx.subscribe(&picker, |this, _picker, event: &DatePickerEvent, cx| {
            let DatePickerEvent::Change(PickerDateTime::Single(Some(value))) = event else {
                return;
            };
            let due = value.date().strftime("%Y-%m-%d").to_string();
            if let Some(task_gid) = this.selected_task.clone() {
                this.send(CoreCommand::UpdateTask {
                    task_gid,
                    name: None,
                    notes: None,
                    due: Some(DueUpdate::Date(due)),
                    assignee_gid: None,
                });
            }
            this.date_picker = None;
            this._date_subscription = None;
            cx.notify();
        });
        self.date_picker = Some(picker);
        self._date_subscription = Some(subscription);
        cx.notify();
    }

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

    fn add_subtask(&mut self, cx: &mut Context<Self>) {
        let Some(parent_gid) = self.selected_task.clone() else {
            return;
        };
        let name = self.subtask_input.read(cx).value().to_string();
        if name.trim().is_empty() {
            return;
        }
        self.send(CoreCommand::CreateTask {
            container_gid: self.active_container.clone(),
            section_gid: None,
            parent_gid: Some(parent_gid),
            name: name.trim().to_string(),
            notes: None,
            due: None,
            assignee_gid: None,
        });
        cx.notify();
    }

    fn send_comment(&mut self, cx: &mut Context<Self>) {
        let Some(task_gid) = self.selected_task.clone() else {
            return;
        };
        let text = self.comment_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.send(CoreCommand::AddComment {
            task_gid,
            text: text.trim().to_string(),
        });
        cx.notify();
    }

    // --------------------------------------------------------------- palette

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search tasks..."));
            self.palette_input = Some(input);
        }
        self.palette_open = true;
        cx.notify();
    }

    fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.palette_input = None;
        cx.notify();
    }

    fn palette_results(&self, cx: &App) -> Vec<SearchTaskEntry> {
        let Some(input) = &self.palette_input else {
            return Vec::new();
        };
        let query = input.read(cx).value().to_string();
        // Borrow the names: cloning every title per keystroke is avoidable work
        // at the 10k-task scale SPEC3 targets.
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
        let mut column = v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .bg(cx.theme().background)
            .child(Label::new("Command palette"))
            .child(
                Button::new("close-palette")
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.close_palette(cx))),
            );

        if let Some(input) = self.palette_input.clone() {
            column = column.child(Input::new(&input));
        }

        if results.is_empty() {
            column = column.child(Label::new("No matching tasks"));
        }

        for entry in results {
            let gid = entry.gid.clone();
            column = column.child(
                div()
                    .id(ElementId::Name(format!("palette-{}", entry.gid).into()))
                    .p_2()
                    .child(Label::new(entry.name))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_palette(cx);
                        this.open_task(gid.clone(), window, cx);
                    })),
            );
        }

        column.into_any_element()
    }

    // --------------------------------------------------------------- drawer

    fn render_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let detail = self.detail.clone()?;

        if !self.pickers_preselected {
            if let Some(select) = self.assignee_select.clone() {
                let row = match detail.assignee.as_ref() {
                    Some(assignee) => self
                        .users
                        .iter()
                        .position(|user| user.gid == assignee.gid)
                        .map(|index| index + 1),
                    None => Some(0),
                };
                if let Some(row) = row {
                    select.update(cx, |state, cx| {
                        state.set_selected_index(
                            Some(IndexPath {
                                section: 0,
                                row,
                                column: 0,
                            }),
                            window,
                            cx,
                        );
                    });
                }
            }
            if let Some(select) = self.section_select.clone()
                && let Some(section_gid) = detail.section_gid.clone()
                && let Some(row) = self
                    .sections
                    .iter()
                    .position(|section| section.gid == section_gid)
            {
                select.update(cx, |state, cx| {
                    state.set_selected_index(
                        Some(IndexPath {
                            section: 0,
                            row,
                            column: 0,
                        }),
                        window,
                        cx,
                    );
                });
            }
            self.pickers_preselected = true;
        }

        let task_gid = self
            .selected_task
            .clone()
            .unwrap_or_else(|| detail.gid.clone());

        let header = h_flex()
            .gap_2()
            .items_center()
            .child(Label::new("Task"))
            .child(
                Button::new("close-drawer")
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.close_drawer(cx))),
            );

        let title_area =
            match self.title_edit.clone() {
                Some(input) => h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&input)))
                    .child(
                        Button::new("save-title")
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save_title(cx))),
                    )
                    .into_any_element(),
                None => h_flex()
                    .gap_2()
                    .items_center()
                    .child(Label::new(detail.name.clone()))
                    .child(Button::new("edit-title").label("Edit").on_click(
                        cx.listener(|this, _, window, cx| this.begin_title_edit(window, cx)),
                    ))
                    .into_any_element(),
            };

        let completion = Checkbox::new("drawer-complete")
            .checked(detail.completed)
            .label("Completed")
            .on_change(cx.listener({
                let task_gid = task_gid.clone();
                move |this, checked, _, _| {
                    this.send(CoreCommand::ToggleTaskComplete {
                        task_gid: task_gid.clone(),
                        completed: *checked,
                    });
                }
            }));

        let notes_area =
            match self.notes_edit.clone() {
                Some(input) => v_flex()
                    .gap_1()
                    .child(Textarea::new(&input))
                    .child(
                        Button::new("save-notes")
                            .label("Save notes")
                            .on_click(cx.listener(|this, _, _, cx| this.save_notes(cx))),
                    )
                    .into_any_element(),
                None => v_flex()
                    .gap_1()
                    .child(TextView::markdown("notes", detail.notes_md.clone()))
                    .child(Button::new("edit-notes").label("Edit notes").on_click(
                        cx.listener(|this, _, window, cx| this.begin_notes_edit(window, cx)),
                    ))
                    .into_any_element(),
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
                    .items_center()
                    .child(
                        Checkbox::new(ElementId::Name(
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
                    .child(Label::new(subtask.name.clone()))
                    .into_any_element()
            })
            .collect();

        let comment_rows: Vec<AnyElement> = self
            .stories
            .iter()
            .map(|story| {
                let author = story.created_by_name.clone().unwrap_or_default();
                v_flex()
                    .id(ElementId::Name(format!("story-{}", story.gid).into()))
                    .gap_1()
                    .child(Label::new(author))
                    .child(TextView::markdown(
                        format!("story-text-{}", story.gid),
                        story.text_md.clone(),
                    ))
                    .into_any_element()
            })
            .collect();

        Some(
            v_flex()
                .w(px(380.))
                .h_full()
                .p_3()
                .gap_2()
                .border_l_1()
                .border_color(cx.theme().border)
                .overflow_y_scrollbar()
                .child(header)
                .child(title_area)
                .child(completion)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Label::new(match detail.due_on.clone() {
                            Some(due) => format!("Due {due}"),
                            None => "No due date".to_string(),
                        }))
                        .child(Button::new("pick-due").label("Set due date").on_click(
                            cx.listener(|this, _, window, cx| this.open_date_picker(window, cx)),
                        ))
                        .children(
                            self.date_picker
                                .clone()
                                .map(|picker| DatePicker::new(&picker).into_any_element()),
                        ),
                )
                .child(Label::new("Assignee"))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .children(self.assignee_select.clone().map(|state| {
                            Select::new(&state)
                                .placeholder("Unassigned")
                                .into_any_element()
                        })),
                )
                .child(Label::new("Section"))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .children(self.section_select.clone().map(|state| {
                            Select::new(&state)
                                .placeholder("Move to section")
                                .into_any_element()
                        })),
                )
                .child(Label::new("Description"))
                .child(notes_area)
                .child(Label::new("Subtasks"))
                .children(subtask_rows)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&self.subtask_input)))
                        .child(
                            Button::new("add-subtask")
                                .label("Add")
                                .on_click(cx.listener(|this, _, _, cx| this.add_subtask(cx))),
                        ),
                )
                .child(Label::new("Comments"))
                .children(comment_rows)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&self.comment_input)))
                        .child(
                            Button::new("send-comment")
                                .label("Send")
                                .on_click(cx.listener(|this, _, _, cx| this.send_comment(cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_auth_gate(&self, cx: &mut Context<Self>) -> AnyElement {
        let message = self
            .pat_error
            .clone()
            .unwrap_or_else(|| "Sign in with a Personal Access Token".to_string());

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(Label::new("asana-rs"))
            .child(Label::new(message))
            .child(div().w(px(420.0)).child(Input::new(&self.pat_input)))
            .child(
                Button::new("connect")
                    .primary()
                    .label(if self.connecting {
                        "Connecting..."
                    } else {
                        "Connect"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let workspace_name = self
            .workspaces
            .iter()
            .find(|workspace| Some(&workspace.gid) == self.active_workspace.as_ref())
            .map(|workspace| workspace.name.clone())
            .unwrap_or_else(|| "No workspace".to_string());

        let projects: Vec<SidebarMenuItem> = self
            .projects
            .iter()
            .map(|project| {
                let gid = project.gid.clone();
                SidebarMenuItem::new(project.name.clone()).on_click(
                    cx.listener(move |this, _, _, cx| this.select_project(gid.clone(), cx)),
                )
            })
            .collect();

        Sidebar::<SidebarGroup<SidebarMenu>>::new("sidebar")
            .header(SidebarHeader::new().child(Label::new("asana-rs")))
            .child(
                SidebarGroup::<SidebarMenu>::new("Workspace")
                    .child(SidebarMenu::new().child(SidebarMenuItem::new(workspace_name))),
            )
            .child(
                SidebarGroup::<SidebarMenu>::new("Navigate").child(
                    SidebarMenu::new().child(
                        SidebarMenuItem::new("My Tasks")
                            .on_click(cx.listener(|this, _, _, cx| this.select_my_tasks(cx))),
                    ),
                ),
            )
            .child(
                SidebarGroup::<SidebarMenu>::new("Projects")
                    .child(SidebarMenu::new().children(projects)),
            )
            .footer(SidebarFooter::new().child(Label::new(if self.syncing {
                "Syncing..."
            } else {
                "Up to date"
            })))
            .into_any_element()
    }

    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.rows.get(index).cloned() {
            Some(Row::Section { gid, name }) => div()
                .id(ElementId::Name(format!("section-{gid}").into()))
                .pt_3()
                .pb_1()
                .mb_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Label::new(name))
                .into_any_element(),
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
        h_flex()
            .id(ElementId::Name(format!("task-{}", task.gid).into()))
            .py_1()
            .px_2()
            .rounded_sm()
            .gap_2()
            .on_click(cx.listener({
                let gid = task.gid.clone();
                move |this, _, window, cx| this.open_task(gid.clone(), window, cx)
            }))
            .items_center()
            .child(
                Checkbox::new(ElementId::Name(format!("check-{}", task.gid).into()))
                    .checked(completed)
                    .on_change(cx.listener(move |this, checked, _, _| {
                        this.send(CoreCommand::ToggleTaskComplete {
                            task_gid: gid.clone(),
                            completed: *checked,
                        });
                    })),
            )
            .child(Label::new(task.name.clone()))
            .children(
                task.due_on
                    .clone()
                    .map(|due| Label::new(due).into_any_element()),
            )
            .children(
                task.assignee_name
                    .clone()
                    .map(|assignee| Label::new(assignee).into_any_element()),
            )
            .into_any_element()
    }

    fn switch_view(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        self.send(CoreCommand::SaveViewMode(mode));
        cx.notify();
    }

    /// One Kanban column per section, with the section's cards.
    fn render_board(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut columns: Vec<AnyElement> = Vec::new();
        let tasks = self.tasks.clone();

        for section in self.sections.clone() {
            let cards: Vec<AnyElement> = tasks
                .iter()
                .filter(|task| task.section_gid.as_deref() == Some(section.gid.as_str()))
                .cloned()
                .map(|task| self.render_card(task, cx))
                .collect();
            columns.push(self.render_column(section.gid, section.name, cards, cx));
        }

        let unsectioned: Vec<AnyElement> = tasks
            .iter()
            .filter(|task| task.section_gid.is_none())
            .cloned()
            .map(|task| self.render_card(task, cx))
            .collect();
        if !unsectioned.is_empty() {
            columns.push(self.render_column(
                "unsectioned".to_string(),
                "No section".to_string(),
                unsectioned,
                cx,
            ));
        }

        if columns.is_empty() {
            return div()
                .size_full()
                .items_center()
                .justify_center()
                .child(Label::new("No sections cached yet"))
                .into_any_element();
        }

        h_flex()
            .size_full()
            .gap_3()
            .p_4()
            .items_start()
            .overflow_scrollbar()
            .children(columns)
            .into_any_element()
    }

    fn render_column(
        &mut self,
        section_gid: String,
        title: String,
        cards: Vec<AnyElement>,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .id(ElementId::Name(format!("column-{section_gid}").into()))
            .w(px(280.))
            .flex_shrink_0()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(_cx.theme().border)
            .child(Label::new(title))
            .children(cards)
            .into_any_element()
    }

    fn render_card(&mut self, task: TaskListItem, cx: &mut Context<Self>) -> AnyElement {
        let gid = task.gid.clone();
        let completed = task.completed;
        let due = task.due_on.clone();
        let assignee = task.assignee_name.clone();

        v_flex()
            .id(ElementId::Name(format!("card-{}", task.gid).into()))
            .w_full()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .child(Label::new(task.name.clone()))
            .children(due.map(|due| Label::new(format!("Due {due}")).into_any_element()))
            .children(assignee.map(|name| Label::new(name).into_any_element()))
            .child(
                Checkbox::new(ElementId::Name(format!("card-check-{}", task.gid).into()))
                    .checked(completed)
                    .on_change(cx.listener(move |this, checked, _, _| {
                        this.send(CoreCommand::ToggleTaskComplete {
                            task_gid: gid.clone(),
                            completed: *checked,
                        });
                    })),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.open_task(task.gid.clone(), window, cx)
                }),
            )
            .into_any_element()
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            return div()
                .size_full()
                .items_center()
                .justify_center()
                .child(Label::new("No tasks cached yet"))
                .into_any_element();
        }

        let row_sizes = self.row_sizes.clone();
        div()
            .flex_1()
            .size_full()
            .overflow_hidden()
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

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(Label::new(self.container_title()))
                    .child(
                        Button::new("refresh")
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(CoreCommand::RefreshView {
                                    view_id: this.view_id,
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("open-palette").label("Search").on_click(
                            cx.listener(|this, _, window, cx| this.open_palette(window, cx)),
                        ),
                    )
                    .child(Button::new("view-list").label("List").on_click(
                        cx.listener(|this, _, _, cx| this.switch_view(ViewMode::List, cx)),
                    ))
                    .child(Button::new("view-board").label("Board").on_click(
                        cx.listener(|this, _, _, cx| this.switch_view(ViewMode::Board, cx)),
                    )),
            )
            .child(match self.view_mode {
                ViewMode::List => self.render_list(cx),
                ViewMode::Board => self.render_board(cx),
            })
            .into_any_element()
    }

    /// Bottom strip: sync state plus the last actionable failure.
    ///
    /// Informational toasts already surface as notifications, so only warnings
    /// and errors linger here, and a successful refresh clears them.
    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let sync = if self.syncing {
            "Syncing..."
        } else {
            "Up to date"
        };
        let mut row = h_flex()
            .p_2()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(Label::new(sync));
        if let Some((level, message)) = &self.status
            && matches!(level, ToastLevel::Warning | ToastLevel::Error)
        {
            row = row.child(Label::new(message.clone()));
        }
        row.into_any_element()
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

        if !self.authenticated {
            return self.render_auth_gate(cx);
        }

        let sidebar = self.render_sidebar(cx);
        let body = if self.palette_open {
            self.render_palette(cx)
        } else {
            self.render_main(cx)
        };
        let drawer = self.render_drawer(window, cx);
        let footer = self.render_footer(cx);

        let border = cx.theme().border;
        // The panes form a row; the footer is a sibling *below* them, not a
        // fourth column.
        let main = h_flex()
            .flex_1()
            .child(
                div()
                    .w(px(260.0))
                    .h_full()
                    .border_r_1()
                    .border_color(border)
                    .child(sidebar),
            )
            .child(div().flex_1().h_full().child(body))
            .children(drawer);

        let mut root = v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(main)
            .child(footer);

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

/// Resident set size of this process in MiB, when the platform reports it.
fn current_rss_mib() -> Option<f64> {
    let pid = sysinfo::get_current_pid().ok()?;
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]));
    let process = system.process(pid)?;
    Some(process.memory() as f64 / (1024.0 * 1024.0))
}
