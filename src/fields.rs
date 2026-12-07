use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::axum::routing as api;
use axum::Json;
use axum::extract::Path;
use libsql::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::User;
use crate::board::{NameReq, OWNED};
use crate::projects::find;
use crate::util::{Res, all, exec, uuid};
use crate::{App, St};

/// One value of a custom field on a task; a field with several values has one entry per value.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "TaskFieldValue")]
pub struct FieldValue {
    /// Id of a custom field of the task's project; other ids are ignored.
    field_id: String,
    /// Free text, trimmed; blank values are dropped.
    value: String,
}

pub async fn replace_values(db: &libsql::Connection, task: &str, values: &[FieldValue]) -> Res<()> {
    let tx = db.transaction().await?;
    tx.execute("DELETE FROM task_field_values WHERE task_id = ?1", params![task]).await?;
    for v in values.iter().filter(|v| !v.value.trim().is_empty()) {
        tx.execute(
            "INSERT INTO task_field_values (id, task_id, field_id, value) SELECT ?1, t.id, f.id, ?4 \
             FROM tasks t JOIN custom_fields f ON f.project_id = t.project_id WHERE t.id = ?2 AND f.id = ?3",
            params![uuid(), task, v.field_id.as_str(), v.value.trim()],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub fn json_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Value, D::Error> {
    serde_json::from_str(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

/// A free-text custom field defined on a project; tasks hold values for it.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "CustomField")]
pub struct Field {
    id: String,
    name: String,
}

pub const FIELD_SELECT: &str =
    "SELECT f.id, f.name FROM custom_fields f JOIN projects p ON p.id = f.project_id WHERE p.user_id = ?1 AND p.id = ?2 ORDER BY f.position, f.created";

pub async fn list(app: St, user: User, Path(id): Path<String>) -> Res<Json<Vec<Field>>> {
    Ok(Json(all(&app.db, FIELD_SELECT, params![user.id.as_str(), id.as_str()]).await?))
}

pub async fn create(app: St, user: User, Path(id): Path<String>, Json(r): Json<NameReq>) -> Res<Json<Value>> {
    find(&app, &user, &id).await?;
    let new_id = uuid();
    app.db
        .execute(
            "INSERT INTO custom_fields (id, project_id, name, position) \
             SELECT ?3, ?1, ?2, COALESCE(MAX(position) + 1, 0) FROM custom_fields WHERE project_id = ?1",
            params![id.as_str(), r.required("Field name is required")?, new_id.as_str()],
        )
        .await?;
    Ok(Json(json!({ "ok": true, "id": new_id })))
}

pub async fn rename(app: St, user: User, Path(id): Path<String>, Json(r): Json<NameReq>) -> Res<Json<Value>> {
    let sql = format!("UPDATE custom_fields SET name = ?3 WHERE id = ?1 AND {OWNED}");
    exec(&app.db, &sql, params![id.as_str(), user.id.as_str(), r.required("Field name is required")?]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    exec(&app.db, &format!("DELETE FROM custom_fields WHERE id = ?1 AND {OWNED}"), params![id.as_str(), user.id.as_str()]).await?;
    app.db.execute("DELETE FROM task_field_values WHERE field_id = ?1", params![id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .api_route(
            "/api/projects/{id}/fields",
            api::get_with(list, |op| {
                op.id("listFields").summary("List a project's custom fields").description(
                    "Ordered by position. Task values for these fields appear in each task's `fields` array \
                     and are set with `PUT /api/tasks/{id}`.",
                )
            })
            .post_with(create, |op| {
                op.id("createField").summary("Add a custom field").description(
                    "Appends a free-text custom field to the project. \
                     Returns `{ \"ok\": true, \"id\": \"<uuid>\" }` with the new field id.",
                )
            }),
        )
        .api_route(
            "/api/fields/{id}",
            api::put_with(rename, |op| op.id("renameField").summary("Rename a custom field").description("Returns `{ \"ok\": true }`."))
                .delete_with(remove, |op| {
                    op.id("deleteField")
                        .summary("Delete a custom field")
                        .description("Deletes the field and its values on every task. Returns `{ \"ok\": true }`.")
                }),
        )
}
