//! SQLite cache: schema, migrations and queries (SPEC4 section 4.1).
//!
//! One connection, one owner thread. Callers pass in the typed API models and
//! get back protocol payloads; nothing here knows about HTTP.

use std::path::Path;

use asana_api::{Notification, Project, Section, Story, Task, User, Workspace};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

use crate::protocol::{
    FieldValue, InboxItem, ProjectRef, ProjectSummary, SearchTaskEntry, SectionSummary, StoryItem,
    TaskDetail, TaskListItem, UserSummary, WorkspaceSummary,
};
use crate::timeutil::is_overdue_at;

/// Current schema version written into `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 5;

/// The plain-text and HTML notes stored for a task.
pub type StoredNotes = (Option<String>, Option<String>);

/// Failures of the local cache.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not serialize a payload for the cache: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("unsupported schema version {found} (this build understands {expected})")]
    UnsupportedSchema { found: i64, expected: i64 },
    #[error("could not prepare the cache directory: {0}")]
    Io(#[from] std::io::Error),
}

/// Handle to the cache database.
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Opens (and migrates) the cache at `path`, creating its directory.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// In-memory database, used by tests.
    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Applies the migrations up to [`SCHEMA_VERSION`].
    pub fn migrate(&mut self) -> Result<(), DbError> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(DbError::UnsupportedSchema {
                found: version,
                expected: SCHEMA_VERSION,
            });
        }
        if version < 1 {
            self.conn.execute_batch(
                "BEGIN;
                 CREATE TABLE app_settings (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 );
                 CREATE TABLE workspaces (
                     gid TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     is_organization INTEGER NOT NULL
                 );
                 CREATE TABLE users (
                     gid TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     email TEXT
                 );
                 CREATE TABLE workspace_users (
                     workspace_gid TEXT NOT NULL,
                     user_gid TEXT NOT NULL,
                     PRIMARY KEY (workspace_gid, user_gid)
                 );
                 CREATE TABLE projects (
                     gid TEXT PRIMARY KEY,
                     workspace_gid TEXT NOT NULL,
                     name TEXT NOT NULL,
                     color TEXT,
                     archived INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE sections (
                     gid TEXT PRIMARY KEY,
                     container_gid TEXT NOT NULL,
                     name TEXT NOT NULL,
                     position INTEGER NOT NULL
                 );
                 CREATE TABLE tasks (
                     gid TEXT PRIMARY KEY,
                     parent_gid TEXT,
                     name TEXT NOT NULL,
                     completed INTEGER NOT NULL,
                     due_on TEXT,
                     due_at TEXT,
                     assignee_gid TEXT,
                     assignee_name TEXT,
                     notes TEXT,
                     html_notes TEXT,
                     notes_md TEXT,
                     num_subtasks INTEGER NOT NULL DEFAULT 0,
                     modified_at TEXT,
                     sync_pending INTEGER NOT NULL DEFAULT 0,
                     raw_json TEXT
                 );
                 CREATE TABLE task_memberships (
                     task_gid TEXT NOT NULL,
                     container_gid TEXT NOT NULL,
                     section_gid TEXT,
                     position INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (task_gid, container_gid)
                 );
                 CREATE TABLE stories (
                     gid TEXT PRIMARY KEY,
                     task_gid TEXT NOT NULL,
                     created_by_name TEXT,
                     text TEXT,
                     html_text TEXT,
                     text_md TEXT,
                     resource_subtype TEXT,
                     created_at TEXT
                 );
                 CREATE TABLE sync_tokens (
                     resource_gid TEXT PRIMARY KEY,
                     token TEXT NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE INDEX idx_projects_workspace ON projects(workspace_gid, archived);
                 CREATE INDEX idx_sections_container_pos ON sections(container_gid, position);
                 CREATE INDEX idx_memberships_container_pos
                     ON task_memberships(container_gid, section_gid, position);
                 CREATE INDEX idx_tasks_parent ON tasks(parent_gid);
                 CREATE INDEX idx_tasks_assignee_completed ON tasks(assignee_gid, completed);
                 CREATE INDEX idx_stories_task_created ON stories(task_gid, created_at);
                 PRAGMA user_version = 1;
                 COMMIT;",
            )?;
        }
        if version < 2 {
            // SPEC4 section 4.1: pending rows are probed on every start.
            self.conn.execute_batch(
                "BEGIN;
                 CREATE INDEX IF NOT EXISTS idx_tasks_sync_pending
                     ON tasks(sync_pending) WHERE sync_pending = 1;
                 PRAGMA user_version = 2;
                 COMMIT;",
            )?;
        }
        if version < 3 {
            // The server-side Inbox, mirroring the Notifications API.
            self.conn.execute_batch(
                "BEGIN;
                 CREATE TABLE IF NOT EXISTS notifications (
                     gid TEXT PRIMARY KEY,
                     workspace_gid TEXT NOT NULL,
                     created_at TEXT,
                     is_read INTEGER NOT NULL DEFAULT 0,
                     actor_name TEXT,
                     subtype TEXT,
                     subject_gid TEXT,
                     subject_kind TEXT,
                     subject_name TEXT,
                     story_text TEXT,
                     raw_json TEXT
                 );
                 CREATE INDEX IF NOT EXISTS idx_notifications_workspace_created
                     ON notifications(workspace_gid, created_at DESC);
                 PRAGMA user_version = 3;
                 COMMIT;",
            )?;
        }
        if version < 4 {
            // The displayable custom fields of a task (Priority, Status, ...),
            // stored as a small JSON array so the list renders chips without
            // re-parsing the whole task payload.
            self.conn.execute_batch(
                "BEGIN;
                 ALTER TABLE tasks ADD COLUMN fields TEXT;
                 PRAGMA user_version = 4;
                 COMMIT;",
            )?;
        }
        if version < 5 {
            // The sidebar orders projects by recency; the cached order has to
            // survive a restart, so keep the timestamps.
            self.conn.execute_batch(
                "BEGIN;
                 ALTER TABLE projects ADD COLUMN modified_at TEXT;
                 PRAGMA user_version = 5;
                 COMMIT;",
            )?;
        }
        Ok(())
    }

    /// Read-only access to the underlying connection (tests and diagnostics).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    // --------------------------------------------------------------- settings

    /// Reads an `app_settings` value.
    pub fn setting(&self, key: &str) -> Result<Option<String>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Writes an `app_settings` value.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- upserts

    /// Upserts the workspaces visible to the token.
    pub fn upsert_workspaces(&self, workspaces: &[Workspace]) -> Result<(), DbError> {
        let mut statement = self.conn.prepare(
            "INSERT INTO workspaces (gid, name, is_organization) VALUES (?1, ?2, ?3)
             ON CONFLICT(gid) DO UPDATE SET
                 name = excluded.name,
                 is_organization = excluded.is_organization",
        )?;
        for workspace in workspaces {
            statement.execute(params![
                workspace.gid,
                workspace.name.clone().unwrap_or_default(),
                workspace.is_organization as i64
            ])?;
        }
        Ok(())
    }

    /// Upserts a user and links it to the workspace it was fetched for.
    pub fn upsert_user(&self, workspace_gid: &str, user: &User) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO users (gid, name, email) VALUES (?1, ?2, ?3)
             ON CONFLICT(gid) DO UPDATE SET
                 name = excluded.name,
                 email = COALESCE(excluded.email, users.email)",
            params![user.gid, user.name.clone().unwrap_or_default(), user.email],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO workspace_users (workspace_gid, user_gid) VALUES (?1, ?2)",
            params![workspace_gid, user.gid],
        )?;
        Ok(())
    }

    /// Upserts the projects of a workspace.
    pub fn upsert_projects(
        &self,
        workspace_gid: &str,
        projects: &[Project],
    ) -> Result<(), DbError> {
        let mut statement = self.conn.prepare(
            "INSERT INTO projects (gid, workspace_gid, name, color, archived, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(gid) DO UPDATE SET
                 name = excluded.name,
                 color = excluded.color,
                 archived = excluded.archived,
                 modified_at = excluded.modified_at",
        )?;
        for project in projects {
            statement.execute(params![
                project.gid,
                workspace_gid,
                project.name.clone().unwrap_or_default(),
                project.color,
                project.archived as i64,
                project.modified_at
            ])?;
        }
        Ok(())
    }

    // --------------------------------------------------------------- reading

    /// All cached workspaces.
    pub fn workspaces(&self) -> Result<Vec<WorkspaceSummary>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, name, is_organization FROM workspaces ORDER BY name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(WorkspaceSummary {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    is_organization: row.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Projects of a workspace.
    pub fn projects(&self, workspace_gid: &str) -> Result<Vec<ProjectSummary>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, name, color, archived FROM projects
             WHERE workspace_gid = ?1 AND archived = 0
             ORDER BY modified_at IS NULL, modified_at DESC, name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map(params![workspace_gid], |row| {
                Ok(ProjectSummary {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    color: row.get(2)?,
                    archived: row.get::<_, i64>(3)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Users linked to a workspace.
    pub fn users(&self, workspace_gid: &str) -> Result<Vec<UserSummary>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT u.gid, u.name, u.email FROM users u
             JOIN workspace_users wu ON wu.user_gid = u.gid
             WHERE wu.workspace_gid = ?1
             ORDER BY u.name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map(params![workspace_gid], |row| {
                Ok(UserSummary {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    email: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // -------------------------------------------------------------- sections

    /// Replaces every section of a container, preserving API order as position.
    pub fn replace_sections(
        &mut self,
        container_gid: &str,
        sections: &[Section],
    ) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "DELETE FROM sections WHERE container_gid = ?1",
            params![container_gid],
        )?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO sections (gid, container_gid, name, position) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (position, section) in sections.iter().enumerate() {
                statement.execute(params![
                    section.gid,
                    container_gid,
                    section.name.clone().unwrap_or_default(),
                    position as i64
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Sections of a container, ordered.
    pub fn sections(&self, container_gid: &str) -> Result<Vec<SectionSummary>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, name, position FROM sections WHERE container_gid = ?1 ORDER BY position",
        )?;
        let rows = statement
            .query_map(params![container_gid], |row| {
                Ok(SectionSummary {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    position: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------------------ tasks

    /// Writes the full task row, including the authoritative payload.
    ///
    /// Takes the connection so a caller can keep the row in its own transaction:
    /// the update paths also rewrite memberships, and half of that pair landing
    /// would leave the list joining a membership to a row that was never written.
    fn write_task_row_on(conn: &Connection, task: &Task) -> Result<(), DbError> {
        let notes_md =
            crate::markdown::notes_to_markdown(task.notes.as_deref(), task.html_notes.as_deref());
        let raw_json = serde_json::to_string(task)?;
        let fields = fields_json(task)?;
        conn.execute(
            "INSERT INTO tasks (gid, parent_gid, name, completed, due_on, due_at, assignee_gid,
                                assignee_name, notes, html_notes, notes_md, num_subtasks,
                                modified_at, sync_pending, raw_json, fields)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?15)
             ON CONFLICT(gid) DO UPDATE SET
                 parent_gid = excluded.parent_gid,
                 name = excluded.name,
                 completed = excluded.completed,
                 due_on = excluded.due_on,
                 due_at = excluded.due_at,
                 assignee_gid = excluded.assignee_gid,
                 assignee_name = excluded.assignee_name,
                 notes = excluded.notes,
                 html_notes = excluded.html_notes,
                 notes_md = excluded.notes_md,
                 num_subtasks = excluded.num_subtasks,
                 modified_at = excluded.modified_at,
                 -- A fetch must not clear a pending write nor overwrite its
                 -- optimistic fields: only settle or fail ends that state.
                 sync_pending = tasks.sync_pending,
                 raw_json = excluded.raw_json,
                 fields = CASE WHEN tasks.sync_pending = 1 THEN tasks.fields ELSE excluded.fields END",
            params![
                task.gid,
                task.parent.as_ref().map(|parent| parent.gid.clone()),
                task.name.clone().unwrap_or_default(),
                task.completed as i64,
                task.due_on,
                task.due_at,
                task.assignee.as_ref().map(|user| user.gid.clone()),
                task.assignee.as_ref().and_then(|user| user.name.clone()),
                task.notes,
                task.html_notes,
                notes_md,
                task.num_subtasks as i64,
                task.modified_at,
                raw_json,
                fields
            ],
        )?;
        Ok(())
    }

    /// Upserts a task and refreshes its project memberships.
    ///
    /// One transaction: the row and its memberships either both land or neither
    /// does, so the list can never join a membership to a missing row.
    pub fn upsert_task(&mut self, task: &Task) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        Self::write_task_row_on(&transaction, task)?;

        for (container_gid, section_gid) in membership_hints(task) {
            let position: i64 = transaction
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM task_memberships
                     WHERE container_gid = ?1",
                    params![container_gid],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            transaction.execute(
                "INSERT INTO task_memberships (task_gid, container_gid, section_gid, position)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(task_gid, container_gid) DO UPDATE SET
                     section_gid = excluded.section_gid",
                params![task.gid, container_gid, section_gid, position],
            )?;
        }

        transaction.commit()?;
        Ok(())
    }

    /// Replaces the tasks of a container from a full paginated refresh.
    pub fn replace_container_tasks(
        &mut self,
        container_gid: &str,
        tasks: &[Task],
    ) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "DELETE FROM task_memberships WHERE container_gid = ?1",
            params![container_gid],
        )?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO task_memberships (task_gid, container_gid, section_gid, position)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(task_gid, container_gid) DO UPDATE SET
                     section_gid = excluded.section_gid,
                     position = excluded.position",
            )?;
            for (position, task) in tasks.iter().enumerate() {
                let section_gid = task
                    .memberships
                    .iter()
                    .find(|membership| {
                        membership
                            .project
                            .as_ref()
                            .map(|project| project.gid == container_gid)
                            .unwrap_or(false)
                    })
                    .and_then(|membership| {
                        membership
                            .section
                            .as_ref()
                            .map(|section| section.gid.clone())
                    });
                statement.execute(params![
                    task.gid,
                    container_gid,
                    section_gid,
                    position as i64
                ])?;
            }
        }
        // The rows join the same transaction as their memberships, so a failure
        // cannot commit a list that points at task rows this refresh never wrote.
        for task in tasks {
            Self::write_task_row_on(&transaction, task)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Marks a cached task as having an in-flight optimistic mutation.
    pub fn set_task_pending(&self, task_gid: &str, pending: bool) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET sync_pending = ?2 WHERE gid = ?1",
            params![task_gid, pending as i64],
        )?;
        Ok(())
    }

    /// Deletes a task and its dependent rows.
    ///
    /// One transaction: a task that lost its stories but kept its memberships
    /// would still render in every container it was homed in.
    pub fn delete_task(&mut self, task_gid: &str) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "DELETE FROM task_memberships WHERE task_gid = ?1",
            params![task_gid],
        )?;
        transaction.execute("DELETE FROM stories WHERE task_gid = ?1", params![task_gid])?;
        transaction.execute("DELETE FROM tasks WHERE gid = ?1", params![task_gid])?;
        transaction.commit()?;
        Ok(())
    }

    /// Removes a single membership row (task removed from one container).
    pub fn delete_membership(&self, task_gid: &str, container_gid: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM task_memberships WHERE task_gid = ?1 AND container_gid = ?2",
            params![task_gid, container_gid],
        )?;
        Ok(())
    }

    /// Rows for the center pane, ordered by section then membership position.
    pub fn task_list(&self, container_gid: &str) -> Result<Vec<TaskListItem>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT t.gid, t.name, t.completed, t.due_on, t.due_at, t.assignee_name,
                    t.num_subtasks, m.section_gid, m.position, t.modified_at, t.sync_pending,
                    t.fields
             FROM task_memberships m
             JOIN tasks t ON t.gid = m.task_gid
             WHERE m.container_gid = ?1
             ORDER BY (SELECT s.position FROM sections s WHERE s.gid = m.section_gid),
                      m.position,
                      t.name COLLATE NOCASE",
        )?;
        let now = Utc::now();
        let today = chrono::Local::now().date_naive();
        let rows = statement
            .query_map(params![container_gid], |row| {
                let completed: i64 = row.get(2)?;
                let due_on: Option<String> = row.get(3)?;
                let due_at: Option<String> = row.get(4)?;
                Ok(TaskListItem {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    completed: completed != 0,
                    overdue: is_overdue_at(
                        completed != 0,
                        due_on.as_deref(),
                        due_at.as_deref(),
                        now,
                        today,
                    ),
                    due_on,
                    due_at,
                    assignee_name: row.get(5)?,
                    num_subtasks: row.get(6)?,
                    section_gid: row.get(7)?,
                    position: row.get(8)?,
                    modified_at: row.get(9)?,
                    sync_pending: row.get::<_, i64>(10)? != 0,
                    fields: fields_column(row, 11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Subtasks of a task.
    pub fn subtasks(&self, parent_gid: &str) -> Result<Vec<TaskListItem>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, name, completed, due_on, due_at, assignee_name, num_subtasks, NULL,
                    0, modified_at, sync_pending, fields
             FROM tasks WHERE parent_gid = ?1 ORDER BY name COLLATE NOCASE",
        )?;
        let now = Utc::now();
        let today = chrono::Local::now().date_naive();
        let rows = statement
            .query_map(params![parent_gid], |row| {
                let completed: i64 = row.get(2)?;
                let due_on: Option<String> = row.get(3)?;
                let due_at: Option<String> = row.get(4)?;
                Ok(TaskListItem {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    completed: completed != 0,
                    overdue: is_overdue_at(
                        completed != 0,
                        due_on.as_deref(),
                        due_at.as_deref(),
                        now,
                        today,
                    ),
                    due_on,
                    due_at,
                    assignee_name: row.get(5)?,
                    num_subtasks: row.get(6)?,
                    section_gid: None,
                    position: 0,
                    modified_at: row.get(9)?,
                    sync_pending: row.get::<_, i64>(10)? != 0,
                    fields: fields_column(row, 11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The detail drawer payload, optionally resolved against a container.
    pub fn task_detail(
        &self,
        task_gid: &str,
        container_hint: Option<&str>,
    ) -> Result<Option<TaskDetail>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, name, completed, COALESCE(notes_md, ''), due_on, due_at, parent_gid,
                    notes, html_notes, modified_at, sync_pending, fields
             FROM tasks WHERE gid = ?1",
        )?;
        let row = statement
            .query_row(params![task_gid], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, i64>(10)?,
                    fields_column(row, 11)?,
                ))
            })
            .optional()?;

        let Some((
            gid,
            name,
            completed,
            notes_md,
            due_on,
            due_at,
            parent_gid,
            notes,
            html_notes,
            modified_at,
            sync_pending,
            fields,
        )) = row
        else {
            return Ok(None);
        };

        let assignee = self
            .conn
            .query_row(
                "SELECT u.gid, u.name, u.email FROM users u
                 JOIN tasks t ON t.assignee_gid = u.gid WHERE t.gid = ?1",
                params![task_gid],
                |row| {
                    Ok(UserSummary {
                        gid: row.get(0)?,
                        name: row.get(1)?,
                        email: row.get(2)?,
                    })
                },
            )
            .optional()?;

        let mut project_statement = self.conn.prepare(
            "SELECT p.gid, p.name FROM projects p
             JOIN task_memberships m ON m.container_gid = p.gid
             WHERE m.task_gid = ?1 ORDER BY p.name COLLATE NOCASE",
        )?;
        let projects = project_statement
            .query_map(params![task_gid], |row| {
                Ok(ProjectRef {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let section_gid = match container_hint {
            Some(container) => self
                .conn
                .query_row(
                    "SELECT section_gid FROM task_memberships
                     WHERE task_gid = ?1 AND container_gid = ?2",
                    params![task_gid, container],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten(),
            None => None,
        };

        let markdown = if notes_md.is_empty() {
            crate::markdown::notes_to_markdown(notes.as_deref(), html_notes.as_deref())
        } else {
            notes_md
        };

        Ok(Some(TaskDetail {
            gid,
            name,
            completed: completed != 0,
            notes_md: markdown,
            overdue: is_overdue_at(
                completed != 0,
                due_on.as_deref(),
                due_at.as_deref(),
                Utc::now(),
                chrono::Local::now().date_naive(),
            ),
            due_on,
            due_at,
            parent_gid,
            assignee,
            projects,
            section_gid,
            modified_at,
            sync_pending: sync_pending != 0,
            fields,
        }))
    }

    /// The plain-text and HTML notes stored for a task, used by the
    /// optimistic layer to snapshot everything a notes edit can overwrite.
    pub fn task_notes(&self, task_gid: &str) -> Result<Option<StoredNotes>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT notes, html_notes FROM tasks WHERE gid = ?1",
                params![task_gid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// The workspace a cached project belongs to.
    pub fn project_workspace(&self, project_gid: &str) -> Result<Option<String>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT workspace_gid FROM projects WHERE gid = ?1",
                params![project_gid],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Writes the notes of a task from the optimistic layer.
    pub fn set_task_notes(
        &self,
        task_gid: &str,
        notes: Option<&str>,
        html_notes: Option<&str>,
    ) -> Result<(), DbError> {
        let notes_md = crate::markdown::notes_to_markdown(notes, html_notes);
        self.conn.execute(
            "UPDATE tasks SET notes = COALESCE(?2, notes), notes_md = ?3 WHERE gid = ?1",
            params![task_gid, notes, notes_md],
        )?;
        Ok(())
    }

    /// Reads a single task list row, resolved against a container.
    ///
    /// A task can be multi-homed, so `section_gid` only has one correct answer
    /// per container: pass the container whose list will render the row. Without
    /// a hint the row carries no section, which keeps the value honest instead
    /// of guessing.
    pub fn task_item(
        &self,
        task_gid: &str,
        container_hint: Option<&str>,
    ) -> Result<Option<TaskListItem>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT t.gid, t.name, t.completed, t.due_on, t.due_at, t.assignee_name,
                    t.num_subtasks, m.section_gid, COALESCE(m.position, 0), t.modified_at,
                    t.sync_pending, t.fields
             FROM tasks t
             LEFT JOIN task_memberships m
                 ON m.task_gid = t.gid AND m.container_gid = ?2
             WHERE t.gid = ?1",
        )?;
        let now = Utc::now();
        let today = chrono::Local::now().date_naive();
        let row = statement
            .query_row(params![task_gid, container_hint], |row| {
                let completed: i64 = row.get(2)?;
                let due_on: Option<String> = row.get(3)?;
                let due_at: Option<String> = row.get(4)?;
                Ok(TaskListItem {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    completed: completed != 0,
                    overdue: is_overdue_at(
                        completed != 0,
                        due_on.as_deref(),
                        due_at.as_deref(),
                        now,
                        today,
                    ),
                    due_on,
                    due_at,
                    assignee_name: row.get(5)?,
                    num_subtasks: row.get(6)?,
                    section_gid: row.get(7)?,
                    position: row.get(8)?,
                    modified_at: row.get(9)?,
                    sync_pending: row.get::<_, i64>(10)? != 0,
                    fields: fields_column(row, 11)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    /// Cached search index entries for a workspace.
    pub fn search_entries(&self, workspace_gid: &str) -> Result<Vec<SearchTaskEntry>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT t.gid, t.name, t.completed,
                    (SELECT p.name FROM task_memberships m2
                     JOIN projects p ON p.gid = m2.container_gid
                     WHERE m2.task_gid = t.gid LIMIT 1)
             FROM tasks t
             WHERE EXISTS (
                 SELECT 1 FROM task_memberships m
                 JOIN projects p ON p.gid = m.container_gid
                 WHERE m.task_gid = t.gid AND p.workspace_gid = ?1
             )
             ORDER BY t.modified_at DESC",
        )?;
        let rows = statement
            .query_map(params![workspace_gid], |row| {
                Ok(SearchTaskEntry {
                    gid: row.get(0)?,
                    name: row.get(1)?,
                    project_name: row.get(3)?,
                    completed: row.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ----------------------------------------------------------------- stories

    /// Upserts a story.
    pub fn upsert_story(&self, story: &Story, task_gid: &str) -> Result<(), DbError> {
        let text_md =
            crate::markdown::notes_to_markdown(story.text.as_deref(), story.html_text.as_deref());
        self.conn.execute(
            "INSERT INTO stories (gid, task_gid, created_by_name, text, html_text, text_md,
                                  resource_subtype, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(gid) DO UPDATE SET
                 text_md = excluded.text_md,
                 html_text = excluded.html_text,
                 text = excluded.text",
            params![
                story.gid,
                task_gid,
                story.created_by.as_ref().and_then(|user| user.name.clone()),
                story.text,
                story.html_text,
                text_md,
                story.resource_subtype,
                story.created_at
            ],
        )?;
        Ok(())
    }

    /// Comments on a task, oldest first.
    ///
    /// Asana also stores system activity ("assigned", "marked complete") as
    /// stories; those carry no body, so rendering them as comments would show a
    /// bare author name. Only user comments reach the feed.
    pub fn stories(&self, task_gid: &str) -> Result<Vec<StoryItem>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, created_by_name, COALESCE(text_md, ''), COALESCE(resource_subtype, ''),
                    created_at
             FROM stories WHERE task_gid = ?1
               AND COALESCE(resource_subtype, '') IN ('', 'comment', 'comment_added')
             ORDER BY created_at",
        )?;
        let rows = statement
            .query_map(params![task_gid], |row| {
                Ok(StoryItem {
                    gid: row.get(0)?,
                    created_by_name: row.get(1)?,
                    text_md: row.get(2)?,
                    resource_subtype: row.get(3)?,
                    created_at: row.get(4)?,
                    sync_pending: false,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------------ sync tokens

    /// Reads the stored sync token and its age.
    pub fn sync_token(&self, resource_gid: &str) -> Result<Option<(String, i64)>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT token, updated_at FROM sync_tokens WHERE resource_gid = ?1",
                params![resource_gid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Stores a sync token with its timestamp.
    pub fn set_sync_token(
        &self,
        resource_gid: &str,
        token: &str,
        updated_at: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO sync_tokens (resource_gid, token, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(resource_gid) DO UPDATE SET
                 token = excluded.token,
                 updated_at = excluded.updated_at",
            params![resource_gid, token, updated_at],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- inbox

    /// Replaces the cached Inbox for a workspace from a full page set.
    pub fn replace_notifications(
        &mut self,
        workspace_gid: &str,
        items: &[Notification],
    ) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "DELETE FROM notifications WHERE workspace_gid = ?1",
            params![workspace_gid],
        )?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO notifications (gid, workspace_gid, created_at, is_read, actor_name,
                                            subtype, subject_gid, subject_kind, subject_name,
                                            story_text, raw_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(gid) DO UPDATE SET
                     workspace_gid = excluded.workspace_gid,
                     created_at = excluded.created_at,
                     is_read = excluded.is_read,
                     actor_name = excluded.actor_name,
                     subtype = excluded.subtype,
                     subject_gid = excluded.subject_gid,
                     subject_kind = excluded.subject_kind,
                     subject_name = excluded.subject_name,
                     story_text = excluded.story_text,
                     raw_json = excluded.raw_json",
            )?;
            for item in items {
                let work = item.work_objects.first();
                statement.execute(params![
                    item.gid,
                    workspace_gid,
                    item.created_at,
                    item.is_read as i64,
                    item.created_by
                        .as_ref()
                        .and_then(|actor| actor.name.clone()),
                    item.story_resource_subtype,
                    work.map(|work| work.gid.clone()),
                    work.and_then(|work| work.resource_type.clone()),
                    work.and_then(|work| work.name.clone()),
                    item.story.as_ref().and_then(|story| story.text.clone()),
                    serde_json::to_string(item)?,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The cached Inbox for a workspace, newest first.
    pub fn notifications(&self, workspace_gid: &str) -> Result<Vec<InboxItem>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid, created_at, is_read, actor_name, subtype, subject_gid, subject_kind,
                    subject_name, story_text
             FROM notifications WHERE workspace_gid = ?1
             ORDER BY created_at DESC, gid DESC",
        )?;
        let rows = statement
            .query_map(params![workspace_gid], |row| {
                Ok(InboxItem {
                    gid: row.get(0)?,
                    created_at: row.get(1)?,
                    is_read: row.get::<_, i64>(2)? != 0,
                    actor_name: row.get(3)?,
                    subtype: row.get(4)?,
                    subject_gid: row.get(5)?,
                    subject_kind: row.get(6)?,
                    subject_name: row.get(7)?,
                    story_text: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Sets one notification's read flag.
    pub fn set_notification_read(&self, gid: &str, read: bool) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE notifications SET is_read = ?2 WHERE gid = ?1",
            params![gid, read as i64],
        )?;
        Ok(())
    }

    /// Drops cached task data so the next refresh rebuilds it from Asana.
    ///
    /// Auth (outside the database), workspaces, projects and people stay, so the
    /// sidebar keeps its shape while the task cache is rebuilt.
    pub fn clear_cache(&mut self) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        for table in [
            "tasks",
            "task_memberships",
            "stories",
            "sections",
            "notifications",
        ] {
            transaction.execute(&format!("DELETE FROM {table}"), [])?;
        }
        transaction.execute("DELETE FROM sync_tokens", [])?;
        transaction.execute(
            "DELETE FROM app_settings WHERE key LIKE 'custom_fields:%'",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Replaces one task's custom-field list, used by an optimistic field edit.
    pub fn set_task_fields(&self, task_gid: &str, fields: &[FieldValue]) -> Result<(), DbError> {
        let json = serde_json::to_string(fields)?;
        self.conn.execute(
            "UPDATE tasks SET fields = ?2 WHERE gid = ?1",
            params![task_gid, json],
        )?;
        Ok(())
    }

    /// GIDs of the unread notifications in a workspace, newest first.
    pub fn unread_notification_gids(&self, workspace_gid: &str) -> Result<Vec<String>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT gid FROM notifications WHERE workspace_gid = ?1 AND is_read = 0
             ORDER BY created_at DESC, gid DESC",
        )?;
        let rows = statement
            .query_map(params![workspace_gid], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------- crash consistency

    /// Tasks whose optimistic mutation never completed.
    pub fn pending_tasks(&self) -> Result<Vec<(String, Option<String>)>, DbError> {
        let mut statement = self
            .conn
            .prepare("SELECT gid, raw_json FROM tasks WHERE sync_pending = 1")?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Restores a task row from its last authoritative payload, clearing pending.
    pub fn restore_from_raw_json(&self, task_gid: &str, raw_json: &str) -> Result<(), DbError> {
        let task: Task = serde_json::from_str(raw_json)?;
        let notes_md =
            crate::markdown::notes_to_markdown(task.notes.as_deref(), task.html_notes.as_deref());
        let fields = fields_json(&task)?;
        self.conn.execute(
            "UPDATE tasks SET parent_gid = ?2, name = ?3, completed = ?4, due_on = ?5,
                    due_at = ?6, assignee_gid = ?7, assignee_name = ?8, notes = ?9,
                    html_notes = ?10, notes_md = ?11, num_subtasks = ?12, modified_at = ?13,
                    sync_pending = 0, fields = ?14
             WHERE gid = ?1",
            params![
                task_gid,
                task.parent.as_ref().map(|parent| parent.gid.clone()),
                task.name.clone().unwrap_or_default(),
                task.completed as i64,
                task.due_on,
                task.due_at,
                task.assignee.as_ref().map(|user| user.gid.clone()),
                task.assignee.as_ref().and_then(|user| user.name.clone()),
                task.notes,
                task.html_notes,
                notes_md,
                task.num_subtasks as i64,
                task.modified_at,
                fields
            ],
        )?;
        Ok(())
    }

    // ------------------------------------------------- optimistic write paths

    /// Sets a task's completion flag in the cache (optimistic).
    pub fn set_task_completed(&self, task_gid: &str, completed: bool) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET completed = ?2 WHERE gid = ?1",
            params![task_gid, completed as i64],
        )?;
        Ok(())
    }

    /// Sets a task's title in the cache (optimistic).
    pub fn set_task_name(&self, task_gid: &str, name: &str) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET name = ?2 WHERE gid = ?1",
            params![task_gid, name],
        )?;
        Ok(())
    }

    /// Sets a task's due fields in the cache (optimistic).
    pub fn set_task_due(
        &self,
        task_gid: &str,
        due_on: Option<&str>,
        due_at: Option<&str>,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET due_on = ?2, due_at = ?3 WHERE gid = ?1",
            params![task_gid, due_on, due_at],
        )?;
        Ok(())
    }

    /// Sets a task's assignee in the cache (optimistic).
    pub fn set_task_assignee(
        &self,
        task_gid: &str,
        assignee_gid: Option<&str>,
        assignee_name: Option<&str>,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET assignee_gid = ?2, assignee_name = ?3 WHERE gid = ?1",
            params![task_gid, assignee_gid, assignee_name],
        )?;
        Ok(())
    }

    /// Inserts a placeholder row for a task that is still being created.
    pub fn insert_temp_task(
        &mut self,
        task_gid: &str,
        container_gid: Option<&str>,
        section_gid: Option<&str>,
        name: &str,
        due_on: Option<&str>,
    ) -> Result<(), DbError> {
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "INSERT INTO tasks (gid, name, completed, due_on, sync_pending)
             VALUES (?1, ?2, 0, ?3, 1)",
            params![task_gid, name, due_on],
        )?;
        if let Some(container) = container_gid {
            let position: i64 = transaction
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM task_memberships WHERE container_gid = ?1",
                    params![container],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            transaction.execute(
                "INSERT INTO task_memberships (task_gid, container_gid, section_gid, position)
                 VALUES (?1, ?2, ?3, ?4)",
                params![task_gid, container, section_gid, position],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Inserts a placeholder comment while the create request is in flight.
    pub fn insert_temp_story(
        &self,
        story_gid: &str,
        task_gid: &str,
        text_md: &str,
        created_at: Option<&str>,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO stories (gid, task_gid, text_md, text, resource_subtype, created_at)
             VALUES (?1, ?2, ?3, ?3, 'comment_added', ?4)",
            params![story_gid, task_gid, text_md, created_at],
        )?;
        Ok(())
    }

    /// Reads a task's membership in a container.
    pub fn membership(
        &self,
        task_gid: &str,
        container_gid: &str,
    ) -> Result<Option<(Option<String>, i64)>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT section_gid, position FROM task_memberships
                 WHERE task_gid = ?1 AND container_gid = ?2",
                params![task_gid, container_gid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Moves a task's membership to another section (optimistic).
    pub fn set_membership_section(
        &self,
        task_gid: &str,
        container_gid: &str,
        section_gid: Option<&str>,
        position: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE task_memberships SET section_gid = ?3, position = ?4
             WHERE task_gid = ?1 AND container_gid = ?2",
            params![task_gid, container_gid, section_gid, position],
        )?;
        Ok(())
    }

    /// Applies an inverse operation from the optimistic layer.
    pub fn apply_inverse(&mut self, op: &crate::optimistic::InverseOp) -> Result<(), DbError> {
        use crate::optimistic::InverseOp;
        match op {
            InverseOp::RestoreTask {
                gid,
                name,
                completed,
                due_on,
                due_at,
                assignee_gid,
                assignee_name,
                notes,
                html_notes,
                notes_md,
                modified_at,
            } => {
                // All three notes columns are assigned, never COALESCEd: the
                // snapshot is the authoritative pre-mutation state, so a task
                // that had no description must roll back to "no description"
                // instead of keeping the text Asana rejected.
                self.conn.execute(
                    "UPDATE tasks SET name = ?2, completed = ?3, due_on = ?4, due_at = ?5,
                            assignee_gid = ?6, assignee_name = ?7,
                            notes = ?8,
                            html_notes = ?9,
                            notes_md = ?10, modified_at = ?11,
                            sync_pending = 0
                     WHERE gid = ?1",
                    params![
                        gid,
                        name,
                        *completed as i64,
                        due_on,
                        due_at,
                        assignee_gid,
                        assignee_name,
                        notes,
                        html_notes,
                        notes_md,
                        modified_at
                    ],
                )?;
            }
            InverseOp::RestoreMembership {
                task_gid,
                container_gid,
                section_gid,
                position,
            } => {
                let updated = self.conn.execute(
                    "UPDATE task_memberships SET section_gid = ?3, position = ?4
                     WHERE task_gid = ?1 AND container_gid = ?2",
                    params![task_gid, container_gid, section_gid, position],
                )?;
                if updated == 0 {
                    self.conn.execute(
                        "INSERT INTO task_memberships (task_gid, container_gid, section_gid, position)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![task_gid, container_gid, section_gid, position],
                    )?;
                }
            }
            InverseOp::RemoveTask { gid } => self.delete_task(gid)?,
            InverseOp::RemoveStory { gid } => self.delete_story(gid)?,
            InverseOp::RestoreFields { task_gid, fields } => {
                self.set_task_fields(task_gid, fields)?;
            }
        }
        Ok(())
    }

    /// Deletes a single story row.
    pub fn delete_story(&self, story_gid: &str) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM stories WHERE gid = ?1", params![story_gid])?;
        Ok(())
    }

    /// Flushes the write-ahead log on shutdown.
    pub fn checkpoint(&self) -> Result<(), DbError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}

/// The custom-field values a row can show, in Asana's order.
///
/// Custom fields without a displayable value (empty text, unset number) are
/// skipped: a chip with no text is noise.
fn field_values(task: &Task) -> Vec<FieldValue> {
    task.custom_fields
        .iter()
        .filter_map(|field| {
            let name = field.name.clone()?;
            let option = field
                .enum_value
                .as_ref()
                .or_else(|| field.multi_enum_values.first());
            let value = option
                .and_then(|option| option.name.clone())
                .or_else(|| field.display_value.clone())?;
            let value = value.trim().to_string();
            if value.is_empty() {
                return None;
            }
            Some(FieldValue {
                gid: field.gid.clone(),
                name,
                value,
                color: option.and_then(|option| option.color.clone()),
            })
        })
        .collect()
}

/// The JSON form stored in the tasks table, or NULL when the task has none.
fn fields_json(task: &Task) -> Result<Option<String>, DbError> {
    let fields = field_values(task);
    if fields.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(&fields)?))
}

fn fields_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Vec<FieldValue>> {
    let raw: Option<String> = row.get(index)?;
    Ok(raw
        .and_then(|json| serde_json::from_str::<Vec<FieldValue>>(&json).ok())
        .unwrap_or_default())
}

/// The projects a task belongs to and the section it sits in, taken from the
/// authoritative payload.
///
/// Falls back to the project list when Asana omits memberships, which the create
/// response can do.
fn membership_hints(task: &Task) -> Vec<(String, Option<String>)> {
    let mut memberships: Vec<(String, Option<String>)> = task
        .memberships
        .iter()
        .filter_map(|membership| {
            membership.project.as_ref().map(|project| {
                (
                    project.gid.clone(),
                    membership
                        .section
                        .as_ref()
                        .map(|section| section.gid.clone()),
                )
            })
        })
        .collect();
    if memberships.is_empty() {
        memberships = task
            .projects
            .iter()
            .map(|project| (project.gid.clone(), None))
            .collect();
    }
    memberships
}
