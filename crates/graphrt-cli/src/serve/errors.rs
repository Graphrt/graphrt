//! JSON error responses shared by every handler.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use graphrt_core::store::StoreError;

/// `{"error": message, "type": kind, "status": code}` with `status`.
pub(crate) fn error_response(status: StatusCode, message: &str) -> Response {
    #[cfg(not(feature = "json-errors"))]
    let body = serde_json::json!({ "error": message });
    #[cfg(feature = "json-errors")]
    let body = serde_json::json!({ "error": message, "type": error_type(status, None), "status": status.as_u16() });
    (status, Json(body)).into_response()
}

pub(crate) fn store_error(e: &StoreError) -> Response {
    let status = match e {
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) | StoreError::Precondition(_) => StatusCode::CONFLICT,
        StoreError::InvalidId(_) => StatusCode::BAD_REQUEST,
        _ => {
            // I/O and corruption errors name server paths: log them, answer generically.
            eprintln!("run store error: {e}");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "run store error (details in the server log)");
        }
    };
    error_response(status, &e.to_string())
}

#[cfg(feature = "json-errors")]
/// The `type` of an error answer: the kind a handler named in `x-graphrt-error-kind`, else one word per status.
fn error_type(status: StatusCode, kind: Option<&str>) -> String {
    if let Some(kind) = kind.filter(|kind| !kind.is_empty()) {
        return kind.to_owned();
    }
    match status.as_u16() {
        400 => "invalid_request",
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        405 => "method_not_allowed",
        409 => "conflict",
        410 => "gone",
        413 => "payload_too_large",
        415 => "unsupported_media_type",
        422 => "unprocessable_entity",
        429 => "rate_limited",
        500 => "internal_error",
        502 => "bad_gateway",
        503 => "unavailable",
        504 => "timeout",
        _ if status.is_server_error() => "server_error",
        _ => "invalid_request",
    }
    .to_owned()
}

#[cfg(feature = "json-errors")]
/// Outermost layer of the API: every answer with a status of 400 or more is JSON with one
/// envelope, `{"error": message, "type": kind, "status": code}`. Handlers that already answer
/// `{"error": ...}` get `type` and `status` added; answers that are not JSON (the plain text of
/// a body the extractors refuse, the empty `404` and `405` of the router, a body over the limit)
/// are wrapped. The probes (`/healthz`, `/readyz`) and the gateway protocol (`/internal/`) keep their own answers.
pub(crate) async fn json_errors(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = request.uri().path();
    // The probes keep their plain words (`503 draining`) and the gateway protocol its own answers.
    let internal = path.starts_with("/internal/") || path == "/healthz" || path == "/readyz";
    let response = next.run(request).await;
    let status = response.status();
    if internal || !(status.is_client_error() || status.is_server_error()) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
        return error_response(status, "the error answer was too large to read");
    };
    let is_json = parts
        .headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let mut envelope = match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(map)) if is_json && map.get("error").is_some_and(serde_json::Value::is_string) => {
            map
        }
        // Some other JSON shape: left as it is.
        Ok(_) if is_json => return Response::from_parts(parts, axum::body::Body::from(bytes)),
        _ => {
            let text = String::from_utf8_lossy(&bytes);
            let message = match text.trim() {
                "" => status.canonical_reason().unwrap_or("error").to_ascii_lowercase(),
                text => text.to_owned(),
            };
            serde_json::Map::from_iter([("error".to_owned(), serde_json::Value::String(message))])
        }
    };
    let kind = parts.headers.get("x-graphrt-error-kind").and_then(|value| value.to_str().ok());
    envelope.entry("type").or_insert_with(|| serde_json::Value::String(error_type(status, kind)));
    envelope.entry("status").or_insert_with(|| serde_json::Value::from(status.as_u16()));
    let body = serde_json::Value::Object(envelope).to_string();
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    parts.headers.remove(axum::http::header::CONTENT_ENCODING);
    parts.headers.insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/json"));
    Response::from_parts(parts, axum::body::Body::from(body))
}
