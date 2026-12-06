# syntax=docker/dockerfile:1.7
# ==============================================================================
# Velo Personal Finance Backend — Multi-Stage Distroless Dockerfile (FIN-504)
# Target: < 30 MB container image, < 35 MB idle RAM, non-root UID 65532
# ==============================================================================

# Stage 1: Chef base (Alpine musl toolchain + cargo-chef)
FROM rust:1.88-alpine AS chef
WORKDIR /app
RUN apk add --no-cache musl-dev gcc \
    && cargo install cargo-chef --locked --version 0.1.71

# Stage 2: Compute dependency recipe for deterministic Docker layer caching
FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo chef prepare --recipe-path recipe.json

# Stage 3: Compile dependencies (cached) then compile static release binary
FROM chef AS builder
ENV RUSTFLAGS="-C target-feature=+crt-static"
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release --locked --bin api

# Stage 4: Ultra-minimal Distroless Static Runtime (non-root UID 65532, no shell)
FROM gcr.io/distroless/static-debian12:nonroot AS runtime

ENV APP_NAME=velo-backend \
    APP_ENV=production \
    HTTP_HOST=0.0.0.0 \
    HTTP_PORT=8080

COPY --from=builder --chown=nonroot:nonroot /app/target/release/api /usr/local/bin/velo-api

USER nonroot:nonroot
EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/velo-api"]
