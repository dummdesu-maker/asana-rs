//! The three-pane workspace shell: auth gate, sidebar and task list.
//!
//! The shell owns no domain logic. It sends [`asana_core::CoreCommand`]s and
//! renders whatever [`asana_core::CoreEvent`]s arrive, filtering stale
//! selections by `view_id`.

use asana_core::{
    CoreCommand, CoreEvent, CoreHandle, ProjectSummary, SectionSummary, TaskListItem, ToastLevel,
    ViewMode, WorkspaceSummary,
};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    label::Label,
    scroll::ScrollableElement as _,
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    v_flex,
};
use gpui_kit::*;

/// Root view of the application.
pub struct AppShell {
    core: CoreHandle,
    pat_input: Entity<InputState>,
    pat_error: Option<String>,
    authenticated: bool,
    connecting: bool,
    workspaces: Vec<WorkspaceSummary>,
    active_workspace: Option<String>,
    projects: Vec<ProjectSummary>,
    sections: Vec<SectionSummary>,
    tasks: Vec<TaskListItem>,
    active_container: Option<String>,
    view_mode: ViewMode,
    syncing: bool,
    status: Option<(ToastLevel, String)>,
    view_id: u64,
    _pump: Task<()>,
}

impl AppShell {
    /// Builds the shell, starts the event pump and asks the core to load.
    pub fn new(core: CoreHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pat_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Paste your Asana PAT"));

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
            active_workspace: None,
            projects: Vec::new(),
            sections: Vec::new(),
            tasks: Vec::new(),
            active_container: None,
            view_mode: ViewMode::List,
            syncing: false,
            status: None,
            view_id: 0,
            _pump: pump,
        }
    }

    fn send(&self, command: CoreCommand) {
        let _ = self.core.commands.send(command);
    }

    fn apply(&mut self, event: CoreEvent, _cx: &mut Context<Self>) {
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
                users: _,
                active_container_gid,
                view_id,
                sections,
                tasks,
                searchable_tasks: _,
                view_mode,
            } => {
                self.workspaces = workspaces;
                self.active_workspace = active_workspace_gid;
                self.projects = projects;
                self.active_container = active_container_gid;
                self.view_id = view_id;
                self.sections = sections;
                self.tasks = tasks;
                self.view_mode = view_mode;
            }
            CoreEvent::WorkspaceDataUpdated {
                workspace_gid: _,
                projects,
                users: _,
            } => {
                self.projects = projects;
            }
            CoreEvent::ViewTasksLoaded {
                view_id,
                sections,
                tasks,
                from_cache,
                ..
            } => {
                if view_id < self.view_id {
                    return;
                }
                self.view_id = view_id;
                self.sections = sections;
                self.tasks = tasks;
                if !from_cache {
                    self.syncing = false;
                }
            }
            CoreEvent::TaskUpdated { task, detail: _ } => {
                self.replace_task(task);
            }
            CoreEvent::TaskCreated { task, .. } => {
                self.tasks.push(task);
            }
            CoreEvent::TempIdReplaced { temp_gid, gid } => {
                self.replace_gid(&temp_gid, &gid);
            }
            CoreEvent::TaskDeleted { task_gid } => {
                self.tasks.retain(|task| task.gid != task_gid);
            }
            CoreEvent::TaskDetailLoaded { .. } | CoreEvent::StoryAdded { .. } => {}
            CoreEvent::SyncStateChanged { syncing, .. } => {
                self.syncing = syncing;
            }
            CoreEvent::Toast { level, message } => {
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
    }

    fn replace_gid(&mut self, temp_gid: &str, gid: &str) {
        for task in &mut self.tasks {
            if task.gid == temp_gid {
                task.gid = gid.to_string();
            }
        }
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
        if let Some(project) = self
            .projects
            .iter()
            .find(|project| &project.gid == container)
        {
            return project.name.clone();
        }
        "My Tasks".to_string()
    }

    fn render_auth_gate(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = Sidebar::<SidebarGroup<SidebarMenu>>::new("sidebar")
            .header(SidebarHeader::new().child(Label::new("asana-rs")))
            .child(
                SidebarGroup::<SidebarMenu>::new("Workspace").child(
                    SidebarMenu::new().child(SidebarMenuItem::new(
                        self.workspaces
                            .iter()
                            .find(|workspace| {
                                Some(&workspace.gid) == self.active_workspace.as_ref()
                            })
                            .map(|workspace| workspace.name.clone())
                            .unwrap_or_else(|| "No workspace".to_string()),
                    )),
                ),
            )
            .child(
                SidebarGroup::<SidebarMenu>::new("Navigate").child(
                    SidebarMenu::new().child(
                        SidebarMenuItem::new("My Tasks")
                            .on_click(cx.listener(|this, _, _, cx| this.select_my_tasks(cx))),
                    ),
                ),
            );

        let projects: Vec<_> = self
            .projects
            .iter()
            .map(|project| {
                let gid = project.gid.clone();
                SidebarMenuItem::new(project.name.clone()).on_click(
                    cx.listener(move |this, _, _, cx| this.select_project(gid.clone(), cx)),
                )
            })
            .collect();

        sidebar = sidebar.child(
            SidebarGroup::<SidebarMenu>::new("Projects")
                .child(SidebarMenu::new().children(projects)),
        );

        sidebar.footer(SidebarFooter::new().child(Label::new(if self.syncing {
            "Syncing..."
        } else {
            "Up to date"
        })))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows: Vec<AnyElement> = Vec::new();

        for section in &self.sections {
            rows.push(
                div()
                    .id(ElementId::Name(format!("section-{}", section.gid).into()))
                    .pt_2()
                    .child(Label::new(section.name.clone()))
                    .into_any_element(),
            );

            for task in self
                .tasks
                .iter()
                .filter(|task| task.section_gid.as_deref() == Some(section.gid.as_str()))
            {
                let gid = task.gid.clone();
                let completed = task.completed;
                rows.push(
                    self.render_task_row(task, gid, completed, cx)
                        .into_any_element(),
                );
            }
        }

        let unsectioned: Vec<&TaskListItem> = self
            .tasks
            .iter()
            .filter(|task| task.section_gid.is_none())
            .collect();
        for task in unsectioned {
            let gid = task.gid.clone();
            let completed = task.completed;
            rows.push(
                self.render_task_row(task, gid, completed, cx)
                    .into_any_element(),
            );
        }

        v_flex().size_full().gap_1().p_4().children(rows)
    }

    fn render_task_row(
        &self,
        task: &TaskListItem,
        gid: String,
        completed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .id(ElementId::Name(format!("task-{}", task.gid).into()))
            .gap_2()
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
    }

    fn render_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .items_center()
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
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .child(self.render_list(cx)),
            )
    }

    fn render_status(&self) -> impl IntoElement {
        match &self.status {
            Some((level, message)) => h_flex()
                .p_2()
                .child(Label::new(format!("{level:?}: {message}")))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.authenticated {
            return self.render_auth_gate(cx).into_any_element();
        }

        div()
            .size_full()
            .flex()
            .child(div().w(px(260.0)).h_full().child(self.render_sidebar(cx)))
            .child(div().flex_1().h_full().child(self.render_main(cx)))
            .child(self.render_status())
            .into_any_element()
    }
}
