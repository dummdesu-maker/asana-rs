//! The command/event seam between the GPUI shell and the core engine.
//!
//! Everything the UI can observe crosses this module. Types are deliberately
//! plain data: no database handles, no client references.

use crate::auth::SecretString;

/// Monotonic selection generation, bumped on every container/workspace change.
pub type ViewId = u64;

/// How a due date should be updated.
///
/// Asana treats `due_on` and `due_at` as mutually exclusive: setting one
/// clears the other, so the wire format never carries both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueUpdate {
    /// Calendar date, `YYYY-MM-DD`.
    Date(String),
    /// UTC timestamp, RFC 3339.
    DateTime(String),
    /// Clear both `due_on` and `due_at`.
    Clear,
}

/// Center-pane presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    /// Sections as collapsible groups.
    #[default]
    List,
    /// Sections as columns.
    Board,
}

/// Severity of a user-facing toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// A workspace row for the sidebar selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub gid: String,
    pub name: String,
    pub is_organization: bool,
}

/// A user row (assignees, comment authors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub gid: String,
    pub name: String,
    pub email: Option<String>,
}

/// A project row for the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub gid: String,
    pub name: String,
    pub color: Option<String>,
    pub archived: bool,
}

/// A section row inside the current container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionSummary {
    pub gid: String,
    pub name: String,
    pub position: i64,
}

/// One signed-in account the user can switch back to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountSummary {
    pub gid: String,
    pub name: String,
    pub email: Option<String>,
}

/// One project the open task belongs to, with the sections to move it between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSections {
    pub project_gid: String,
    pub project_name: String,
    pub current_section_gid: Option<String>,
    pub sections: Vec<SectionSummary>,
}

/// Minimal project reference carried on task detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub gid: String,
    pub name: String,
}

/// One custom-field value rendered as a chip: "Priority: High" in magenta.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldValue {
    /// The custom field's gid, which is what an edit targets.
    #[serde(default)]
    pub gid: String,
    pub name: String,
    pub value: String,
    /// Asana's colour name for the value, for example yellow or green.
    pub color: Option<String>,
}

/// One row of the center list or board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskListItem {
    pub gid: String,
    pub name: String,
    pub completed: bool,
    pub due_on: Option<String>,
    pub due_at: Option<String>,
    /// Computed in core; the UI has no timezone context of its own.
    pub overdue: bool,
    pub assignee_name: Option<String>,
    pub num_subtasks: i64,
    pub section_gid: Option<String>,
    pub position: i64,
    pub modified_at: Option<String>,
    pub sync_pending: bool,
    /// Custom fields with a displayable value, in the order Asana returns them.
    pub fields: Vec<FieldValue>,
}

/// Everything the detail drawer renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDetail {
    pub gid: String,
    pub name: String,
    pub completed: bool,
    pub notes_md: String,
    pub due_on: Option<String>,
    pub due_at: Option<String>,
    pub overdue: bool,
    pub parent_gid: Option<String>,
    pub assignee: Option<UserSummary>,
    pub projects: Vec<ProjectRef>,
    pub section_gid: Option<String>,
    pub modified_at: Option<String>,
    pub sync_pending: bool,
    /// Custom fields with a displayable value, in Asana's order.
    pub fields: Vec<FieldValue>,
}

/// One story/comment in the detail drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoryItem {
    pub gid: String,
    pub created_by_name: Option<String>,
    pub text_md: String,
    pub resource_subtype: String,
    pub created_at: Option<String>,
    pub sync_pending: bool,
}

/// One row of the server-side Inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxItem {
    pub gid: String,
    pub created_at: Option<String>,
    pub is_read: bool,
    /// Who produced the underlying activity, when Asana knows.
    pub actor_name: Option<String>,
    /// The story subtype that produced the notification, for example comment_added.
    pub subtype: Option<String>,
    /// The task or project the notification is about.
    pub subject_gid: Option<String>,
    pub subject_kind: Option<String>,
    pub subject_name: Option<String>,
    /// The story text, when the endpoint fills it in.
    pub story_text: Option<String>,
}

/// One selectable value of an enum custom field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldOption {
    pub gid: String,
    pub name: String,
    pub color: Option<String>,
}

