use super::{Chrome, chrome};
use crate::{
    AppState,
    auth::{self, Owner},
    error::AppError,
    models::{self, Comment, CommentCounts},
    view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::OptionalExtension;
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/admin/comments", get(comments)).route("/admin/comments/{id}", post(moderate))
}

#[derive(Template)]
#[template(path = "admin/comments.html")]
struct CommentsPage {
    c: Chrome,
    status: &'static str,
    back: String,
    counts: CommentCounts,
    items: Vec<Comment>,
}

#[derive(Deserialize)]
struct StatusQuery {
    status: Option<String>,
    n: Option<String>,
}

async fn comments(Owner(who): Owner, State(app): State<AppState>, Query(q): Query<StatusQuery>) -> Result<Response, AppError> {
    let status = match q.status.as_deref() {
        Some("approved") => "approved",
        Some("rejected") => "rejected",
        _ => "pending",
    };
    let offset = app.site().utc_offset;
    let (items, counts) =
        app.db.run(move |c| Ok((models::comments_with_status(c, status, 200, offset)?, models::comment_counts(c)?))).await?;
    let back = format!("/admin/comments?status={status}");
    view::page(CommentsPage { c: chrome(&app, &who, "comments", q.n.as_deref()).await?, status, back, counts, items })
}

#[derive(Deserialize)]
struct ModerateInput {
    action: String,
    #[serde(default)]
    back: String,
}

async fn moderate(
    Owner(who): Owner,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Form(input): Form<ModerateInput>,
) -> Result<Response, AppError> {
    let (sql, outcome) = match input.action.as_str() {
        "approve" => ("UPDATE comments SET status = 'approved' WHERE id = ?1", "approved"),
        "reject" => ("UPDATE comments SET status = 'rejected' WHERE id = ?1", "rejected"),
        "delete" => ("DELETE FROM comments WHERE id = ?1", "deleted"),
        _ => return Err(AppError::BadRequest("Unknown action.".into())),
    };
    let author: Option<String> = app
        .db
        .run(move |c| {
            let author = c.query_row("SELECT author FROM comments WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            c.execute(sql, [id])?;
            Ok(author)
        })
        .await?;
    if let Some(author) = author {
        let event = match outcome {
            "approved" => "comment_approved",
            "rejected" => "comment_rejected",
            _ => "comment_deleted",
        };
        auth::record(&app, &who, event, &format!("From {author}")).await?;
    }
    let back = if input.back == "/admin" || input.back.starts_with("/admin/comments") { input.back } else { "/admin/comments".to_string() };
    let joiner = if back.contains('?') { '&' } else { '?' };
    Ok(Redirect::to(&format!("{back}{joiner}n={outcome}")).into_response())
}
