//! Converts [`ApiError`] into HTTP responses and stamps the request id on them.

use std::any::Any;

use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use spawn_api::{ApiError, ErrorCode};

/// An API error as an HTTP response (status from [`ErrorCode::http_status`]).
#[derive(Debug, Clone)]
pub struct WebError(pub ApiError);

impl From<ApiError> for WebError {
    fn from(err: ApiError) -> Self {
        Self(err)
    }
}

impl WebError {
    /// Generic internal error. The cause belongs in the server log, never in the response.
    #[must_use]
    pub fn internal() -> Self {
        Self(ApiError::new(ErrorCode::Internal, "internal server error"))
    }

    pub(crate) fn into_response_owned(self) -> Response {
        self.into_response()
    }

    pub(crate) fn into_response_with_retry_after(self, seconds: u64) -> Response {
        let mut response = self.into_response();
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        response
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code().http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, Json(&self.0)).into_response();
        // Kept so `attach_request_id` can re-render the body with the id.
        response.extensions_mut().insert(self.0);
        response
    }
}

pub(crate) async fn not_found() -> WebError {
    WebError(ApiError::new(ErrorCode::NotFound, "no such route"))
}

pub(crate) async fn method_not_allowed() -> WebError {
    WebError(ApiError::new(
        ErrorCode::MethodNotAllowed,
        "method not allowed for this route",
    ))
}

pub(crate) fn panic_response(_panic: Box<dyn Any + Send + 'static>) -> Response {
    tracing::error!("request handler panicked");
    WebError::internal().into_response()
}

/// Middleware: copies the `x-request-id` header into any error envelope body.
pub(crate) async fn attach_request_id(request: Request, next: Next) -> Response {
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let response = next.run(request).await;

    let Some(request_id) = request_id else {
        return response;
    };
    let Some(err) = response.extensions().get::<ApiError>() else {
        return response;
    };
    if err.error.request_id.is_some() {
        return response;
    }

    let err = err.clone().with_request_id(request_id);
    let Ok(body) = serde_json::to_vec(&err) else {
        return response;
    };
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.extensions.insert(err);
    Response::from_parts(parts, Body::from(body))
}
