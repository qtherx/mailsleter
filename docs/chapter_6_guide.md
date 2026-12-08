# Chapter 6: Reject Invalid Subscribers #1 — Type-Driven Domain Modeling & Axum

This guide follows the exact progression of **Chapter 6 (Reject Invalid Subscribers #1)** in _Zero to Production in Rust_, adapted for **Axum + Type-Driven Development (2026 edition)**.

Instead of presenting the complete domain model all at once, we will build it incrementally—starting with a single newtype, then adding validation, then composing the domain, and finally integrating with Axum.

---

## 6.1–6.2 Core Paradigm Shift: Parse, Don't Validate

When coming from a Python background (Django, FastAPI), validation is typically runtime: you check data, raise errors, and hope nothing slips through. Rust's type system lets us make invalid states unrepresentable.

| Concept | Python / Django / FastAPI | Rust / Axum (Type-Driven) |
| :--- | :--- | :--- |
| **Data Representation** | `str` passed everywhere; validated repeatedly in views, forms, and models. | **Newtypes**: `SubscriberName(String)` and `SubscriberEmail(String)`. Private inner fields; cannot be instantiated without passing validation. |
| **Validation Strategy** | Runtime validation with Pydantic/Django forms. An invalid string can still accidentally reach the database function. | **Parse, Don't Validate**: Once a `SubscriberName` exists, downstream functions can *guarantee* it is valid at compile time without re-checking. |
| **Conversion Trait** | Custom `.clean()` or Pydantic validator methods. | Standard library traits: `TryFrom<String>` or custom `.parse()` returning `Result<T, Error>`. |
| **Error Handling in Handlers** | `try / except` or global exception handlers. | Returning `Result<impl IntoResponse, impl IntoResponse>` or custom error enums implementing `IntoResponse`. |
| **Testing Invariants** | Hardcoded unit test assertions (`self.assertEqual(...)`). | **Property-Based Testing** using `quickcheck` or `proptest` + `fake` crate to generate thousands of random strings. |

---

## 6.3 Step 1: First Newtype — `SubscriberName`

We start by wrapping `String` in a newtype. The inner field is private—the only way to construct it is via `SubscriberName::parse`.

```rust
// src/domain/subscriber_name.rs
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug)]
pub struct SubscriberName(String);

impl SubscriberName {
    /// Returns an instance of `SubscriberName` if the input satisfies basic constraints.
    pub fn parse(s: String) -> Result<SubscriberName, String> {
        // Step 1a: Reject empty or whitespace-only names
        let is_empty_or_whitespace = s.trim().is_empty();

        // Step 1b: Reject names longer than 256 graphemes (what humans perceive as characters)
        let is_too_long = s.graphemes(true).count() > 256;

        if is_empty_or_whitespace || is_too_long {
            Err(format!("{} is not a valid subscriber name.", s))
        } else {
            Ok(Self(s))
        }
    }
}

// Step 1c: Allow borrowing the inner string without exposing mutable access
impl AsRef<str> for SubscriberName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
```

**Why start here?** This is the foundation. Everything else builds on the idea that we can wrap a primitive and make invalid values impossible to create.

---

## 6.4 Step 2: Add Email Validation — `SubscriberEmail`

Now we add a second newtype for email, using the `validator` crate for property-based validation, and test it with `fake` + `quickcheck`.

```rust
// src/domain/subscriber_email.rs
use validator::ValidateEmail;

#[derive(Debug, Clone)]
pub struct SubscriberEmail(String);

impl SubscriberEmail {
    /// Returns an instance of `SubscriberEmail` if the input is a valid email.
    pub fn parse(s: String) -> Result<SubscriberEmail, String> {
        // Use the validator crate's built-in email validation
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

**Key takeaway:** We're separating concerns—`SubscriberName` handles length/character constraints, `SubscriberEmail` handles format validation. Each is independently testable.

---

## 6.5 Step 3: Compose the Domain — `NewSubscriber`

Now we combine both validated types into a single domain model. This is the "composition" step that brings `SubscriberName` and `SubscriberEmail` together.

```rust
// src/domain/new_subscriber.rs
use crate::domain::{SubscriberEmail, SubscriberName};

pub struct NewSubscriber {
    pub email: SubscriberEmail,
    pub name: SubscriberName,
}
```

**What this achieves:** The `NewSubscriber` struct carries *guaranteed-valid* data. Its fields are validated newtypes, not raw `String`s.

---

## 6.6 Step 4: Bridge HTTP → Domain with `TryFrom`

Axum hands us raw form data (`FormData`). We need a way to convert that into `NewSubscriber`. We implement `TryFrom` to make the conversion explicit and fallible.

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
        // Step 4a: Parse name into SubscriberName (rejects empty/long/forbidden chars)
        let name = SubscriberName::parse(value.name)?;

        // Step 4b: Parse email into SubscriberEmail (rejects invalid format)
        let email = SubscriberEmail::parse(value.email)?;

        // Step 4c: Compose the domain model
        Ok(Self { email, name })
    }
}
```

**Notice the `?` operator:** If either `parse` call fails, the entire `try_from` returns `Err` immediately—no partial construction, no invalid domain state.

---

## 6.7 Step 5: Update the Axum Route Handler

Now we update the `subscribe` handler to use the domain model. When `TryFrom::try_from` fails, we return `400 Bad Request` immediately.

```rust
use axum::{
    extract::{State, Form},
    http::StatusCode,
    response::IntoResponse,
};
use sqlx::PgPool;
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
    // Step 5a: Try to convert FormData into validated NewSubscriber
    let new_subscriber: NewSubscriber = match form.try_into() {
        Ok(subscriber) => subscriber,
        Err(_) => return StatusCode::BAD_REQUEST, // Invalid! Reject early.
    };

    // Step 5b: Persist to database—zero defensive validation needed, types are guaranteed valid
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
        uuid::Uuid::now_v7(),
        new_subscriber.email.as_ref(),
        new_subscriber.name.as_ref(),
        chrono::Utc::now()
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

**The key insight:** The handler no longer needs to validate email format or name length—that's the domain's job. The handler's job is just: "try to convert, if it fails return 400, otherwise persist."

---

## 6.8 Step 6: Integration Tests for Rejection

We verify the full black-box flow: that malformed forms produce `400 Bad Request`, and that valid forms succeed.

```rust
#[tokio::test]
async fn subscribe_returns_a_400_when_fields_are_present_but_invalid() {
    let app = spawn_app().await;
    let client = reqwest::Client::new();

    let test_cases = vec![
        ("name=&email=ursula_le_guin%40gmail.com", "empty name"),
        ("name=Ursula&email=", "empty email"),
        ("name=Ursula&email=definitely-not-an-email", "invalid email format"),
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

#[tokio::test]
async fn subscribe_returns_200_for_valid_inputs() {
    let app = spawn_app().await;
    let client = reqwest::Client::new();

    let response = client
        .post(&format!("{}/subscriptions", &app.address))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("name=Ursula%20Le%20Guin&email=ursula@gmail.com")
        .send()
        .await
        .expect("Failed to execute request.");

    assert_eq!(
        200,
        response.status().as_u16(),
        "A valid subscription should return 200 OK."
    );
}
```

**Test organization:** We have one test that verifies rejection of invalid inputs, and another that verifies acceptance of valid inputs. This is the black-box approach advocated in the book.

---

## 6.9 Dependencies for Chapter 6

Add the following crates to `[dependencies]` and `[dev-dependencies]` in `@docs/Cargo.toml`:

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

**Why these crates?**
- `unicode-segmentation`: For grapheme-counting in `SubscriberName::parse`
- `validator`: For email format validation in `SubscriberEmail::parse`
- `fake` + `quickcheck`: For property-based testing of edge cases

---

## 6.10 Summary

In Chapter 6, we rebuilt the subscriber creation flow using Rust's type system:

1. **Step 1** — Wrap `String` in `SubscriberName` with a fallible `parse` constructor
2. **Step 2** — Add `SubscriberEmail` with `validator` crate + `quickcheck`/`fake` property tests
3. **Step 3** — Compose both into `NewSubscriber` domain model
4. **Step 4** — Implement `TryFrom<FormData>` to bridge HTTP and domain
5. **Step 5** — Use the domain in the Axum handler; early `400` on conversion failure
6. **Step 6** — Integration tests confirming rejection of invalid inputs

The payoff: **Downstream code (the DB insert) can assume data is valid without re-checking.** The type system guarantees it. This is the essence of "Parse, Don't Validate."

---

## 6.11 Modernizing: Migrating from `chrono` to `time`

`chrono` is marked unmaintained (`RUSTSEC-2026-0543`). Since `sqlx::query!` natively supports `time` for `TIMESTAMPTZ` compile-time checking, `time` is the cleanest drop-in replacement.

### 1. Update `Cargo.toml`

Replace `"chrono"` with `"time"` in `sqlx`'s `features` list, and replace `chrono` with `time`:

```toml
[dependencies]
sqlx = { version = "0.9", features = [
    # ...
    "time",
] }
time = "0.3"
```

### 2. Update `src/routes/subscriptions.rs`

Replace `chrono::Utc::now()` with `time::OffsetDateTime::now_utc()`:

```rust
// Before (chrono)
use chrono::Utc;
// ...
Utc::now()

// After (time)
use time::OffsetDateTime;
// ...
OffsetDateTime::now_utc()
```

### 3. Verify

```bash
cargo test
cargo audit
```
