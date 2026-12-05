# syntax=docker/dockerfile:1

FROM rust:1.100-bookworm AS builder
# Keep the build within the memory of small boards; override with
# --build-arg CARGO_BUILD_JOBS=N.
ARG CARGO_BUILD_JOBS=4
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
RUN cargo install topcoat-cli@0.12.1 --locked
WORKDIR /app
COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
COPY docs ./docs
COPY README.md AGENTS.md ./
RUN cargo build --release -p inference-server
RUN topcoat asset bundle --package inference-server --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --create-home app \
    && mkdir -p /data \
    && chown app:app /data
WORKDIR /app
COPY --from=builder /app/target/release/inference-server /app/inference-server
COPY --from=builder /app/target/release/assets /app/assets
USER app
ENV INFERENCE_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/app/inference-server"]
