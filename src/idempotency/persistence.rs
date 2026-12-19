use axum::{
    body::to_bytes,
    http::{HeaderName, HeaderValue, StatusCode},
    response::Response,
};
use sqlx::{Executor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::IdempotencyKey;

#[derive(Debug, sqlx::Type)]
#[sqlx(type_name = "header_pair")]
struct HeaderPairRecord {
    name: String,
    value: Vec<u8>,
}

pub enum NextAction {
    StartProcessing(Transaction<'static, Postgres>),
    ReturnSavedResponse(Response),
}

pub async fn try_processing(
    pool: &PgPool,
    idempotency_key: &IdempotencyKey,
    user_id: Uuid,
) -> Result<NextAction, anyhow::Error> {
    let mut transaction = pool.begin().await?;

    let query = sqlx::query(
        r#"
        INSERT INTO idempotency (
            user_id,
            idempotency_key,
            created_at
        )
        VALUES ($1, $2, now())
        ON CONFLICT (user_id, idempotency_key) DO NOTHING
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key.as_ref());

    let n_inserted_rows = transaction.execute(query).await?.rows_affected();

    if n_inserted_rows > 0 {
        Ok(NextAction::StartProcessing(transaction))
    } else {
        let saved_response = get_saved_response(pool, idempotency_key, user_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Concurrent request in flight"))?;
        Ok(NextAction::ReturnSavedResponse(saved_response))
    }
}

pub async fn get_saved_response(
    pool: &PgPool,
    idempotency_key: &IdempotencyKey,
    user_id: Uuid,
) -> Result<Option<Response>, anyhow::Error> {
    let saved_response: Option<(i16, Vec<HeaderPairRecord>, Vec<u8>)> = sqlx::query_as(
        r#"
        SELECT
            response_status_code,
            response_headers,
            response_body
        FROM idempotency
        WHERE
            user_id = $1 AND
            idempotency_key = $2
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key.as_ref())
    .fetch_optional(pool)
    .await?;

    if let Some((status_code, headers, body)) = saved_response {
        let status_code = StatusCode::from_u16(status_code.try_into()?)?;
        let mut response = Response::builder().status(status_code);
        for HeaderPairRecord { name, value } in headers {
            let name = HeaderName::from_bytes(name.as_bytes())?;
            let value = HeaderValue::from_bytes(&value)?;
            response = response.header(name, value);
        }
        Ok(Some(response.body(body.into())?))
    } else {
        Ok(None)
    }
}

pub async fn save_response(
    mut transaction: Transaction<'static, Postgres>,
    idempotency_key: &IdempotencyKey,
    user_id: Uuid,
    http_response: Response,
) -> Result<Response, anyhow::Error> {
    let (parts, body) = http_response.into_parts();
    let body_bytes = to_bytes(body, 64 * 1024).await?;
    let status_code = parts.status.as_u16() as i16;

    let headers: Vec<HeaderPairRecord> = parts
        .headers
        .iter()
        .map(|(name, value)| HeaderPairRecord {
            name: name.as_str().to_owned(),
            value: value.as_bytes().to_owned(),
        })
        .collect();

    sqlx::query(
        r#"
        UPDATE idempotency
        SET
            response_status_code = $3,
            response_headers = $4,
            response_body = $5
        WHERE
            user_id = $1 AND
            idempotency_key = $2
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key.as_ref())
    .bind(status_code)
    .bind(headers)
    .bind(body_bytes.as_ref())
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;

    let reconstructed_response = Response::from_parts(parts, body_bytes.into());
    Ok(reconstructed_response)
}
