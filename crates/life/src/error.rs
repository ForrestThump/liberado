//! Error types for the life domain service.

use thiserror::Error;

/// Typed errors mapped cleanly to HTTP status codes and MCP JSON-RPC errors.
#[derive(Debug, Error)]
pub enum LifeError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Internal(String),
}

pub type LifeResult<T> = Result<T, LifeError>;

impl From<liberado_vault::VaultError> for LifeError {
    fn from(err: liberado_vault::VaultError) -> Self {
        match err {
            liberado_vault::VaultError::Conflict(msg) => Self::Conflict(msg),
            liberado_vault::VaultError::PathTraversal(msg) => Self::BadRequest(msg),
            liberado_vault::VaultError::Backend(msg) => Self::Internal(msg),
        }
    }
}

impl From<liberado_outbox::Error> for LifeError {
    fn from(err: liberado_outbox::Error) -> Self {
        match err {
            liberado_outbox::Error::Invalid(msg) => Self::BadRequest(msg),
            liberado_outbox::Error::NotFound(msg) => Self::NotFound(msg),
            other => Self::Internal(other.to_string()),
        }
    }
}
