use axum::Json;
use axum::extract::Path;
use axum::http::{HeaderMap, Method, StatusCode, header};
use libsql::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::{User, unix_now};
use crate::util::{Res, all, bad, digest, err, exec, one, token, uuid, verify};
use crate::{App, St};

const PREFIX: &str = "rk_";
const LAST_USED_GRANULARITY: i64 = 60;
const NAME_MAX: usize = 100;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Write,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Write => "write",
        }
    }
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let key = headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")?.trim();
    key.starts_with(PREFIX).then_some(key)
}

#[derive(Deserialize)]
struct KeyRow {
    id: String,
    user_id: String,
    scope: String,
    last_used: Option<i64>,
}

pub async fn user_for_key(app: &App, key: &str, method: &Method) -> Res<String> {
    let rejected = || err(StatusCode::UNAUTHORIZED, "Invalid or expired API key");
    let row: KeyRow = all(
        &app.db,
        "SELECT id, user_id, scope, last_used FROM api_keys WHERE hash = ?1 AND (expires IS NULL OR expires > unixepoch())",
        params![digest(key)],
    )
    .await?
    .pop()
    .ok_or_else(rejected)?;
    let reading = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !reading && row.scope != Scope::Write.as_str() {
        return Err(err(StatusCode::FORBIDDEN, "This API key is read-only"));
    }
    if row.last_used.unwrap_or(0) < unix_now() - LAST_USED_GRANULARITY {
        app.db.execute("UPDATE api_keys SET last_used = unixepoch() WHERE id = ?1", params![row.id]).await?;
    }
    Ok(row.user_id)
}

#[derive(Serialize, Deserialize)]
pub struct Key {
    id: String,
    name: String,
    prefix: String,
    scope: String,
    expires: Option<i64>,
    last_used: Option<i64>,
    created: i64,
}

pub async fn list(app: St, user: User) -> Res<Json<Vec<Key>>> {
    user.session()?;
    let rows = all(
        &app.db,
        "SELECT id, name, prefix, scope, expires, last_used, created FROM api_keys WHERE user_id = ?1 ORDER BY created DESC",
        params![user.id.as_str()],
    )
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct CreateReq {
    name: String,
    scope: Scope,
    expires: Option<i64>,
    password: String,
}

#[derive(Deserialize)]
struct PasswordRow {
    pass: String,
}

pub async fn create(app: St, user: User, Json(r): Json<CreateReq>) -> Res<Json<Value>> {
    user.session()?;
    let name = r.name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(bad("Give the key a name of up to 100 characters"));
    }
    if r.expires.is_some_and(|e| e <= unix_now()) {
        return Err(bad("Expiry must be in the future"));
    }
    let row: PasswordRow = one(&app.db, "SELECT pass FROM users WHERE id = ?1", params![user.id.as_str()]).await?;
    if !verify(&r.password, &row.pass) {
        return Err(err(StatusCode::UNAUTHORIZED, "Wrong password"));
    }
    let key = format!("{PREFIX}{}", token());
    let id = uuid();
    app.db
        .execute(
            "INSERT INTO api_keys (id, user_id, name, prefix, hash, scope, expires) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id.as_str(), user.id.as_str(), name, &key[..PREFIX.len() + 8], digest(&key), r.scope.as_str(), r.expires],
        )
        .await?;
    Ok(Json(json!({ "id": id, "key": key })))
}

pub async fn remove(app: St, user: User, Path(id): Path<String>) -> Res<Json<Value>> {
    user.session()?;
    exec(&app.db, "DELETE FROM api_keys WHERE id = ?1 AND user_id = ?2", params![id.as_str(), user.id.as_str()]).await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_str(value).expect("header value"));
        h
    }

    #[test]
    fn bearer_accepts_only_rustkeep_keys() {
        assert_eq!(bearer(&headers("Bearer rk_abc")), Some("rk_abc"));
        assert_eq!(bearer(&headers("Bearer other")), None);
        assert_eq!(bearer(&headers("Basic rk_abc")), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}
