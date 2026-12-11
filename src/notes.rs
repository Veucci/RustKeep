use std::sync::Arc;

use aide::axum::routing as api;
use aide::axum::{ApiRouter, IntoApiResponse};
use axum::Json;
use axum::extract::{Path, Query};
use axum::http::header;
use axum::routing;
use libsql::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::User;
use crate::export;
use crate::files::attachment;
use crate::util::{Res, all, bad, exec, one, token, uuid};
use crate::{App, St, images, markdown};

const SHARED: &str = "share_token = ?1 AND secret = 0 AND trashed_at IS NULL \
                      AND (share_expires IS NULL OR share_expires > unixepoch())";

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "NoteListQuery")]
pub struct ListQ {
    /// Which notes to list: omitted for active notes, `archived`, `trash`, `project` (active and archived) or `secret` (needs the PIN, API keys get 403).
    view: Option<String>,
    /// Only notes in this project id.
    project: Option<String>,
    /// Substring search in title and body, ignoring ASCII case (title only for secret notes).
    q: Option<String>,
    /// Maximum number of notes to return, omitted means all.
    limit: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct NoteItem {
    id: String,
    title: String,
    /// Project the note belongs to, null when it has none.
    project_id: Option<String>,
    /// 1 when archived, 0 otherwise.
    archived: i64,
    /// Last change time in Unix seconds.
    updated: i64,
    /// Public share token, null when the note is not shared.
    share_token: Option<String>,
    /// 1 when pinned to the top of lists, 0 otherwise.
    pinned: i64,
}

pub async fn list(app: St, user: User, Query(q): Query<ListQ>) -> Res<Json<Vec<NoteItem>>> {
    let filter = match q.view.as_deref() {
        Some("archived") => "archived = 1 AND trashed_at IS NULL AND secret = 0",
        Some("trash") => "trashed_at IS NOT NULL AND secret = 0",
        Some("secret") => return Ok(Json(list_secret(&app, &user, q.q).await?)),
        Some("project") => "trashed_at IS NULL AND secret = 0",
        _ => "archived = 0 AND trashed_at IS NULL AND secret = 0",
    };
    let sql = format!(
        "SELECT id, title, project_id, archived, updated, share_token, pinned FROM notes WHERE user_id = ?1 AND {filter} \
         AND (?2 IS NULL OR project_id = ?2) AND (?3 IS NULL OR title LIKE ?3 OR body LIKE ?3) \
         ORDER BY pinned DESC, updated DESC LIMIT COALESCE(?4, -1)"
    );
    let like = q.q.filter(|s| !s.is_empty()).map(|s| format!("%{s}%"));
    Ok(Json(all(&app.db, &sql, params![user.id.as_str(), q.project, like, q.limit]).await?))
}

fn open_title(app: &App, title: String) -> String {
    app.crypto.open(&title).unwrap_or(title)
}

async fn list_secret(app: &App, user: &User, search: Option<String>) -> Res<Vec<NoteItem>> {
    user.need_pin()?;
    let rows: Vec<NoteItem> = all(
        &app.db,
        "SELECT id, title, project_id, archived, updated, share_token, pinned FROM notes \
         WHERE user_id = ?1 AND secret = 1 AND trashed_at IS NULL ORDER BY pinned DESC, updated DESC",
        params![user.id.as_str()],
    )
    .await?;
    let needle = search.unwrap_or_default().to_lowercase();
    Ok(rows
        .into_iter()
        .map(|n| NoteItem { title: open_title(app, n.title), ..n })
        .filter(|n| n.title.to_lowercase().contains(&needle))
        .collect())
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Note {
    id: String,
    title: String,
    /// Note content as Markdown.
    body: String,
    /// Project the note belongs to, null when it has none.
    project_id: Option<String>,
    /// 1 for an encrypted secret note that needs the PIN, 0 otherwise.
    secret: i64,
    /// 1 when archived, 0 otherwise.
    archived: i64,
    /// Time the note was moved to the trash in Unix seconds, null when not trashed.
    trashed_at: Option<i64>,
    /// Last change time in Unix seconds.
    updated: i64,
    /// Public share token, null when the note is not shared.
    share_token: Option<String>,
    /// Share link expiry in Unix seconds, null when it never expires.
    share_expires: Option<i64>,
    /// 1 when pinned to the top of lists, 0 otherwise.
    pinned: i64,
}

async fn load(app: &App, user: &User, id: &str) -> Res<Note> {
    let mut n: Note = one(
        &app.db,
        "SELECT id, title, body, project_id, secret, archived, trashed_at, updated, share_token, share_expires, pinned \
         FROM notes WHERE id = ?1 AND user_id = ?2",
        params![id, user.id.as_str()],
    )
    .await?;
    if n.secret == 1 {
        user.need_pin()?;
        n.title = open_title(app, n.title);
        n.body = app.crypto.open(&n.body)?;
    }
    Ok(n)
}

pub async fn get(app: St, user: User, Path(id): Path<String>) -> Res<Json<Note>> {
    Ok(Json(load(&app, &user, &id).await?))
}

pub async fn export(app: St, user: User, Path((id, format)): Path<(String, String)>) -> Res<impl IntoApiResponse> {
    let n = load(&app, &user, &id).await?;
    let title = if n.title.trim().is_empty() { "Untitled" } else { n.title.trim() };
    let (mime, bytes) = match format.as_str() {
        "docx" => ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", export::docx(title, &n.body)?),
        "pdf" => {
            let images = images::load(&app, &user, None, &n.body).await;
            let (title, body) = (title.to_owned(), n.body.clone());
            ("application/pdf", tokio::task::spawn_blocking(move || markdown::pdf(&title, &body, images, true)).await??)
        }
        _ => return Err(bad("Invalid format")),
    };
    let disposition = attachment(&format!("{title}.{format}"));
    Ok(([(header::CONTENT_TYPE, mime.to_owned()), (header::CONTENT_DISPOSITION, disposition)], bytes))
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "NoteCreate")]
pub struct CreateReq {
    /// Defaults to an empty title. The new note always starts with an empty body.
    #[serde(default)]
    title: String,
    /// Project to put the note in; ignored when it is not one of your projects.
    project_id: Option<String>,
    /// Create an encrypted secret note. Needs the PIN, so API keys get 403. Defaults to false.
    #[serde(default)]
    secret: bool,
}

pub async fn create(app: St, user: User, Json(r): Json<CreateReq>) -> Res<Json<Value>> {
    let (title, body) = if r.secret {
        user.need_pin()?;
        (app.crypto.seal(&r.title), app.crypto.seal(""))
    } else {
        (r.title, String::new())
    };
    let id = uuid();
    app.db
        .execute(
            "INSERT INTO notes (id, user_id, title, body, project_id, secret) \
             VALUES (?1, ?2, ?3, ?4, (SELECT id FROM projects WHERE id = ?5 AND user_id = ?2), ?6)",
            params![id.as_str(), user.id.as_str(), title, body, r.project_id, r.secret as i64],
        )
        .await?;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "NoteUpdate")]
