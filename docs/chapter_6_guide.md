# Chapter 6: Reject Invalid Subscribers #1 — Type-Driven Domain Modeling & Axum

In **Chapter 6**, the book shifts from infrastructure and plumbing to **core domain modeling, data integrity, and type-driven development**.

Coming from a Python background, this is where Rust's biggest paradigm shift occurs: moving away from runtime `if not valid: raise ValueError` checks scattered across functions, and adopting **"Parse, Don't Validate"** — making invalid states unrepresentable using Rust's type system.

---

## 1. High-Level Concepts & Python vs. Rust Paradigm Shift

| Concept | Python / Django / FastAPI | Rust / Axum (Type-Driven Development) |
| :--- | :--- | :--- |
| **Data Representation** | `str` passed everywhere; validated repeatedly in views, forms, and models. | **Newtypes**: `SubscriberName(String)` and `SubscriberEmail(String)`. Private inner fields; cannot be instantiated without passing validation. |
| **Validation Strategy** | Runtime validation with Pydantic/Django forms. An invalid string can still accidentally reach the database function. | **Parse, Don't Validate**: Once a `SubscriberName` exists, downstream functions (like DB inserts) can *guarantee* it is valid at compile time without re-checking. |
| **Conversion Trait** | Custom `.clean()` or Pydantic validator methods. | Standard library traits: `TryFrom<String>` or custom `.parse()` returning `Result<T, Error>`. |
| **Error Handling in Handlers** | `try / except` or global exception handlers. | Returning `Result<impl IntoResponse, impl IntoResponse>` or custom error enums implementing `IntoResponse`. |
| **Testing Invariants** | Hardcoded unit test assertions (`self.assertEqual(...)`). | **Property-Based Testing** using `quickcheck` or `proptest` + `fake` crate to generate thousands of random strings. |

---

## 2. Chapter 6 Architecture

```mermaid
flowchart TD
    Req["POST /subscriptions<br>(name='   ' & email='bad-email')"] --> Extractor["Axum Form Extractor<br>(Deserializes into raw FormData)"]
    Extractor --> Handler["subscribe Handler"]
    Handler --> TryFrom["TryFrom::try_from(FormData)<br>(Validates invariants into Domain types)"]
    
    subgraph Domain ["Domain Layer (src/domain/)"]
        TryFrom --> SName["SubscriberName::parse(name)<br>(rejects empty, >256 chars, forbidden chars)"]
        TryFrom --> SEmail["SubscriberEmail::parse(email)<br>(validated by validator crate)"]
        SName --> NewSub["NewSubscriber { email, name }"]
        SEmail --> NewSub
    end

    TryFrom -- "Err(String)" --> Resp400["Early Return 400 Bad Request<br>(Invalid subscriber details)"]
    NewSub -- "Ok(NewSubscriber)" --> DB["insert_subscriber(&pool, &new_subscriber)<br>(Guaranteed valid! Zero defensive checks needed)"]
    DB --> Resp200["Return 200 OK"]
```

---

## 3. Step-by-Step Implementation

### Step 1: Defining Newtypes with Invariants (`src/domain/subscriber_name.rs`)

A `SubscriberName` wraps a `String`, but its inner field is private. The **only** way to construct it is via `SubscriberName::parse`.

```rust
// src/domain/subscriber_name.rs
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug)]
pub struct SubscriberName(String);

impl SubscriberName {
    /// Returns an instance of `SubscriberName` if the input satisfies all validation constraints.
    pub fn parse(s: String) -> Result<SubscriberName, String> {
        let is_empty_or_whitespace = s.trim().is_empty();
        // A grapheme is what humans perceive as a single character (handles emojis, accents properly)
        let is_too_long = s.graphemes(true).count() > 256;

        let forbidden_characters = ['/', '(', ')', '"', '<', '>', '\\', '{', '}'];
        let contains_forbidden_characters = s.chars().any(|g| forbidden_characters.contains(&g));

        if is_empty_or_whitespace || is_too_long || contains_forbidden_characters {
            Err(format!("{} is not a valid subscriber name.", s))
        } else {
            Ok(Self(s))
        }
    }
}

// Allows borrowing the inner string without exposing mutable or constructor access
impl AsRef<str> for SubscriberName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
```

---

### Step 2: Defining `SubscriberEmail` with Property-Based Testing (`src/domain/subscriber_email.rs`)

We validate email formats using the `validator` crate and test it with `fake` and `quickcheck`:

```rust
// src/domain/subscriber_email.rs
use validator::ValidateEmail;

#[derive(Debug, Clone)]
pub struct SubscriberEmail(String);

impl SubscriberEmail {
    pub fn parse(s: String) -> Result<SubscriberEmail, String> {
        if s.validate_email() {
            Ok(Self(s))
        } else {
            Err(format!("{} is not a valid subscriber email.", s))
        }
    }
}

impl AsRef<str> for SubscriberEmail {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::SubscriberEmail;
    use claims::assert_err;
    use fake::faker::internet::en::SafeEmail;
    use fake::Fake;

    #[test]
    fn empty_string_is_rejected() {
        let email = "".to_string();
        assert_err!(SubscriberEmail::parse(email));
    }

    #[test]
    fn email_missing_at_symbol_is_rejected() {
        let email = "ursuladomain.com".to_string();
        assert_err!(SubscriberEmail::parse(email));
    }

    // Property-based testing: Generate random valid emails using fake + quickcheck
    #[derive(Debug, Clone)]
    struct ValidEmailFixture(pub String);

    impl quickcheck::Arbitrary for ValidEmailFixture {
        fn arbitrary<G: quickcheck::Gen>(g: &mut G) -> Self {
            let email = SafeEmail().fake_with_rng(g);
            Self(email)
        }
    }

    #[quickcheck_macros::quickcheck]
    fn valid_emails_are_parsed_successfully(valid_email: ValidEmailFixture) -> bool {
        SubscriberEmail::parse(valid_email.0).is_ok()
    }
}
```

