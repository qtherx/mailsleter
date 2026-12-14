use crate::{
    domain::NewSubscriber, email_client::EmailClient, errors::SubscribeError, startup::AppState,
};
use anyhow::Context;
use axum::{Form, extract::State, http::StatusCode};
use rand::Rng;
use serde::Deserialize;
use sqlx::{self, Postgres, Transaction, types::time};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Deserialize, ToSchema)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

#[utoipa::path(
    post,
    path = "/subscriptions",
    tag = "subscriptions",
    request_body(content = FormData, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "Subscriber created successfully"),
        (status = 400, description = "Invalid input"),
        (status = 500, description = "Internal server error")
    )
)]
#[tracing::instrument(
    name = "Adding a new subscriber",
    skip(form, state),
    fields(
        subscriber_email = %form.email,
        subscriber_name = %form.name
    )
)]
pub async fn subscribe(
    State(state): State<AppState>,
    Form(form): Form<FormData>,
) -> Result<StatusCode, SubscribeError> {
    let new_subscriber = form.try_into().map_err(SubscribeError::ValidationError)?;

    let mut txn = state
        .db_pool
        .begin()
        .await
        .context("Failed to acquire a postgres conn from pool")?;

    let subscriber_id = insert_subscriber(&mut txn, &new_subscriber)
        .await
        .context("Failed to insert new subscriber in db")?;

    let subscription_token = generate_subscription_token();
    insert_token(&mut txn, subscriber_id, &subscription_token)
        .await
        .context("Failed to store confirmation token for subscriber")?;

    txn.commit()
        .await
        .context("Failed to commit SQL transaction to store a new subscriber")?;

    send_confirmation_email(
        &state.email_client,
        new_subscriber,
        &state.base_url,
        &subscription_token,
    )
    .await
    .context("Failed to send a confirmation email.")?;

    Ok(StatusCode::OK)
}

fn generate_subscription_token() -> String {
    let mut rng = rand::rng();
    std::iter::repeat_with(|| rng.sample(rand::distr::Alphanumeric))
        .map(char::from)
        .take(25)
        .collect()
}

#[tracing::instrument(
    name = "Saving new subscriber details in the database",
    skip(new_subscriber, txn)
)]
pub async fn insert_subscriber(
    txn: &mut Transaction<'_, Postgres>,
    new_subscriber: &NewSubscriber,
) -> Result<Uuid, sqlx::Error> {
    let record = sqlx::query!(
        r#"INSERT INTO subscriptions (id, email, name, status, subscribed_at) VALUES ($1, $2, $3, 'pending_confirmation', $4) RETURNING id"#,
        Uuid::now_v7(),
        new_subscriber.email.as_ref(),
        new_subscriber.name.as_ref(),
        time::OffsetDateTime::now_utc()
    )
    .fetch_one(&mut **txn)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;
    Ok(record.id)
}

#[tracing::instrument(name = "Saving new subscriber details in the database", skip(txn))]
pub async fn insert_token(
    txn: &mut Transaction<'_, Postgres>,
    subscriber_id: Uuid,
    subscriber_token: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO subscription_tokens (subscription_token, subscriber_id) VALUES ($1, $2)"#,
        subscriber_token,
        subscriber_id
    )
    .execute(&mut **txn)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;

    Ok(())
}

#[tracing::instrument(
    name = "Send a confirmation email to a new subscriber",
    skip(email_client, new_subscriber, base_url, subscription_token)
)]
async fn send_confirmation_email(
    email_client: &EmailClient,
    new_subscriber: NewSubscriber,
    base_url: &str,
    subscription_token: &str,
) -> Result<(), reqwest::Error> {
    let confirm_link = format!(
        "{}/subscriptions/confirm?subscription_token={}",
        base_url, subscription_token
    );
    let plain_body = format!(
        "Welcome to our newsletter!\nVisit {} to confirm your subscription.",
        confirm_link
    );
    let html_body = format!(
        "Welcome to our newsletter!<br />\
        Click <a href=\"{}\">here</a> to confirm your subscription.",
        confirm_link
    );
    email_client
        .send_email(&new_subscriber.email, "Welcome!", &html_body, &plain_body)
        .await?;

    Ok(())
}
