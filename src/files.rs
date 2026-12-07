use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::axum::routing as api;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use libsql::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::{User, unix_now};
use crate::convert;
use crate::images;
use crate::markdown::Images;
use crate::sites::{self, PreviewTarget};
use crate::util::{PREVIEW_SECS, Res, all, archive_set, bad, encode_path, err, exec, not_found, one, token, uuid};
use crate::{App, St};

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "FileListQuery")]
pub struct ListQ {
    /// Project id. Listing returns only files of this project; an upload attaches the new files to it.
    project: Option<String>,
    /// Upload only: target folder id, omitted or unknown means the root.
    folder: Option<String>,
    /// Upload only: overwrite the content of a same-named file in the target folder instead of adding a numbered copy.
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "FileConflictCheck")]
pub struct ConflictQ {
    /// Folder id to check in, null means the root.
    folder: Option<String>,
    /// File names to check.
    names: Vec<String>,
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "FileOrFolderEdit")]
pub struct Edit {
    /// Name, trimmed, 1 to 255 characters, no `/`.
    pub name: String,
    /// Parent folder id; null, omitted or unknown places the item at the root.
    pub parent: Option<String>,
    pub starred: bool,
}

impl Edit {
    pub fn clean_name(&self) -> Res<&str> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 255 || name.contains('/') {
            return Err(bad("Invalid name"));
        }
        Ok(name)
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FileItem {
    id: String,
    name: String,
    /// MIME type sent at upload time.
    mime: String,
    /// Size in bytes.
    size: i64,
    /// Project the file belongs to, null if none.
    project_id: Option<String>,
    /// Upload time in Unix seconds, reset when the content is replaced on upload.
    created: i64,
    /// Public share token, the file is served at `/api/public/files/{token}`; null when not shared.
    share_token: Option<String>,
    /// Share expiry in Unix seconds, null means the share never expires.
    share_expires: Option<i64>,
    /// 1 if archived, 0 otherwise.
    archived: i64,
    /// Containing folder id, null means the root.
    folder_id: Option<String>,
    /// 1 if starred, 0 otherwise.
    starred: i64,
    /// Upload link the file was received through, null for the owner's own uploads.
    upload_link_id: Option<String>,
    /// Name the sender entered on the upload link page.
    uploader: Option<String>,
    /// Message the sender entered on the upload link page.
    upload_note: Option<String>,
}

pub const FILE_COLUMNS: &str = "id, name, mime, size, project_id, created, share_token, share_expires, archived, folder_id, starred, \
     upload_link_id, uploader, upload_note";

pub async fn list(app: St, user: User, Query(q): Query<ListQ>) -> Res<Json<Vec<FileItem>>> {
    let sql = format!(
        "SELECT {FILE_COLUMNS} FROM files WHERE user_id = ?1 AND (?2 IS NULL OR project_id = ?2) ORDER BY created DESC"
    );
    let rows = all(&app.db, &sql, params![user.id.as_str(), q.project]).await?;
    Ok(Json(rows))
}

async fn taken(app: &App, user_id: &str, folder: Option<&str>, name: &str, except: &str) -> Res<Option<String>> {
    let mut rows = app
        .db
        .query(
            "SELECT id FROM files WHERE user_id = ?1 AND name = ?2 AND id <> ?4 \
             AND folder_id IS (SELECT id FROM folders WHERE id = ?3 AND user_id = ?1) LIMIT 1",
            params![user_id, name, folder, except],
        )
        .await?;
    Ok(rows.next().await?.map(|r| r.get::<String>(0)).transpose()?)
}

fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

async fn free_name(app: &App, user_id: &str, folder: Option<&str>, name: &str) -> Res<String> {
    let mut n = 1;
    loop {
        let candidate = numbered(name, n);
        if taken(app, user_id, folder, &candidate, "").await?.is_none() {
            return Ok(candidate);
        }
        n += 1;
    }
}

pub async fn unique_name(app: &App, user_id: &str, folder: Option<&str>, name: &str) -> Res<String> {
    if taken(app, user_id, folder, name, "").await?.is_none() {
        return Ok(name.to_owned());
    }
    free_name(app, user_id, folder, name).await
}

pub async fn conflicts(app: St, user: User, Json(r): Json<ConflictQ>) -> Res<Json<Vec<String>>> {
    let mut found = Vec::new();
    for name in r.names {
        if taken(&app, &user.id, r.folder.as_deref(), &name, "").await?.is_some() {
            found.push(name);
        }
    }
    Ok(Json(found))
}

async fn replace_content(app: &App, id: &str, key: &str, mime: &str, size: i64) -> Res<()> {
    let old: Key = one(&app.db, "SELECT key FROM files WHERE id = ?1", params![id]).await?;
    exec(
        &app.db,
        "UPDATE files SET key = ?1, mime = ?2, size = ?3, created = unixepoch(), archived = 0 WHERE id = ?4",
        params![key, mime, size, id],
    )
    .await?;
    app.storage.remove(&old.key).await;
    Ok(())
}

struct NewFile<'a> {
    project: Option<&'a str>,
    folder: Option<&'a str>,
    name: &'a str,
    mime: &'a str,
    size: i64,
    key: &'a str,
}