/// A workspace custom field definition: what an editable chip needs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomFieldDefinition {
    pub gid: String,
    pub name: String,
    /// Asana's type name: enum, multi_enum, text, number, date, people.
    pub kind: Option<String>,
    pub options: Vec<FieldOption>,
    /// Projects whose settings declared this field; empty means every project.
    #[serde(default)]
    pub projects: Vec<String>,
}

/// Entry of the command-palette search index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTaskEntry {
    pub gid: String,
    pub name: String,
    pub project_name: Option<String>,
    pub completed: bool,
}

/// Commands sent from the UI thread into the core.
#[derive(Debug, Clone)]
pub enum CoreCommand {
    /// Load the cache, emit `SnapshotLoaded`, then verify auth.
    Init,
    /// Persist a new PAT and re-run the workspace bootstrap.
    SavePat(SecretString),
    SelectWorkspace {
        workspace_gid: String,
    },
    SelectProject {
        view_id: ViewId,
        project_gid: String,
    },
    SelectMyTasks {
        view_id: ViewId,
        workspace_gid: String,
    },
    /// `requested_gid` is echoed back so a stale response can be dropped.
    SelectTask {
        requested_gid: String,
        task_gid: String,
    },
    RefreshView {
        view_id: ViewId,
    },
    SetWindowFocused(bool),
    ToggleTaskComplete {
        task_gid: String,
        completed: bool,
    },
    CreateTask {
        container_gid: Option<String>,
        section_gid: Option<String>,
        parent_gid: Option<String>,
        name: String,
        notes: Option<String>,
        due: Option<DueUpdate>,
        assignee_gid: Option<String>,
    },
    UpdateTask {
        task_gid: String,
        name: Option<String>,
        notes: Option<String>,
        due: Option<DueUpdate>,
        /// `None` leaves the assignee alone; `Some(None)` unassigns.
        assignee_gid: Option<Option<String>>,
    },
    MoveTaskToSection {
        container_gid: String,
        task_gid: String,
        target_section_gid: String,
    },
    AddComment {
        task_gid: String,
        text: String,
    },
    /// Re-fetch the server-side Inbox for the active workspace.
    RefreshInbox,
    /// Mark the given notifications read.
    MarkNotificationsRead {
        gids: Vec<String>,
    },
    /// Mark every unread notification in the active workspace read.
    MarkAllNotificationsRead,
    /// Mark the given notifications unread again.
    MarkNotificationsUnread {
        gids: Vec<String>,
    },
    /// Drops the cached data and re-fetches everything from Asana.
    ClearCache,
    /// Switch to a saved account.
    SwitchAccount {
        gid: String,
    },
    /// Sign the current account out, keeping its saved token for switching.
    SignOut,
    /// Show the sign-in screen to add another account.
    AddAccount,
    /// Set a custom field. One value for enum, text, number and date fields;
    /// one or more option gids for a multi-select field.
    SetCustomField {
        task_gid: String,
        field_gid: String,
        values: Vec<String>,
    },
    SaveViewMode(ViewMode),
    Shutdown,
}