pub struct UpdateReq {
    /// New title, replaces the old one.
    title: String,
    /// New Markdown body, replaces the old one completely.
    body: String,
    /// Project for the note; null or an id that is not one of your projects removes it from its project.
    project_id: Option<String>,
    /// Revision number of this write; must grow with every write sent with the same `client`, e.g. the current Unix time in milliseconds.
    rev: i64,
    /// Stable id of the writer, e.g. `agent-<uuid>`; use your own value, never one a browser editor uses.
    client: String,
}

#[derive(Deserialize)]
struct SecretFlag {
    secret: i64,
}

pub async fn update(app: St, user: User, Path(id): Path<String>, Json(r): Json<UpdateReq>) -> Res<Json<Value>> {
    let f: SecretFlag = one(&app.db, "SELECT secret FROM notes WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    let (title, body) = if f.secret == 1 {
        user.need_pin()?;
        (app.crypto.seal(&r.title), app.crypto.seal(&r.body))
    } else {
        (r.title, r.body)
    };
    let n = app
        .db
        .execute(
            "UPDATE notes SET title = ?1, body = ?2, project_id = (SELECT id FROM projects WHERE id = ?3 AND user_id = ?6), \
             rev = ?4, rev_client = ?7, updated = unixepoch() \
             WHERE id = ?5 AND user_id = ?6 AND (rev_client IS NOT ?7 OR rev < ?4)",
            params![title, body, r.project_id, r.rev, id, user.id.as_str(), r.client],
        )
        .await?;
    Ok(Json(json!({ "saved": n > 0 })))
}

