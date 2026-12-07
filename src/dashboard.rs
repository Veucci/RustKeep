use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::axum::routing as api;
use axum::Json;
use libsql::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::auth::User;
use crate::files::{FILE_COLUMNS, FileItem};
use crate::notes::NoteItem;
use crate::projects::{PROJECT_SELECT, Project};
use crate::reminders::{REMINDER_COLUMNS, Reminder};
use crate::util::{Res, all, one};
use crate::{App, St};

#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "DashboardStats")]
pub struct Stats {
    /// Active non-secret notes.
    notes: i64,
    /// Archived non-secret notes.
    archived: i64,
    /// Non-secret notes in the trash.
    trash: i64,
    /// Files that are not archived.
    files: i64,
    /// Total size of all files in bytes, archived ones included.
    storage: i64,
    /// Reminders that are neither sent nor archived.
    reminders: i64,
    /// Entries in the vault.
    vault: i64,
    /// Open tasks in active projects whose due date is before today.
    overdue: i64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "DashboardTask")]
pub struct DueTask {
    id: String,
    title: String,
    /// Due date as `YYYY-MM-DD`.
    due: String,
    /// 0 none, 1 low, 2 medium, 3 high.
    priority: i64,
    project_id: String,
    /// Project name.
    project: String,
}

#[derive(Serialize, JsonSchema)]
pub struct Dashboard {
    stats: Stats,
    /// Up to 6 active non-secret notes, pinned first, then most recently updated.
    notes: Vec<NoteItem>,
    /// Up to 5 pending reminders, soonest first.
    reminders: Vec<Reminder>,
    /// Up to 5 newest files that are not archived.
    files: Vec<FileItem>,
    /// All active projects, newest first.
    projects: Vec<Project>,
    /// Up to 8 open tasks due within the next 14 days or overdue, earliest first.
    tasks: Vec<DueTask>,
}

const OPEN_TASK: &str = "FROM tasks t JOIN projects p ON p.id = t.project_id \
    WHERE p.user_id = ?1 AND p.archived = 0 AND t.archived = 0 AND t.due IS NOT NULL AND t.column_id NOT IN \
    (SELECT c.id FROM board_columns c WHERE c.project_id = p.id AND c.done = 1)";

const STATS: &str = "SELECT \
    (SELECT COUNT(*) FROM notes WHERE user_id = ?1 AND secret = 0 AND archived = 0 AND trashed_at IS NULL) AS notes, \
    (SELECT COUNT(*) FROM notes WHERE user_id = ?1 AND secret = 0 AND archived = 1 AND trashed_at IS NULL) AS archived, \
    (SELECT COUNT(*) FROM notes WHERE user_id = ?1 AND secret = 0 AND trashed_at IS NOT NULL) AS trash, \
    (SELECT COUNT(*) FROM files WHERE user_id = ?1 AND archived = 0) AS files, \
    (SELECT COALESCE(SUM(size), 0) FROM files WHERE user_id = ?1) AS storage, \
    (SELECT COUNT(*) FROM reminders WHERE user_id = ?1 AND sent = 0 AND archived = 0) AS reminders, \
    (SELECT COUNT(*) FROM vault WHERE user_id = ?1) AS vault";

pub async fn get(app: St, user: User) -> Res<Json<Dashboard>> {
    let db = &app.db;
    let u = user.id.as_str();
    let stats = format!("{STATS}, (SELECT COUNT(*) {OPEN_TASK} AND t.due < date('now', 'localtime')) AS overdue");
    Ok(Json(Dashboard {
        stats: one(db, &stats, params![u]).await?,
        tasks: all(
            db,
            &format!(
                "SELECT t.id, t.title, t.due, t.priority, p.id AS project_id, p.name AS project {OPEN_TASK} \
                 AND t.due <= date('now', 'localtime', '+14 days') ORDER BY t.due, t.priority DESC LIMIT 8"
            ),
            params![u],
        )
        .await?,
        notes: all(
            db,
            "SELECT id, title, project_id, archived, updated, share_token, pinned FROM notes \
             WHERE user_id = ?1 AND secret = 0 AND archived = 0 AND trashed_at IS NULL \
             ORDER BY pinned DESC, updated DESC LIMIT 6",
            params![u],
        )
        .await?,
        reminders: all(
            db,
            &format!(
                "SELECT {REMINDER_COLUMNS} FROM reminders r \
                 WHERE r.user_id = ?1 AND r.sent = 0 AND r.archived = 0 ORDER BY r.remind_at LIMIT 5"
            ),
            params![u],
        )
        .await?,
        files: all(
            db,
            &format!("SELECT {FILE_COLUMNS} FROM files WHERE user_id = ?1 AND archived = 0 ORDER BY created DESC LIMIT 5"),
            params![u],
        )
        .await?,
        projects: all(
            db,
            &format!("{PROJECT_SELECT} WHERE p.user_id = ?1 AND p.archived = 0 ORDER BY p.created DESC"),
            params![u],
        )
        .await?,
    }))
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .api_route(
            "/api/dashboard",
            api::get_with(get, |op| {
                op.id("getDashboard")
                    .summary("Get the dashboard overview")
                    .description("Returns account counters plus short lists of recent notes, upcoming reminders, new files, active projects and tasks due soon.")
            }),
        )
}