impl CoreCommand {
    /// Stable label for debug logs. Not part of the wire protocol.
    #[must_use]
    #[inline]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::SavePat(_) => "save_pat",
            Self::SelectWorkspace { .. } => "select_workspace",
            Self::SelectProject { .. } => "select_project",
            Self::SelectMyTasks { .. } => "select_my_tasks",
            Self::SelectTask { .. } => "select_task",
            Self::RefreshView { .. } => "refresh_view",
            Self::SetWindowFocused(_) => "set_window_focused",
            Self::ToggleTaskComplete { .. } => "toggle_task_complete",
            Self::CreateTask { .. } => "create_task",
            Self::UpdateTask { .. } => "update_task",
            Self::MoveTaskToSection { .. } => "move_task_to_section",
            Self::AddComment { .. } => "add_comment",
            Self::RefreshInbox => "refresh_inbox",
            Self::MarkNotificationsRead { .. } => "mark_notifications_read",
            Self::MarkAllNotificationsRead => "mark_all_notifications_read",
            Self::MarkNotificationsUnread { .. } => "mark_notifications_unread",
            Self::ClearCache => "clear_cache",
            Self::SwitchAccount { .. } => "switch_account",
            Self::SignOut => "sign_out",
            Self::AddAccount => "add_account",
            Self::SetCustomField { .. } => "set_custom_field",
            Self::SaveViewMode(_) => "save_view_mode",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Events emitted from the core towards the UI.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    /// No usable PAT; the UI shows the auth gate.
    AuthRequired {
        reason: Option<String>,
    },
    AuthSucceeded {
        me: UserSummary,
    },
    /// Initial cache load, emitted before any network activity.
    SnapshotLoaded {
        workspaces: Vec<WorkspaceSummary>,
        active_workspace_gid: Option<String>,
        projects: Vec<ProjectSummary>,
        users: Vec<UserSummary>,
        active_container_gid: Option<String>,
        view_id: ViewId,
        sections: Vec<SectionSummary>,
        tasks: Vec<TaskListItem>,
        searchable_tasks: Vec<SearchTaskEntry>,
        view_mode: ViewMode,
    },
    WorkspaceDataUpdated {
        workspace_gid: String,
        projects: Vec<ProjectSummary>,
        users: Vec<UserSummary>,
    },
    ViewTasksLoaded {
        view_id: ViewId,
        container_gid: String,
        sections: Vec<SectionSummary>,
        tasks: Vec<TaskListItem>,
        from_cache: bool,
    },
    TaskDetailLoaded {
        requested_gid: String,
        task: TaskDetail,
        subtasks: Vec<TaskListItem>,
        stories: Vec<StoryItem>,
    },
    TaskUpdated {
        task: TaskListItem,
        detail: Option<TaskDetail>,
    },
    TaskCreated {
        container_gid: Option<String>,
        temp_gid: Option<String>,
        task: TaskListItem,
    },
    /// A temporary primary key was replaced by the server gid.
    TempIdReplaced {
        temp_gid: String,
        gid: String,
    },
    TaskDeleted {
        task_gid: String,
    },
    StoryAdded {
        task_gid: String,
        temp_gid: Option<String>,
        story: StoryItem,
    },
    /// The saved accounts, and which one is current.
    AccountsChanged {
        accounts: Vec<AccountSummary>,
        current: Option<String>,
    },
    /// Sections of every project the open task belongs to.
    ProjectSectionsLoaded {
        task_gid: String,
        projects: Vec<ProjectSections>,
    },
    /// The workspace's custom fields and the options each one allows.
    CustomFieldsLoaded {
        fields: Vec<CustomFieldDefinition>,
    },
    /// The server-side Inbox for the active workspace, newest first.
    ///
    /// error is the last load failure, kept beside the cached rows so the pane can
    /// say why it may be empty instead of showing "all caught up".
    InboxLoaded {
        items: Vec<InboxItem>,
        unread: usize,
        error: Option<String>,
    },
    SyncStateChanged {
        syncing: bool,
        last_synced_at: Option<i64>,
        progress: Option<(u32, u32)>,
    },
    Toast {
        level: ToastLevel,
        message: String,
    },
}

impl CoreEvent {
    /// Stable label for debug logs. Not part of the wire protocol.
    #[must_use]
    #[inline]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AuthRequired { .. } => "auth_required",
            Self::AuthSucceeded { .. } => "auth_succeeded",
            Self::SnapshotLoaded { .. } => "snapshot_loaded",
            Self::WorkspaceDataUpdated { .. } => "workspace_data_updated",
            Self::ViewTasksLoaded { .. } => "view_tasks_loaded",
            Self::TaskDetailLoaded { .. } => "task_detail_loaded",
            Self::TaskUpdated { .. } => "task_updated",
            Self::TaskCreated { .. } => "task_created",
            Self::TempIdReplaced { .. } => "temp_id_replaced",
            Self::TaskDeleted { .. } => "task_deleted",
            Self::StoryAdded { .. } => "story_added",
            Self::AccountsChanged { .. } => "accounts_changed",
            Self::ProjectSectionsLoaded { .. } => "project_sections_loaded",
            Self::CustomFieldsLoaded { .. } => "custom_fields_loaded",
            Self::InboxLoaded { .. } => "inbox_loaded",
            Self::SyncStateChanged { .. } => "sync_state_changed",
            Self::Toast { .. } => "toast",
        }
    }
}
