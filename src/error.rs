use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use r2d2_sqlite::rusqlite;

#[derive(Debug)]
pub enum AppError {
    NotFound,
    Forbidden,
    TooMany,
    BadRequest(String),
    Internal(anyhow::Error),
}

/// Left on the response so the outer layer can render a full error page around it.
#[derive(Clone)]
pub struct ErrorNote {
    pub title: &'static str,
    pub detail: String,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, title, detail) = match self {
            AppError::NotFound => (StatusCode::NOT_FOUND, "Page not found", "That address doesn't lead anywhere on this site.".to_string()),
            AppError::Forbidden => (StatusCode::FORBIDDEN, "Not allowed", "This request was refused.".to_string()),
            AppError::TooMany => (StatusCode::TOO_MANY_REQUESTS, "Too many attempts", "Wait a few minutes, then try again.".to_string()),
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, "That didn't work", msg),
            AppError::Internal(err) => {
                eprintln!("error: {err:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something broke",
                    "The server hit an error. Nothing was lost; try again in a moment.".to_string(),
                )
            }
        };
        let mut res = status.into_response();
        res.extensions_mut().insert(ErrorNote { title, detail });
        res
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<askama::Error> for AppError {
    fn from(e: askama::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e)
    }
}
