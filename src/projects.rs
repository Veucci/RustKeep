use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::axum::IntoApiResponse;
use aide::axum::routing as api;
use axum::Json;
use axum::extract::Path;
use axum::http::header;
use libsql::params;
use rust_xlsxwriter::{Format, Workbook, Worksheet};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::User;
use crate::files::{ShareReq, clear_share, set_share};
use crate::util::{Res, all, archive_set, bad, exec, one, uuid};
use crate::{App, St};

pub const PROJECT_SELECT: &str = "SELECT p.id, p.name, p.description, p.status, p.created, p.archived, p.share_token, p.share_expires, \
     (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id AND t.archived = 0) AS tasks, \
     (SELECT COUNT(*) FROM tasks t JOIN board_columns c ON c.id = t.column_id WHERE t.project_id = p.id AND t.archived = 0 AND c.done = 1) AS done \
     FROM projects p";

const DEFAULT_COLUMNS: [(&str, bool); 3] = [("To do", false), ("In progress", false), ("Done", true)];

/// A project with its board summary; columns, tasks and custom fields are fetched separately.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Project {
    id: String,
    name: String,
    description: String,
    /// Free text; the web app uses `active`, `paused` and `completed`.
    status: String,
    /// Creation time in Unix seconds.
    created: i64,
    /// 1 if archived, else 0.
    archived: i64,
    /// Public share token, null when the project is not shared.
    share_token: Option<String>,
    /// Share link expiry in Unix seconds, null for no expiry.
    share_expires: Option<i64>,
    /// Number of non-archived tasks.
    tasks: i64,
    /// Number of non-archived tasks in done columns.
    done: i64,
}

pub async fn list(app: St, user: User) -> Res<Json<Vec<Project>>> {
    let sql = format!("{PROJECT_SELECT} WHERE p.user_id = ?1 ORDER BY p.created DESC");
    Ok(Json(all(&app.db, &sql, params![user.id.as_str()]).await?))
}

pub async fn find(app: &St, user: &User, id: &str) -> Res<Project> {
    let sql = format!("{PROJECT_SELECT} WHERE p.id = ?1 AND p.user_id = ?2");
    one(&app.db, &sql, params![id, user.id.as_str()]).await
}

pub async fn get(app: St, user: User, Path(id): Path<String>) -> Res<Json<Project>> {
    Ok(Json(find(&app, &user, &id).await?))
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "ProjectInput")]
pub struct ProjectReq {
    /// Must not be blank on create.
    name: String,
    /// Defaults to empty, so omitting it on update clears the description.
    #[serde(default)]
    description: String,
    /// Ignored on create (starts as `active`); on update null or omitted keeps the current status.
    #[serde(default)]
    status: Option<String>,
}

pub async fn create(app: St, user: User, Json(r): Json<ProjectReq>) -> Res<Json<Value>> {
    if r.name.trim().is_empty() {
        return Err(bad("Project name is required"));
    }
    let id = uuid();
    app.db
        .execute(
            "INSERT INTO projects (id, user_id, name, description) VALUES (?1, ?2, ?3, ?4)",
            params![id.as_str(), user.id.as_str(), r.name.trim(), r.description],
        )
        .await?;
    for (pos, (name, done)) in DEFAULT_COLUMNS.iter().enumerate() {
        app.db
            .execute(
                "INSERT INTO board_columns (id, project_id, name, position, done) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![uuid(), id.as_str(), *name, pos as i64, *done as i64],
            )
            .await?;
    }
    Ok(Json(json!({ "id": id })))
}

