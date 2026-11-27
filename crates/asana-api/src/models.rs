//! Asana resource models used by the Milestone 1 endpoints.

use serde::{Deserialize, Serialize};

/// The `next_page` object of a paginated response.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NextPage {
    #[serde(default)]
    pub offset: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub uri: Option<String>,
}

/// Response envelope for single resources and lists.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DataEnvelope<T> {
    pub data: T,
    #[serde(default)]
    pub next_page: Option<NextPage>,
}

/// Asana user.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct User {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

/// Asana workspace.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Workspace {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub is_organization: bool,
}

/// Asana project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Project {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub modified_at: Option<String>,
}

/// Asana section.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Section {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// A task's membership in a project, and the section it sits in there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Membership {
    #[serde(default)]
    pub project: Option<Project>,
    #[serde(default)]
    pub section: Option<Section>,
}

/// One value of an enum (or multi-enum) custom field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EnumOption {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

/// A custom field value as it appears on a task.
///
/// The gid is the custom field's own gid, so the metadata is reachable from it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CustomField {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_value: Option<String>,
    /// The type: text, enum, multi_enum, number, date, people, reference.
    #[serde(default, rename = "type")]
    pub field_type: Option<String>,
    #[serde(default)]
    pub resource_subtype: Option<String>,
    #[serde(default)]
    pub enum_value: Option<EnumOption>,
    #[serde(default)]
    pub multi_enum_values: Vec<EnumOption>,
}

/// A workspace custom field and the options its enum values can take.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CustomFieldDefinition {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "type")]
    pub field_type: Option<String>,
    #[serde(default)]
    pub enum_options: Vec<EnumOption>,
}

/// One custom field enabled on a project, with the field itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CustomFieldSetting {
    #[serde(default)]
    pub custom_field: Option<CustomFieldDefinition>,
}

/// Asana task.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Task {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub html_notes: Option<String>,
    #[serde(default)]
    pub due_on: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub assignee: Option<User>,
    #[serde(default)]
    pub memberships: Vec<Membership>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub parent: Option<Box<Task>>,
    #[serde(default)]
    pub num_subtasks: u32,
    #[serde(default)]
    pub modified_at: Option<String>,
    /// Priority, Status and any other custom field applied to the task.
    #[serde(default)]
    pub custom_fields: Vec<CustomField>,
}

/// The authenticated user's task list for a workspace ("My Tasks").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct UserTaskList {
    pub gid: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// A story (comment or system message) on a task.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Story {
    pub gid: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub html_text: Option<String>,
    #[serde(default)]
    pub resource_subtype: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub created_by: Option<User>,
}

/// Reference to the resource that triggered an event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EventResource {
    #[serde(default)]
    pub gid: Option<String>,
    #[serde(default)]
    pub resource_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// One element of an `/events` page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Event {
    #[serde(default)]
    pub gid: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub resource: Option<EventResource>,
    #[serde(default)]
    pub parent: Option<EventResource>,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub change: Option<serde_json::Value>,
}

impl Event {
    /// The gid of the task this event concerns, when it concerns a task.
    pub fn task_gid(&self) -> Option<&str> {
        let resource = self.resource.as_ref()?;
        if resource.resource_type.as_deref() == Some("task") {
            resource.gid.as_deref()
        } else {
            None
        }
    }

    /// The event action: `changed`, `added`, `removed`, `deleted` or `undeleted`.
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }
}

/// A reference to another Asana resource, by gid, type and name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NamedResource {
    pub gid: String,
    #[serde(default)]
    pub resource_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// The story that produced a notification, when the activity is exposed through
/// the Stories API. The text arrives only when Asana fills it in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct StoryRef {
    pub gid: String,
    #[serde(default)]
    pub resource_type: Option<String>,
    #[serde(default)]
    pub resource_subtype: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

/// One notification from the authenticated user's Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Notification {
    pub gid: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub is_read: bool,
    /// The stable public subtype of the story that produced the notification,
    /// for example comment_added.
    #[serde(default)]
    pub story_resource_subtype: Option<String>,
    #[serde(default)]
    pub created_by: Option<NamedResource>,
    /// The task, project or portfolio the notification is about.
    #[serde(default)]
    pub work_objects: Vec<NamedResource>,
    #[serde(default)]
    pub story: Option<StoryRef>,
}

/// GIDs a mark-read or mark-unread call could not update.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MarkNotificationsResult {
    #[serde(default)]
    pub failed_gids: Vec<String>,
}