async fn insert(app: &App, user: &User, f: NewFile<'_>) -> Res<String> {
    let id = uuid();
    app.db
        .execute(
            "INSERT INTO files (id, user_id, project_id, folder_id, name, mime, size, key) \
             VALUES (?1, ?2, (SELECT id FROM projects WHERE id = ?3 AND user_id = ?2), \
             (SELECT id FROM folders WHERE id = ?4 AND user_id = ?2), ?5, ?6, ?7, ?8)",
            params![id.as_str(), user.id.as_str(), f.project, f.folder, f.name, f.mime, f.size, f.key],
        )
        .await?;
    Ok(id)
}

pub async fn upload(app: St, user: User, Query(q): Query<ListQ>, mut mp: Multipart) -> Res<Json<Vec<Value>>> {
    let folder = q.folder.as_deref();
    let mut saved = Vec::new();
    while let Some(mut field) = mp.next_field().await? {
        let Some(name) = field.file_name().map(str::to_owned) else { continue };
        let mime = field.content_type().unwrap_or("application/octet-stream").to_owned();
        let key = token();
        let size = app.storage.save(&key, &mut field).await?;
        let existing = taken(&app, &user.id, folder, &name, "").await?;
        if let Some(id) = existing.as_deref().filter(|_| q.replace) {
            replace_content(&app, id, &key, &mime, size).await?;
            saved.push(json!({ "id": id, "name": name }));
            continue;
        }
        let name = if existing.is_some() { free_name(&app, &user.id, folder, &name).await? } else { name };
        let id = insert(&app, &user, NewFile { project: q.project.as_deref(), folder, name: &name, mime: &mime, size, key: &key }).await?;
        saved.push(json!({ "id": id, "name": name }));
    }
    if saved.is_empty() {
        return Err(bad("No file in request"));
    }
    Ok(Json(saved))
}

const CONVERT_LIMIT: i64 = 50 * 1024 * 1024;

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "FileConvert")]
pub struct ConvertReq {
    /// Target format extension, one of the values from `GET /api/files/{id}/convert`.
    to: String,
}

#[derive(Deserialize)]
struct Original {
    name: String,
    key: String,
    size: i64,
    project_id: Option<String>,
    folder_id: Option<String>,
}

fn split_ext(name: &str) -> (&str, &str) {
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).unwrap_or((name, ""))
}

pub async fn formats(app: St, user: User, Path(id): Path<String>) -> Res<Json<Vec<&'static str>>> {
    let f: Original = one(&app.db, "SELECT name, key, size, project_id, folder_id FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(convert::targets(split_ext(&f.name).1)))
}

pub async fn convert(app: St, user: User, Path(id): Path<String>, Json(r): Json<ConvertReq>) -> Res<Json<Value>> {
    let f: Original = one(&app.db, "SELECT name, key, size, project_id, folder_id FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    let (stem, from) = split_ext(&f.name);
    if !convert::targets(from).contains(&r.to.as_str()) {
        return Err(bad("This conversion is not supported"));
    }
    if f.size > CONVERT_LIMIT {
        return Err(bad("Files larger than 50 MB cannot be converted"));
    }
    let bytes = app.storage.read(&f.key).await?;
    let images = if convert::is_markdown(from) && matches!(r.to.as_str(), "pdf" | "html") {
        images::load(&app, &user, f.folder_id.as_deref(), &String::from_utf8_lossy(&bytes)).await
    } else {
        Images::new()
    };
    let (title, source, target) = (stem.to_owned(), from.to_owned(), r.to.clone());
    let out = tokio::task::spawn_blocking(move || convert::run(bytes, &title, &source, &target, images))
        .await?
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "This file could not be converted"))?;
    let folder = f.folder_id.as_deref();
    let name = unique_name(&app, &user.id, folder, &format!("{stem}.{}", r.to)).await?;
    let key = token();
    let size = app.storage.save_bytes(&key, &out).await?;
    let new = NewFile { project: f.project_id.as_deref(), folder, name: &name, mime: convert::mime(&r.to), size, key: &key };
    let id = insert(&app, &user, new).await?;
    Ok(Json(json!({ "id": id, "name": name })))
}

