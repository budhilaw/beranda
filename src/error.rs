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

#[cfg(test)]
mod tests {
    use super::*;

    fn note(err: AppError) -> (StatusCode, ErrorNote) {
        let res = err.into_response();
        (res.status(), res.extensions().get::<ErrorNote>().cloned().expect("every error carries a note for the page"))
    }

    #[test]
    fn each_error_has_a_status_and_words_for_the_visitor() {
        assert_eq!(note(AppError::NotFound).0, StatusCode::NOT_FOUND);
        assert_eq!(note(AppError::Forbidden).0, StatusCode::FORBIDDEN);
        assert_eq!(note(AppError::TooMany).0, StatusCode::TOO_MANY_REQUESTS);
        let (status, said) = note(AppError::BadRequest("Pick a file first.".into()));
        assert_eq!((status, said.detail.as_str()), (StatusCode::BAD_REQUEST, "Pick a file first."));
    }

    #[test]
    fn what_went_wrong_inside_never_reaches_the_page() {
        let causes: [AppError; 4] = [
            rusqlite::Error::InvalidQuery.into(),
            std::io::Error::other("disk at /srv/secret is full").into(),
            askama::Error::Custom("template broke".into()).into(),
            anyhow::anyhow!("token abc123 rejected").into(),
        ];
        for cause in causes {
            let (status, said) = note(cause);
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(said.title, "Something broke");
            assert!(!said.detail.contains("secret") && !said.detail.contains("abc123"));
        }
    }
}
