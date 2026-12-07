use std::sync::Arc;

use aide::axum::ApiRouter;
use axum::Json;
use axum::extract::Path;
use axum::routing::get;
use libsql::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::User;
use crate::util::{Res, all, bad, exec, one, uuid};
use crate::{App, St};

#[derive(Serialize, Deserialize)]
pub struct Item {
    id: String,
    name: String,
    note: String,
    created: i64,
}

pub async fn list(app: St, user: User) -> Res<Json<Vec<Item>>> {
    user.need_pin()?;
    let rows = all(
        &app.db,
        "SELECT id, name, note, created FROM vault WHERE user_id = ?1 ORDER BY name",
        params![user.id.as_str()],
    )
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct Sealed {
    value: String,
}

pub async fn reveal(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    user.need_pin()?;
    let s: Sealed = one(&app.db, "SELECT value FROM vault WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "value": app.crypto.open(&s.value)? })))
}

#[derive(Deserialize)]
pub struct CreateReq {
    name: String,
    value: String,
    #[serde(default)]
    note: String,
}

pub async fn create(app: St, user: User, Json(r): Json<CreateReq>) -> Res<Json<Value>> {
    user.need_pin()?;
    if r.name.trim().is_empty() || r.value.is_empty() {
        return Err(bad("Name and value are required"));
    }
    app.db
        .execute(
            "INSERT INTO vault (id, user_id, name, value, note) VALUES (?5, ?1, ?2, ?3, ?4)",
            params![user.id.as_str(), r.name.trim(), app.crypto.seal(&r.value), r.note, uuid()],
        )
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    user.need_pin()?;
    exec(&app.db, "DELETE FROM vault WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

pub fn routes() -> ApiRouter<Arc<App>> {
    ApiRouter::new()
        .route("/api/vault", get(list).post(create))
        .route("/api/vault/{id}", get(reveal).delete(remove))
}