pub async fn update(app: St, user: User, Path(id): Path<String>, Json(r): Json<ProjectReq>) -> Res<Json<Value>> {
    exec(
        &app.db,
        "UPDATE projects SET name = ?1, description = ?2, status = COALESCE(?3, status) WHERE id = ?4 AND user_id = ?5",
        params![r.name, r.description, r.status, id, user.id.as_str()],
    )
    .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn action(app: St, user: User, Path((id, action)): Path<(String, String)>) -> Res<Json<Value>> {
    let sql = format!("UPDATE projects SET {} WHERE id = ?1 AND user_id = ?2", archive_set(&action)?);
    exec(&app.db, &sql, params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn share(app: St, user: User, Path(id): Path<String>, Json(r): Json<ShareReq>) -> Res<Json<Value>> {
    set_share(&app, "projects", &id, &user, r.expires).await
}

pub async fn unshare(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    clear_share(&app, "projects", &id, &user).await
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    exec(&app.db, "DELETE FROM projects WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    for sql in [
        "DELETE FROM reminders WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        "DELETE FROM task_field_values WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        "DELETE FROM custom_fields WHERE project_id = ?1",
        "DELETE FROM subtasks WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        "DELETE FROM tasks WHERE project_id = ?1",
        "DELETE FROM board_columns WHERE project_id = ?1",
        "UPDATE notes SET project_id = NULL WHERE project_id = ?1",
        "UPDATE files SET project_id = NULL WHERE project_id = ?1",
    ] {
        app.db.execute(sql, params![id.as_str()]).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct TaskRow {
    id: String,
    title: String,
    description: String,
    column: String,
    due: Option<String>,
}

#[derive(Deserialize)]
struct FieldRow {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct ValueRow {
    task_id: String,
    field_id: String,
    value: String,
}

fn joined_values(values: &[ValueRow], task: &str, field: &str) -> String {
    values.iter().filter(|v| v.task_id == task && v.field_id == field).map(|v| v.value.as_str()).collect::<Vec<_>>().join(", ")
}

#[derive(Deserialize)]
struct NoteRow {
    title: String,
    updated: i64,
}

#[derive(Deserialize)]
struct FileRow {
    name: String,
    mime: String,
    size: i64,
}

fn sheet<'a>(wb: &'a mut Workbook, name: &str, headers: &[&str]) -> Res<&'a mut Worksheet> {
    let ws = wb.add_worksheet().set_name(name)?;
    let bold = Format::new().set_bold();
    for (i, h) in headers.iter().enumerate() {
        ws.write_string_with_format(0, i as u16, *h, &bold)?;
    }
    Ok(ws)
}

pub async fn export(app: St, user: User, Path(id): Path<String>) -> Res<impl IntoApiResponse> {
    let p = find(&app, &user, &id).await?;
    let tasks: Vec<TaskRow> = all(
        &app.db,
        "SELECT t.id, t.title, t.description, c.name AS column, t.due FROM tasks t \
         JOIN board_columns c ON c.id = t.column_id WHERE t.project_id = ?1 ORDER BY c.position, t.position, t.created",
        params![id.as_str()],
    )
    .await?;
    let fields: Vec<FieldRow> =
        all(&app.db, "SELECT id, name FROM custom_fields WHERE project_id = ?1 ORDER BY position, created", params![id.as_str()]).await?;
    let values: Vec<ValueRow> = all(
        &app.db,
        "SELECT v.task_id, v.field_id, v.value FROM task_field_values v JOIN tasks t ON t.id = v.task_id WHERE t.project_id = ?1",
        params![id.as_str()],
    )
    .await?;
    let notes: Vec<NoteRow> = all(
        &app.db,
        "SELECT title, updated FROM notes WHERE project_id = ?1 AND user_id = ?2 AND secret = 0 AND trashed_at IS NULL",
        params![id.as_str(), user.id.as_str()],
    )
    .await?;
    let files: Vec<FileRow> =
        all(&app.db, "SELECT name, mime, size FROM files WHERE project_id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;

    let mut wb = Workbook::new();
    let ws = sheet(&mut wb, "Project", &["Name", "Description", "Status", "Tasks", "Completed"])?;
    ws.write_row(1, 0, [p.name.as_str(), p.description.as_str(), p.status.as_str()])?;
    ws.write_number(1, 3, p.tasks as f64)?.write_number(1, 4, p.done as f64)?;

    let mut headers = vec!["Title", "Column", "Due date", "Description"];
    headers.extend(fields.iter().map(|f| f.name.as_str()));
    let ws = sheet(&mut wb, "Tasks", &headers)?;
    for (i, t) in tasks.iter().enumerate() {
        let due = t.due.as_deref().unwrap_or("");
        ws.write_row(i as u32 + 1, 0, [t.title.as_str(), t.column.as_str(), due, t.description.as_str()])?;
        let cells = fields.iter().map(|f| joined_values(&values, &t.id, &f.id));
        ws.write_row(i as u32 + 1, 4, cells)?;
    }

    let date = Format::new().set_num_format("yyyy-mm-dd hh:mm");
    let ws = sheet(&mut wb, "Notes", &["Title", "Updated"])?;
    for (i, n) in notes.iter().enumerate() {
        let row = i as u32 + 1;
        ws.write_string(row, 0, &n.title)?;
        ws.write_number_with_format(row, 1, n.updated as f64 / 86400.0 + 25569.0, &date)?;
    }

    let ws = sheet(&mut wb, "Files", &["Name", "Type", "Size (bytes)"])?;
    for (i, f) in files.iter().enumerate() {
        let row = i as u32 + 1;
        ws.write_row(row, 0, [f.name.as_str(), f.mime.as_str()])?;
        ws.write_number(row, 2, f.size as f64)?;
    }

    let buf = wb.save_to_buffer()?;
    let headers = [
        (header::CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"project-{id}.xlsx\"")),
    ];
    Ok((headers, buf))
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .api_route(
            "/api/projects",
            api::get_with(list, |op| {
                op.id("listProjects").summary("List projects").description(
                    "Returns all of the user's projects, archived ones included, newest first. \
                     A project has board columns (`/api/projects/{id}/columns`), tasks that each live in one column \
                     (`/api/projects/{id}/tasks`, with subtasks and custom field values) and custom fields (`/api/projects/{id}/fields`). \
                     `/api/board/columns` and `/api/board/tasks` list columns and tasks of all non-archived projects at once.",
                )
            })
            .post_with(create, |op| {
                op.id("createProject").summary("Create a project").description(
                    "Creates the project with three columns: `To do`, `In progress` and `Done` (the done column). \
                     Returns `{ \"id\": \"<uuid>\" }`.",
                )
            }),
        )
        .api_route(
            "/api/projects/{id}",
            api::get_with(get, |op| op.id("getProject").summary("Get a project"))
                .put_with(update, |op| {
                    op.id("updateProject").summary("Update a project").description(
                        "Replaces name and description, and sets `status` when it is given (null keeps the current status). Returns `{ \"ok\": true }`.",
                    )
                })
                .delete_with(remove, |op| {
                    op.id("deleteProject").summary("Delete a project").description(
                        "Permanently deletes the project with its columns, tasks, subtasks, task reminders, custom fields and field values. \
                         Notes and files linked to the project are kept and unlinked. Returns `{ \"ok\": true }`.",
                    )
                }),
        )
        .api_route(
            "/api/projects/{id}/export",
            api::get_with(export, |op| {
                op.id("exportProject").summary("Export a project as Excel").description(
                    "Downloads an XLSX workbook named `project-<id>.xlsx` with four sheets: Project (name, description, status, task counts), \
                     Tasks (title, column, due date, description and one column per custom field with multiple values joined by `, `; archived tasks included), \
                     Notes (non-secret, non-trashed notes linked to the project) and Files (linked files with type and size in bytes).",
                )
                .response_with::<200, Vec<u8>, _>(|r| r.description("The workbook, sent as `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`."))
            }),
        )
        .api_route(
            "/api/projects/{id}/action/{action}",
            api::post_with(action, |op| {
                op.id("archiveProject").summary("Archive or unarchive a project").description(
                    "`action` is `archive` or `unarchive`; any other value returns 400. \
                     Archived projects are left out of the `/api/board/*` overview. Returns `{ \"ok\": true }`.",
                )
            }),
        )
        .api_route(
            "/api/projects/{id}/share",
            api::post_with(share, |op| {
                op.id("shareProject").summary("Share a project board publicly").description(
                    "Creates a new read-only public link, replacing any previous one. \
                     `expires` is a Unix time in seconds or null for no expiry; `uploads` is ignored for projects. \
                     Returns `{ \"token\": \"<token>\" }`; the board is then viewable without login at `/b/<token>` in the web app.",
                )
            })
            .delete_with(unshare, |op| {
                op.id("unshareProject").summary("Stop sharing a project").description("Revokes the public link. Returns `{ \"ok\": true }`.")
            }),
        )
}