pub async fn action(app: St, user: User, Path((id, action)): Path<(String, String)>) -> Res<Json<Value>> {
    let set = match action.as_str() {
        "archive" => "archived = 1, updated = unixepoch()",
        "unarchive" => "archived = 0, updated = unixepoch()",
        "trash" => "trashed_at = unixepoch(), updated = unixepoch()",
        "restore" => "trashed_at = NULL, updated = unixepoch()",
        "pin" => "pinned = 1",
        "unpin" => "pinned = 0",
        _ => return Err(bad("Invalid action")),
    };
    let sql = format!("UPDATE notes SET {set} WHERE id = ?1 AND user_id = ?2 AND secret = 0");
    exec(&app.db, &sql, params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    exec(
        &app.db,
        "DELETE FROM notes WHERE id = ?1 AND user_id = ?2 AND (secret = 0 OR ?3 = 1)",
        params![id.as_str(), user.id.as_str(), user.pin_ok as i64],
    )
    .await?;
    app.db.execute("DELETE FROM reminders WHERE note_id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "NoteShare")]
pub struct ShareReq {
    /// Link expiry in Unix seconds, null for a link that never expires.
    expires: Option<i64>,
}

pub async fn share(app: St, user: User, Path(id): Path<String>, Json(r): Json<ShareReq>) -> Res<Json<Value>> {
    let t = token();
    exec(
        &app.db,
        "UPDATE notes SET share_token = ?1, share_expires = ?2 WHERE id = ?3 AND user_id = ?4 AND secret = 0",
        params![t.clone(), r.expires, id, user.id.as_str()],
    )
    .await?;
    Ok(Json(json!({ "token": t })))
}

pub async fn unshare(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    exec(
        &app.db,
        "UPDATE notes SET share_token = NULL, share_expires = NULL WHERE id = ?1 AND user_id = ?2",
        params![id.as_str(), user.id.as_str()],
    )
    .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Serialize, Deserialize)]
pub struct PublicNote {
    title: String,
    body: String,
}

pub async fn public_get(app: St, Path(t): Path<String>) -> Res<Json<PublicNote>> {
    let sql = format!("SELECT title, body FROM notes WHERE {SHARED}");
    Ok(Json(one(&app.db, &sql, params![t]).await?))
}

#[derive(Deserialize)]
pub struct PublicUpdate {
    title: String,
    body: String,
    rev: i64,
    client: String,
}

pub async fn public_update(app: St, Path(t): Path<String>, Json(r): Json<PublicUpdate>) -> Res<Json<Value>> {
    let sql = format!(
        "UPDATE notes SET title = ?2, body = ?3, rev = ?4, rev_client = ?5, updated = unixepoch() \
         WHERE {SHARED} AND (rev_client IS NOT ?5 OR rev < ?4)"
    );
    let n = app.db.execute(&sql, params![t, r.title, r.body, r.rev, r.client]).await?;
    Ok(Json(json!({ "saved": n > 0 })))
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .api_route(
            "/api/notes",
            api::get_with(list, |op| {
                op.id("listNotes")
                    .summary("List notes")
                    .description("Returns notes without their body, pinned first, then most recently updated. Without `view` it lists active non-secret notes.")
            })
            .post_with(create, |op| {
                op.id("createNote")
                    .summary("Create a note")
                    .description("Creates a note with an empty body and returns `{ \"id\": \"<uuid>\" }`. Write the content with `PUT /api/notes/{id}`.")
            }),
        )
        .api_route(
            "/api/notes/{id}",
            api::get_with(get, |op| {
                op.id("getNote")
                    .summary("Get a note")
                    .description("Returns the note with its Markdown body. Secret notes need the PIN, so API keys get 403 for them.")
            })
            .put_with(update, |op| {
                op.id("updateNote").summary("Update a note").description(
                    "Replaces the title, body and project of a note and returns `{ \"saved\": bool }`. \
                     The write is applied only when the stored writer id differs from `client` or `rev` is greater than the stored revision; \
                     otherwise it is dropped and `saved` is false. \
                     Send a stable `client` id of your own (never one a browser uses) and a `rev` that grows with every write, \
                     such as the current Unix time in milliseconds, and your write is never dropped. \
                     There is no merging: read the note first and send the full new body. \
                     A browser editor that already has the note open keeps its own copy, and its next autosave overwrites your change. \
                     Secret notes need the PIN, so API keys get 403.",
                )
            })
            .delete_with(remove, |op| {
                op.id("deleteNote").summary("Delete a note permanently").description(
                    "Deletes the note and its reminders without going through the trash (use the `trash` action for that). \
                     Returns `{ \"ok\": true }`. Secret notes need the PIN, so API keys get 404 for them.",
                )
            }),
        )
        .api_route(
            "/api/notes/{id}/action/{action}",
            api::post_with(action, |op| {
                op.id("noteAction").summary("Archive, trash, restore or pin a note").description(
                    "`action` is one of `archive`, `unarchive`, `trash`, `restore` (out of the trash), `pin` or `unpin`. \
                     Returns `{ \"ok\": true }`. Secret notes cannot be changed this way and return 404.",
                )
            }),
        )
        .api_route(
            "/api/notes/{id}/export/{format}",
            api::get_with(export, |op| {
                op.id("exportNote").summary("Export a note as a file").description(
                    "`format` is `docx` or `pdf`. Returns the file as a download (`Content-Disposition: attachment`) instead of JSON. \
                     Images in the note are embedded in the PDF. Secret notes need the PIN, so API keys get 403.",
                )
            }),
        )
        .api_route(
            "/api/notes/{id}/share",
            api::post_with(share, |op| {
                op.id("shareNote").summary("Create a public share link").description(
                    "Generates a new share token, replacing any previous one, and returns `{ \"token\": \"<token>\" }`. \
                     Anyone with the token can read and edit the note without signing in until it expires. Secret notes cannot be shared and return 404.",
                )
            })
            .delete_with(unshare, |op| {
                op.id("unshareNote")
                    .summary("Remove the public share link")
                    .description("Revokes the share token so the old link stops working. Returns `{ \"ok\": true }`.")
            }),
        )
        .route("/api/public/notes/{token}", routing::get(public_get).put(public_update))
}
