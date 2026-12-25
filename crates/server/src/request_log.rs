//! What this node logs about the requests it answers: the span every line of one request shares,
//! and the line an error answer leaves with its cause.

use std::error::Error;
use std::fmt;

use axum::extract::Request;
use axum::http::StatusCode;
use uuid::Uuid;

/// The span of one request. It is at `ERROR` so that a line keeps its request id at any log level, and
/// holds the path alone because `/ws/*` carries the session token in the query.
pub(crate) fn request_span(request: &Request) -> tracing::Span {
    tracing::error_span!(
        "request",
        request_id = %Uuid::new_v4(),
        method = %request.method(),
        path = %request.uri().path(),
    )
}

/// An error and every `source()` behind it, joined by `": "`. Built on `Display` only: sqlx's
/// `Debug` can hold row values.
pub(crate) struct ErrorChain<'a>(pub(crate) &'a dyn Error);

impl fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(err) = source {
            write!(f, ": {err}")?;
            source = err.source();
        }
        Ok(())
    }
}

/// Logs an error answer: a 5xx at `ERROR`, a 4xx at `DEBUG`. `error` is formatted only when that
/// level is enabled.
pub(crate) fn log_error_response(status: StatusCode, code: &str, error: impl fmt::Display) {
    if status.is_server_error() {
        tracing::error!(status = status.as_u16(), code, %error, "request failed");
    } else if status.is_client_error() {
        tracing::debug!(status = status.as_u16(), code, %error, "request refused");
    }
}
