//! Error types for the Asana client.

use std::time::Duration;

use serde::Deserialize;

/// One entry of Asana's `{"errors": [...]}` envelope.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AsanaErrorDetail {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub phrase: Option<String>,
}

/// Failures of the `/events` sync-token contract.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    /// Asana answered `412 Precondition Failed` and supplied a fresh token.
    ///
    /// The first `/events` call for a resource (no `sync` parameter) produces
    /// the same response as an expired token, so this is the normal way to
    /// establish a sync token, not an exceptional state.
    #[error("sync token invalid or expired; a fresh token was supplied")]
    TokenExpired { fresh_token: String },
}

/// Every failure mode of the Asana client.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// HTTP 401 — the personal access token is missing, revoked or invalid.
    /// The caller should clear credentials and return to the auth gate.
    #[error("Asana rejected the personal access token (HTTP 401)")]
    Unauthorized,

    /// HTTP 403 — the token is valid but not permitted for this resource.
    /// This must **not** clear credentials.
    #[error("not permitted: {message}")]
    Forbidden { message: String },

    /// HTTP 404 — the resource does not exist or is not visible.
    #[error("Asana resource not found (HTTP 404): {message}")]
    NotFound { message: String },

    /// HTTP 400/422 — the request was rejected as invalid.
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    /// HTTP 429 — retries exhausted.
    #[error("rate limited by Asana; retry after {retry_after:?}")]
    RateLimited { retry_after: Duration },

    /// HTTP 412 on `/events`.
    #[error(transparent)]
    Sync(#[from] SyncError),

    /// The response could not be interpreted.
    #[error("malformed Asana response: {message}")]
    Malformed { message: String },

    /// A non-2xx response that has no more specific mapping.
    #[error("Asana returned HTTP {status}: {errors:?}")]
    Asana {
        status: u16,
        errors: Vec<AsanaErrorDetail>,
    },

    /// Transport-level failure (DNS, TLS, timeout, connection reset).
    #[error(transparent)]
    Transport(#[from] reqwest::Error),
}

impl ApiError {
    /// Whether the operation is worth retrying by higher layers.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ApiError::Transport(_) | ApiError::RateLimited { .. } | ApiError::Asana { .. }
        )
    }

    /// Whether the stored PAT must be discarded.
    pub fn clears_credentials(&self) -> bool {
        matches!(self, ApiError::Unauthorized)
    }
}
