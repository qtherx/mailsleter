// Cargo compiles every top-level `.rs` file directly inside `tests/` as a
// separate integration test binary (which slows down builds and duplicates
// one-time setup like tracing). Placing `main.rs` inside `tests/api/` groups
// all API tests into a single `api` test binary, while shared setup lives in
// `tests/common/mod.rs` (Cargo ignores subdirectories without a top-level `.rs`).

#[path = "../common/mod.rs"]
mod helpers;

mod health;
mod newsletters;
mod subscription_confirm;
mod subscriptions;
