//! The inbound webhook start route (the PHP `WebhookController`), mounted by the host.

use laravel::axum::http::{self, HeaderMap};
use laravel::http::Response;
use laravel::routing::{Params, Router};
use serde_json::{Value, json};

use crate::config::WorkflowsConfig;
use crate::handles::workflows;
use crate::support::{PhpJson, php_json};

/// The route's name, as the PHP twin names it.
pub const ROUTE: &str = "workflows.webhooks.start";

/// Mounts `POST {prefix}/hooks/{hook}` (`WORKFLOWS_WEBHOOKS_PREFIX`) when
/// `WORKFLOWS_WEBHOOKS_ENABLED` is on. Mount it inside a group whose middleware verifies the
/// sender's signature: the route trusts every request that reaches it. Routes are built before
/// the app runs, so it reads the settings from the configuration `with_routing` hands over.
///
/// ```no_run
/// laravel::Application::configure().with_routing(|routing, config| {
///     routing.api(workflows_for_rust_laravel::http::routes(config));
/// });
/// ```
pub fn routes(config: &laravel::config::Config) -> impl FnOnce(&mut Router) + 'static {
    let settings = config.section::<WorkflowsConfig>().clone();
    move |route| mount(route, &settings)
}

fn mount(route: &mut Router, config: &WorkflowsConfig) {
    if !config.webhooks_enabled {
        return;
    }
    let prefix = config.webhooks_prefix.trim().trim_matches('/').to_owned();
    let path = if prefix.is_empty() {
        "/hooks/{hook}".to_owned()
    } else {
        format!("/{prefix}/hooks/{{hook}}")
    };
    route.post(&path, start);
}

fn respond(status: u16, body: &Value, headers: &[(&str, &str)]) -> Response {
    let mut builder = http::Response::builder()
        .status(status)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    match builder.body(php_json(body, PhpJson::DEFAULT).into()) {
        Ok(response) => Response::from_http(response),
        Err(_) => Response::from_http(http::Response::new(String::new().into())),
    }
}

fn headers_of(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect()
}

/// The handler: 202 `{instance, created}`, 429 + `Retry-After` when refused, 413 over the body
/// cap, 422 for a body that isn't a JSON object, 404 for an unknown or inactive hook.
///
/// # Errors
///
/// A database or queue failure (every refusal is a response).
pub async fn start(
    Params(hook): Params<String>,
    request: laravel::axum::extract::Request,
) -> laravel::Result<Response> {
    let limit = WorkflowsConfig::current().webhooks_max_bytes.get();
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let (parts, body) = request.into_parts();
    // One byte over the cap tells "too large" from "exactly at the cap".
    let Ok(body) = laravel::axum::body::to_bytes(body, limit.saturating_add(1)).await else {
        return Ok(respond(413, &json!({ "code": "payload_too_large" }), &[]));
    };
    if body.len() > limit {
        return Ok(respond(413, &json!({ "code": "payload_too_large" }), &[]));
    }
    let payload = match crate::php::json_decode(&body, 512) {
        Ok(Value::Object(members)) => members,
        Ok(Value::Array(items)) if items.is_empty() => serde_json::Map::new(),
        _ => return Ok(respond(422, &json!({ "code": "invalid_payload" }), &[])),
    };
    let result = match workflows()
        .await
        .triggers()
        .webhook(hook, payload, headers_of(&parts.headers))
        .await
    {
        Ok(result) => result,
        Err(error) => {
            let code = error.code();
            let status = match code {
                "definition_not_active" | "unknown_definition" | "subject_owner_mismatch" => 404,
                _ => error.status(),
            };
            return Ok(respond(
                status,
                &json!({ "code": code, "message": error.to_string() }),
                &[],
            ));
        }
    };
    if let Some(refused) = &result.refused {
        let instance = result.instance.as_ref();
        return Ok(respond(
            429,
            &json!({
                "code": refused,
                "message": instance.and_then(|instance| instance.failure_message.clone()),
                "instance": instance.map(|instance| instance.ulid.clone()),
                "created": false,
            }),
            &[("Retry-After", "60")],
        ));
    }
    Ok(respond(
        202,
        &json!({ "instance": result.instance.as_ref().map(|instance| instance.ulid.clone()), "created": result.created }),
        &[],
    ))
}
