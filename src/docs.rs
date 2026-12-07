use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::openapi::{OpenApi, SecurityScheme, Server};
use aide::scalar::Scalar;
use axum::http::header;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use schemars::JsonSchema;
use serde_json::{Value, json};

use crate::App;

const GUIDE: &str = include_str!("docs.md");
const METHODS: [&str; 5] = ["get", "put", "post", "delete", "patch"];

#[derive(JsonSchema)]
#[expect(dead_code, reason = "describes the error body for the generated docs only")]
struct ErrorBody {
    error: String,
}

pub fn finish(api: ApiRouter<Arc<App>>, server_url: &str, base: &str) -> Router<Arc<App>> {
    let mut spec = OpenApi::default();
    let router = api.finish_api_with(&mut spec, |t| {
        t.title("RustKeep API")
            .version(env!("CARGO_PKG_VERSION"))
            .description(GUIDE)
            .server(Server { url: server_url.to_owned(), ..Server::default() })
            .security_scheme(
                "ApiKey",
                SecurityScheme::Http {
                    scheme: "bearer".into(),
                    bearer_format: Some("rk_...".into()),
                    description: Some("An API key created on the account page.".into()),
                    extensions: Default::default(),
                },
            )
            .security_requirement("ApiKey")
            .default_response_with::<Json<ErrorBody>, _>(|r| r.description("The request failed, `error` says why."))
    });
    let mut spec = serde_json::to_value(&spec).expect("serialize OpenAPI spec");
    complete_paths(&mut spec);
    let spec = spec.to_string();
    let page = Scalar::new(format!("{base}/api/openapi.json"))
        .with_title("RustKeep API")
        .html()
        .replace("var(--system-fonts)", "system-ui, sans-serif")
        .replacen(
            "</head>",
            &format!(r#"<link rel="icon" href="{base}/favicon.ico" sizes="32x32" /><link rel="icon" href="{base}/favicon.svg" type="image/svg+xml" /></head>"#),
            1,
        );
    router
        .route("/api/openapi.json", get(move || std::future::ready(([(header::CONTENT_TYPE, "application/json")], spec.clone()).into_response())))
        .route("/api/docs", get(move || std::future::ready(Html(page.clone()))))
}

fn complete_paths(spec: &mut Value) {
    let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) else { return };
    for (path, item) in paths.iter_mut() {
        let names = path_params(path);
        let tag = tag_for(path);
        let operations = item.as_object_mut().into_iter().flat_map(|m| m.iter_mut()).filter(|(method, _)| METHODS.contains(&method.as_str()));
        for (_, operation) in operations {
            operation["tags"] = json!([tag]);
            add_missing_params(operation, &names);
        }
    }
}

fn path_params(path: &str) -> Vec<&str> {
    path.split('/').filter_map(|s| s.strip_prefix('{')?.strip_suffix('}')).collect()
}

fn add_missing_params(operation: &mut Value, names: &[&str]) {
    let params = operation.as_object_mut().map(|o| o.entry("parameters").or_insert_with(|| json!([])));
    let Some(params) = params.and_then(Value::as_array_mut) else { return };
    for name in names {
        if !params.iter().any(|p| p["in"] == "path" && p["name"] == *name) {
            params.push(json!({ "in": "path", "name": name, "required": true, "schema": { "type": "string" } }));
        }
    }
}

fn tag_for(path: &str) -> &'static str {
    match path.split('/').nth(2).unwrap_or_default() {
        "me" => "Account",
        "dashboard" => "Dashboard",
        "notes" => "Notes",
        "files" | "folders" => "Files",
        "upload-links" => "Upload links",
        "sites" => "Sites",
        "reminders" => "Reminders",
        "calendar" | "events" => "Calendar",
        _ => "Projects",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_path_params_are_added_once() {
        let mut spec = json!({ "paths": { "/api/notes/{id}/action/{action}": { "post": { "parameters": [
            { "in": "path", "name": "id", "required": true, "schema": { "type": "string" } }
        ] } } } });
        complete_paths(&mut spec);
        let op = &spec["paths"]["/api/notes/{id}/action/{action}"]["post"];
        let names: Vec<&str> = op["parameters"].as_array().expect("parameters").iter().filter_map(|p| p["name"].as_str()).collect();
        assert_eq!(names, ["id", "action"]);
        assert_eq!(op["tags"], json!(["Notes"]));
    }
}
