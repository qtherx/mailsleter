# Base Chef environment
FROM rust:1.99-slim-bookworm AS chef
RUN cargo install cargo-chef
WORKDIR /app

# Recipe Planner stage
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# Builder stage
FROM chef as builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY . .
ENV SQLX_OFFLINE=true
RUN cargo build --release --bin mailsleter

# Runtime Stage
FROM debian:bookworm-slim AS runtime

RUN apt-get update -y \
    && apt-get install -y --no-install-recommends openssl ca-certificates \
    && apt-get autoremove -y \
    && apt-get clean -y \
    && rm -rf /var/lib/apt/lists/*

RUN useradd -m -u 1000 appuser
USER appuser
WORKDIR /app

COPY --from=builder /app/target/release/mailsleter mailsleter
COPY config.toml config.toml

ENTRYPOINT ["./mailsleter"]
