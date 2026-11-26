//! Ergonomic, typed client for the Asana REST API.
//!
//! Milestone 1 scope (SPEC4 section 3): authenticated transport, the
//! `{"data": ...}` / `next_page` envelopes, `offset` pagination, `opt_fields`
//! presets, rate limiting with method-aware retries, the /events sync-token
//! contract and cross-project section moves.

#![forbid(unsafe_code)]

pub mod client;
pub mod error;
pub mod models;

pub use client::{AsanaClient, ContainerKind, DueField, EventsPage, NewTask, TaskPatch};
pub use error::{ApiError, AsanaErrorDetail, SyncError};
pub use models::{
    CustomField, CustomFieldDefinition, CustomFieldSetting, EnumOption, Event, EventResource,
    MarkNotificationsResult, Membership, NamedResource, NextPage, Notification, Project, Section,
    Story, StoryRef, Task, User, UserTaskList, Workspace,
};

/// Base URL of the Asana API.
pub const BASE_URL: &str = "https://app.asana.com/api/1.0";

/// `opt_fields` preset for list rows.
pub const TASK_LIST_FIELDS: &str = "gid,name,completed,due_on,due_at,assignee.gid,assignee.name,memberships.project.gid,memberships.section.gid,memberships.section.name,num_subtasks,modified_at,custom_fields.gid,custom_fields.name,custom_fields.type,custom_fields.display_value,custom_fields.enum_value.gid,custom_fields.enum_value.name,custom_fields.enum_value.color,custom_fields.multi_enum_values.gid,custom_fields.multi_enum_values.name,custom_fields.multi_enum_values.color";

/// `opt_fields` preset for the task detail drawer.
pub const TASK_DETAIL_FIELDS: &str = "gid,name,completed,notes,html_notes,due_on,due_at,assignee.gid,assignee.name,projects.gid,projects.name,memberships.project.gid,memberships.section.gid,memberships.section.name,parent.gid,parent.name,num_subtasks,modified_at,custom_fields.gid,custom_fields.name,custom_fields.type,custom_fields.display_value,custom_fields.enum_value.gid,custom_fields.enum_value.name,custom_fields.enum_value.color,custom_fields.multi_enum_values.gid,custom_fields.multi_enum_values.name,custom_fields.multi_enum_values.color";