#[derive(Deserialize)]
pub struct Stored {
    name: String,
    mime: String,
    key: String,
}

fn disposition(name: &str) -> String {
    format!("inline; {}", filename(name))
}

pub fn attachment(name: &str) -> String {
    format!("attachment; {}", filename(name))
}

fn filename(name: &str) -> String {
    let enc: String = name
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("filename*=UTF-8''{enc}")
}

fn inert(mime: &str) -> bool {
    let media = ["video/", "audio/", "image/"].iter().any(|p| mime.starts_with(p));
    (media && !mime.contains("svg")) || mime == "application/pdf"
}

pub async fn serve(app: &App, f: Stored, req: Request) -> Res<Response> {
    let mut res = app.storage.serve(&f.key, req).await?;
    let h = res.headers_mut();
    let mime = HeaderValue::from_str(&f.mime).unwrap_or(HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_TYPE, mime);
    if let Ok(v) = HeaderValue::from_str(&disposition(&f.name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if !inert(&f.mime) {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(res)
}

pub async fn raw(app: St, user: User, Path(id): Path<String>, req: Request) -> Res<Response> {
    let f = one(&app.db, "SELECT name, mime, key FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    serve(&app, f, req).await
}

pub async fn public_raw(app: St, Path(t): Path<String>, req: Request) -> Res<Response> {
    let f = one(
        &app.db,
        "SELECT name, mime, key FROM files WHERE share_token = ?1 AND (share_expires IS NULL OR share_expires > unixepoch())",
        params![t],
    )
    .await?;
    serve(&app, f, req).await
}

pub async fn preview(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    let f: Original = one(&app.db, "SELECT name, key, size, project_id, folder_id FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    let scope = format!("{}:{}", user.id, f.folder_id.as_deref().unwrap_or("root"));
    let token = app.crypto.sign_preview("f", &scope, unix_now() + PREVIEW_SECS);
    Ok(Json(json!({ "url": format!("/preview/f/{token}/{}", encode_path(&f.name)) })))
}

fn preview_segments(path: &str) -> Option<(&str, Vec<&str>)> {
    let mut parts: Vec<&str> = path.split('/').collect();
    let valid = parts.iter().all(|p| !matches!(*p, "" | "." | ".."));
    let name = parts.pop().filter(|_| valid)?;
    Some((name, parts))
}

pub async fn preview_serve(app: St, Path(t): Path<PreviewTarget>, req: Request) -> Res<Response> {
    let scope = app.crypto.check_preview("f", &t.token, unix_now()).ok_or_else(not_found)?;
    let (user, root) = scope.split_once(':').ok_or_else(not_found)?;
    let (name, dirs) = preview_segments(&t.path).ok_or_else(not_found)?;
    let mut folder = Some(root.to_owned()).filter(|r| r != "root");
    for dir in dirs {
        let child: Key = one(
            &app.db,
            "SELECT id AS key FROM folders WHERE user_id = ?1 AND parent_id IS ?2 AND name = ?3 ORDER BY created DESC LIMIT 1",
            params![user, folder.as_deref(), dir],
        )
        .await?;
        folder = Some(child.key);
    }
    let f: Stored = one(
        &app.db,
        "SELECT name, mime, key FROM files WHERE user_id = ?1 AND folder_id IS ?2 AND name = ?3 ORDER BY archived, created DESC LIMIT 1",
        params![user, folder, name],
    )
    .await?;
    let generic = matches!(f.mime.as_str(), "" | "application/octet-stream");
    let mime = if generic { sites::mime_of(&f.name).to_owned() } else { f.mime };
    sites::send(&app, &sites::Stored { key: f.key, mime }, req, StatusCode::OK).await
}

pub async fn put_content(app: St, user: User, Path(id): Path<String>, body: Bytes) -> Res<Json<Value>> {
    let old: Key = one(&app.db, "SELECT key FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    let key = token();
    let size = app.storage.save_bytes(&key, &body).await?;
    let updated = exec(&app.db, "UPDATE files SET key = ?1, size = ?2 WHERE id = ?3 AND user_id = ?4", params![key.as_str(), size, id.as_str(), user.id.as_str()]).await;
    if let Err(e) = updated {
        app.storage.remove(&key).await;
        return Err(e);
    }
    app.storage.remove(&old.key).await;
    Ok(Json(json!({ "ok": true, "size": size })))
}

pub async fn update(app: St, user: User, Path(id): Path<String>, Json(r): Json<Edit>) -> Res<Json<Value>> {
    if taken(&app, &user.id, r.parent.as_deref(), r.clean_name()?, &id).await?.is_some() {
        return Err(err(StatusCode::CONFLICT, "A file with this name already exists in this folder"));
    }
    exec(
        &app.db,
        "UPDATE files SET name = ?1, starred = ?2, folder_id = (SELECT id FROM folders WHERE id = ?3 AND user_id = ?5) \
         WHERE id = ?4 AND user_id = ?5",
        params![r.clean_name()?, r.starred as i64, r.parent.as_deref(), id.as_str(), user.id.as_str()],
    )
    .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn action(app: St, user: User, Path((id, action)): Path<(String, String)>) -> Res<Json<Value>> {
    let sql = format!("UPDATE files SET {} WHERE id = ?1 AND user_id = ?2", archive_set(&action)?);
    exec(&app.db, &sql, params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    let f: Stored = one(&app.db, "SELECT name, mime, key FROM files WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    exec(&app.db, "DELETE FROM files WHERE id = ?1", params![id.as_str()]).await?;
    app.storage.remove(&f.key).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "FileOrFolderShare")]
pub struct ShareReq {
    /// Expiry in Unix seconds, null means the link never expires.
    pub expires: Option<i64>,
    /// Folders only: let visitors of the share link upload files into the folder.
    #[serde(default)]
    pub uploads: bool,
}

pub async fn set_share(app: &App, table: &str, id: &str, user: &User, expires: Option<i64>) -> Res<Json<Value>> {
    let t = token();
    let sql = format!("UPDATE {table} SET share_token = ?1, share_expires = ?2 WHERE id = ?3 AND user_id = ?4");
    exec(&app.db, &sql, params![t.clone(), expires, id, user.id.as_str()]).await?;
    Ok(Json(json!({ "token": t })))
}

pub async fn clear_share(app: &App, table: &str, id: &str, user: &User) -> Res<Json<Value>> {
    let sql = format!("UPDATE {table} SET share_token = NULL, share_expires = NULL WHERE id = ?1 AND user_id = ?2");
    exec(&app.db, &sql, params![id, user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn share(app: St, user: User, Path(id): Path<String>, Json(r): Json<ShareReq>) -> Res<Json<Value>> {
    set_share(&app, "files", &id, &user, r.expires).await
}

pub async fn unshare(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    clear_share(&app, "files", &id, &user).await
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .api_route(
            "/api/files",
            api::get_with(list, |op| {
                op.id("listFiles")
                    .summary("List files")
                    .description("Returns every file of the user, archived ones included, newest first. `folder` and `replace` are ignored here.")
            })
            .post_with(upload, |op| {
                op.id("uploadFiles").summary("Upload files").description(
                    "Takes `multipart/form-data`: every part with a filename is stored as a file under that name with the part's \
                     `Content-Type`, parts without a filename are ignored. Query `folder` picks the target folder and `project` the \
                     project. When a file with the same name already exists in the folder, `replace=true` overwrites its content \
                     (same id, `created` reset, unarchived), otherwise the new file gets a numbered name like `report (1).pdf`. \
                     Returns `[{ \"id\": \"...\", \"name\": \"...\" }]` with the final name of each saved file.",
                )
            })
            .layer(DefaultBodyLimit::disable()),
        )
        .api_route(
            "/api/files/conflicts",
            api::post_with(conflicts, |op| {
                op.id("checkFileConflicts")
                    .summary("Check file name conflicts")
                    .description("Returns the subset of `names` that already exist in the folder, useful before an upload.")
            }),
        )
        .api_route(
            "/api/files/{id}",
            api::put_with(update, |op| {
                op.id("updateFile").summary("Rename, move or star a file").description(
                    "Sets all three fields at once, so send the current values for the ones you keep; a null `parent` moves the \
                     file to the root. Fails with 409 when the target folder already has a file with that name.",
                )
            })
            .delete_with(remove, |op| op.id("deleteFile").summary("Delete a file").description("Deletes the file and its stored content permanently.")),
        )
        .api_route(
            "/api/files/{id}/action/{action}",
            api::post_with(action, |op| op.id("fileAction").summary("Archive or unarchive a file").description("`action` is `archive` or `unarchive`.")),
        )
        .api_route(
            "/api/files/{id}/raw",
            api::get_with(raw, |op| {
                op.id("downloadFile").summary("Download file content").description(
                    "Returns the file bytes with its stored `Content-Type` and an inline `Content-Disposition` carrying the file \
                     name. Supports `Range` requests.",
                )
            }),
        )
        .api_route(
            "/api/files/{id}/preview",
            api::get_with(preview, |op| {
                op.id("previewFile").summary("Get a file preview URL").description(
                    "Returns `{ \"url\": \"/preview/f/{token}/{name}\" }`, relative to the server URL. The signed URL works \
                     without authentication for one hour and also serves sibling files of the same folder by relative path \
                     (subfolders by name), so HTML pages can load their CSS, scripts and images.",
                )
            }),
        )
        .api_route(
            "/api/files/{id}/content",
            api::put_with(put_content, |op| {
                op.id("replaceFileContent").summary("Replace file content").description(
                    "The raw request body becomes the new content; name, MIME type and folder stay the same. Returns \
                     `{ \"ok\": true, \"size\": <bytes> }`.",
                )
            })
            .layer(DefaultBodyLimit::disable()),
        )
        .api_route(
            "/api/files/{id}/convert",
            api::get_with(formats, |op| {
                op.id("listFileConversions").summary("List conversion formats").description(
                    "Returns the extensions the file can be converted to, based on its own extension. Images (png, jpg, webp, \
                     gif, bmp, ico, tiff, tga, qoi, svg) convert to png, jpg, webp, gif, bmp, ico, tiff, tga, qoi or pdf; \
                     documents (md, txt, docx, pdf) to pdf, docx, html, md or txt; tables (xlsx, xls, ods, csv, json) to xlsx, \
                     csv or json; audio (mp3, flac, ogg, oga, m4a, aac) to wav. Other files return an empty list.",
                )
            })
            .post_with(convert, |op| {
                op.id("convertFile").summary("Convert a file").description(
                    "Converts the file to `to` and saves the result as a new file in the same folder and project, named \
                     `{stem}.{to}` (numbered if taken); the original is kept. Markdown to pdf or html embeds the images it \
                     references. Files over 50 MB are rejected, a failed conversion returns 422. Returns \
                     `{ \"id\": \"...\", \"name\": \"...\" }` of the new file.",
                )
            }),
        )
        .api_route(
            "/api/files/{id}/share",
            api::post_with(share, |op| {
                op.id("shareFile").summary("Create a file share link").description(
                    "Generates a new share token, replacing any previous one, and returns `{ \"token\": \"...\" }`. The file is \
                     then downloadable without authentication at `/api/public/files/{token}`. `uploads` is ignored for files.",
                )
            })
            .delete_with(unshare, |op| op.id("unshareFile").summary("Remove the file share link")),
        )
        .route("/api/public/files/{token}", get(public_raw))
        .route("/preview/f/{token}/{*path}", get(preview_serve))
}

#[cfg(test)]
mod tests {
    use super::{numbered, preview_segments};

    #[test]
    fn preview_paths_stay_inside_folder() {
        assert_eq!(preview_segments("index.html"), Some(("index.html", vec![])));
        assert_eq!(preview_segments("css/a.css"), Some(("a.css", vec!["css"])));
        assert_eq!(preview_segments("../a.css"), None);
        assert_eq!(preview_segments("css/./a.css"), None);
        assert_eq!(preview_segments("css//a.css"), None);
        assert_eq!(preview_segments("css/"), None);
        assert_eq!(preview_segments(""), None);
    }

    #[test]
    fn numbers_duplicate_names() {
        assert_eq!(numbered("report.pdf", 1), "report (1).pdf");
        assert_eq!(numbered("archive.tar.gz", 2), "archive.tar (2).gz");
        assert_eq!(numbered(".env", 1), ".env (1)");
        assert_eq!(numbered("README", 3), "README (3)");
    }
}