---

### Step 3: Composing the Domain Model (`src/domain/new_subscriber.rs`)

```rust
// src/domain/new_subscriber.rs
use crate::domain::{SubscriberEmail, SubscriberName};

pub struct NewSubscriber {
    pub email: SubscriberEmail,
    pub name: SubscriberName,
}
```

We implement `TryFrom` to bridge HTTP DTO (`FormData`) and Domain (`NewSubscriber`):

```rust
// src/domain/mod.rs
mod new_subscriber;
mod subscriber_email;
mod subscriber_name;

pub use new_subscriber::NewSubscriber;
pub use subscriber_email::SubscriberEmail;
pub use subscriber_name::SubscriberName;

use crate::routes::FormData;

impl TryFrom<FormData> for NewSubscriber {
    type Error = String;

    fn try_from(value: FormData) -> Result<Self, Self::Error> {
        let name = SubscriberName::parse(value.name)?;
        let email = SubscriberEmail::parse(value.email)?;
        Ok(Self { email, name })
    }
}
```

---

### Step 4: Updating the Axum Route Handler (`src/routes/subscriptions.rs`)

In Axum, when conversion fails, we return `StatusCode::BAD_REQUEST`:

```rust
use axum::{
    extract::{State, Form},
    http::StatusCode,
    response::IntoResponse,
};
use sqlx::PgPool;
use uuid::Uuid;
use chrono::Utc;
use crate::domain::NewSubscriber;

#[derive(serde::Deserialize)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

#[tracing::instrument(
    name = "Adding a new subscriber",
    skip(form, pool),
    fields(
        subscriber_email = %form.email,
        subscriber_name = %form.name
    )
)]
pub async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> impl IntoResponse {
    // 1. Parse raw FormData into strongly-typed NewSubscriber
    let new_subscriber: NewSubscriber = match form.try_into() {
        Ok(subscriber) => subscriber,
        Err(_) => return StatusCode::BAD_REQUEST, // Rejects empty/invalid details!
    };

    // 2. Persist to database (Zero validation needed here, types are guaranteed valid)
    match insert_subscriber(&pool, &new_subscriber).await {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[tracing::instrument(
    name = "Saving new subscriber details in the database",
    skip(new_subscriber, pool)
)]
pub async fn insert_subscriber(
    pool: &PgPool,
    new_subscriber: &NewSubscriber,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO subscriptions (id, email, name, subscribed_at)
        VALUES ($1, $2, $3, $4)
        "#,
        Uuid::new_v4(),
        new_subscriber.email.as_ref(), // Access via AsRef<str>
        new_subscriber.name.as_ref(),  // Access via AsRef<str>
        Utc::now()
    )
    .execute(pool)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;

    Ok(())
}
```

---

### Step 5: Integration Tests for Rejection (`tests/health_check.rs`)

We verify that our black-box integration tests catch both malformed forms AND semantically invalid fields:

```rust
#[tokio::test]
async fn subscribe_returns_a_400_when_fields_are_present_but_invalid() {
    let app = spawn_app().await;
    let client = reqwest::Client::new();

    let test_cases = vec![
        ("name=&email=ursula_le_guin%40gmail.com", "empty name"),
        ("name=Ursula&email=", "empty email"),
        ("name=Ursula&email=definitely-not-an-email", "invalid email"),
    ];

    for (body, description) in test_cases {
        let response = client
            .post(&format!("{}/subscriptions", &app.address))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .expect("Failed to execute request.");

        assert_eq!(
            400,
            response.status().as_u16(),
            "The API did not return a 400 Bad Request when the payload was {}.",
            description
        );
    }
}
```

---

## 4. Dependencies for Chapter 6

Add the following crates to [Cargo.toml](file:///home/samandar/Projects/p/mailsleter/Cargo.toml):

```toml
[dependencies]
unicode-segmentation = "1.12"
validator = "0.19"

[dev-dependencies]
claims = "0.7"
fake = "=2.9.2"
quickcheck = "1.0"
quickcheck_macros = "1.0"
```

---

## Summary
In Chapter 6, Axum acts as a clean outer shell. The core value of the chapter is in the **Domain layer**:
1. Wrapping primitives in **Newtypes** (`SubscriberName`, `SubscriberEmail`).
2. Keeping fields private and enforcing invariants through **Fallible Constructors** (`parse`).
3. Using **`TryFrom`** to separate HTTP request representations from validated domain models.
4. Using **Property-Based Testing** with `quickcheck` and `fake` to test edge cases systematically.
