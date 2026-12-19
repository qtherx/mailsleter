use axum::{
    extract::Request,
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use tower_sessions::Session;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct UserId(pub Uuid);

pub async fn reject_anonymous_users(
    session: Session,
    mut request: Request,
    next: Next,
) -> Response {
    match session.get::<Uuid>("user_id").await {
        Ok(Some(user_id)) => {
            // Store UserId in request extensions so downstream handlers can access it!
            request.extensions_mut().insert(UserId(user_id));
            next.run(request).await
        }
        _ => Redirect::to("/login").into_response(),
    }
}
