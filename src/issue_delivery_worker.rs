use std::time::Duration;

use sqlx::{Executor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::domain::SubscriberEmail;
use crate::email_client::EmailClient;

pub enum ExecutionOutcome {
    TaskCompleted,
    EmptyQueue,
}

struct NewsletterIssue {
    title: String,
    text_content: String,
    html_content: String,
}

pub async fn run_worker_until_stopped(
    pool: PgPool,
    email_client: EmailClient,
) -> Result<(), anyhow::Error> {
    loop {
        match try_execute_task(&pool, &email_client).await {
            Ok(ExecutionOutcome::EmptyQueue) => {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) => {
                tracing::error!(error.cause_chain = ?e, "Error delivering newsletter issue");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(ExecutionOutcome::TaskCompleted) => {}
        }
    }
}

#[tracing::instrument(skip_all)]
pub async fn try_execute_task(
    pool: &PgPool,
    email_client: &EmailClient,
) -> Result<ExecutionOutcome, anyhow::Error> {
    let mut transaction = pool.begin().await?;

    let Some((issue_id, email)) = dequeue_task(&mut transaction).await? else {
        return Ok(ExecutionOutcome::EmptyQueue);
    };

    match SubscriberEmail::parse(email.clone()) {
        Ok(recipient) => {
            let issue = get_issue(pool, issue_id).await?;
            if let Err(e) = email_client
                .send_email(
                    &recipient,
                    &issue.title,
                    &issue.html_content,
                    &issue.text_content,
                )
                .await
            {
                tracing::error!(
                    error.cause_chain = ?e,
                    "Failed to deliver issue to a confirmed subscriber. Skipping."
                );
            }
        }
        Err(e) => {
            tracing::error!(
                error.cause_chain = ?e,
                "Skipping a confirmed subscriber. Their stored contact details are invalid"
            );
        }
    }

    delete_task(&mut transaction, issue_id, &email).await?;
    transaction.commit().await?;

    Ok(ExecutionOutcome::TaskCompleted)
}

#[tracing::instrument(skip_all)]
async fn dequeue_task(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        r#"
        SELECT newsletter_issue_id, subscriber_email
        FROM issue_delivery_queue
        FOR UPDATE
        SKIP LOCKED
        LIMIT 1
        "#,
    )
    .fetch_optional(&mut **transaction)
    .await?;

    Ok(row)
}

#[tracing::instrument(skip_all)]
async fn delete_task(
    transaction: &mut Transaction<'_, Postgres>,
    issue_id: Uuid,
    email: &str,
) -> Result<(), sqlx::Error> {
    let query = sqlx::query(
        r#"
        DELETE FROM issue_delivery_queue
        WHERE
            newsletter_issue_id = $1 AND
            subscriber_email = $2
        "#,
    )
    .bind(issue_id)
    .bind(email);

    transaction.execute(query).await?;
    Ok(())
}

#[tracing::instrument(skip_all)]
async fn get_issue(pool: &PgPool, issue_id: Uuid) -> Result<NewsletterIssue, sqlx::Error> {
    let (title, text_content, html_content): (String, String, String) = sqlx::query_as(
        r#"
        SELECT title, text_content, html_content
        FROM newsletter_issues
        WHERE newsletter_issue_id = $1
        "#,
    )
    .bind(issue_id)
    .fetch_one(pool)
    .await?;

    Ok(NewsletterIssue {
        title,
        text_content,
        html_content,
    })
}
