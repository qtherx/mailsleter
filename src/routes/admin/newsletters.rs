use axum::{
    Form,
    extract::{Extension, State},
    response::{Html, IntoResponse, Redirect},
};
use sqlx::{Executor, Postgres, Transaction};
use tower_sessions::Session;
use uuid::Uuid;

use crate::AppState;
use crate::auth::UserId;
use crate::idempotency::{IdempotencyKey, NextAction, save_response, try_processing};
use crate::routes::admin::AdminError;

#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct AdminNewsletterFormData {
    pub title: String,
    pub text_content: String,
    pub html_content: String,
    pub idempotency_key: String,
}

#[tracing::instrument(skip_all)]
async fn insert_newsletter_issue(
    transaction: &mut Transaction<'_, Postgres>,
    title: &str,
    text_content: &str,
    html_content: &str,
) -> Result<Uuid, sqlx::Error> {
    let newsletter_issue_id = Uuid::now_v7();
    let query = sqlx::query!(
        r#"
        INSERT INTO newsletter_issues (
            newsletter_issue_id,
            title,
            text_content,
            html_content,
            published_at
        )
        VALUES ($1, $2, $3, $4, now())
        "#,
        newsletter_issue_id,
        title,
        text_content,
        html_content
    );

    transaction.execute(query).await?;
    Ok(newsletter_issue_id)
}

#[tracing::instrument(skip_all)]
async fn enqueue_delivery_tasks(
    transaction: &mut Transaction<'_, Postgres>,
    newsletter_issue_id: Uuid,
) -> Result<(), sqlx::Error> {
    let query = sqlx::query!(
        r#"
        INSERT INTO issue_delivery_queue (
            newsletter_issue_id,
            subscriber_email
        )
        SELECT $1, email
        FROM subscriptions
        WHERE status = 'confirmed'
        "#,
        newsletter_issue_id
    );

    transaction.execute(query).await?;
    Ok(())
}

#[utoipa::path(
    get,
    path = "/newsletters",
    tag = "admin",
    responses(
        (status = 200, description = "Newsletter publish HTML form", content_type = "text/html"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn admin_publish_newsletter_form(session: Session) -> Result<Html<String>, AdminError> {
    let msg_html = match session
        .remove::<String>("flash")
        .await
        .map_err(|e| anyhow::anyhow!(e))?
    {
        Some(msg) => format!("<p><i>{msg}</i></p>"),
        None => String::new(),
    };
    let idempotency_key = Uuid::now_v7();

    Ok(Html(format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><title>Publish Newsletter Issue</title></head>
<body>
    {msg_html}
    <form action="/admin/newsletters" method="post">
        <label>Title <input type="text" name="title" placeholder="Enter the issue title"></label><br>
        <label>Plain text content <textarea name="text_content" placeholder="Enter the content in plain text"></textarea></label><br>
        <label>HTML content <textarea name="html_content" placeholder="Enter the content in HTML"></textarea></label><br>
        <input type="hidden" name="idempotency_key" value="{idempotency_key}">
        <button type="submit">Publish</button>
    </form>
    <p><a href="/admin/dashboard">&lt;- Back</a></p>
</body>
</html>"#
    )))
}

#[utoipa::path(
    post,
    path = "/newsletters",
    tag = "admin",
    request_body(content = AdminNewsletterFormData, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 303, description = "Newsletter enqueued; redirects to /admin/newsletters"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn admin_publish_newsletter(
    Extension(UserId(user_id)): Extension<UserId>,
    State(state): State<AppState>,
    Form(form): Form<AdminNewsletterFormData>,
) -> Result<impl IntoResponse, AdminError> {
    let idempotency_key: IdempotencyKey = form.idempotency_key.try_into()?;

    let mut transaction = match try_processing(&state.db_pool, &idempotency_key, user_id).await? {
        NextAction::StartProcessing(t) => t,
        NextAction::ReturnSavedResponse(saved_response) => {
            return Ok(saved_response);
        }
    };

    let issue_id = insert_newsletter_issue(
        &mut transaction,
        &form.title,
        &form.text_content,
        &form.html_content,
    )
    .await
    .map_err(|e| anyhow::anyhow!(e))?;

    enqueue_delivery_tasks(&mut transaction, issue_id)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;

    let response = Redirect::to("/admin/newsletters").into_response();
    let response = save_response(transaction, &idempotency_key, user_id, response).await?;

    Ok(response)
}
