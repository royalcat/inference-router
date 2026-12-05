# syntax=docker/dockerfile:1

# The builder always runs on the *build* platform. When another architecture is
# requested, the Rust build is cross-compiled for $TARGETPLATFORM with the
# tonistiigi/xx helpers instead of being emulated under QEMU; only the runtime
# stage below is pulled and runs under emulation, which does no heavy work.
FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.10.0 AS xx

FROM --platform=$BUILDPLATFORM rust:1.100.0-trixie AS builder

# Keep the build within the memory of small boards; override with
# --build-arg CARGO_BUILD_JOBS=N.
ARG CARGO_BUILD_JOBS=4
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}

# Keep the dependency layer, the Topcoat CLI and the binary on one cargo home.
ENV CARGO_HOME=/usr/local/cargo \
    RUSTUP_HOME=/usr/local/rustup

# clang/lld/llvm drive both native and cross builds; `file` backs xx-verify and
# pkg-config probes target libraries. The tree uses rustls, not OpenSSL, so no
# libssl-dev is installed. aws-lc-sys, ring, zstd-sys, simsimd and mimalloc
# build their C with the target clang from xx; cmake is not needed for the
# x86_64/aarch64 targets because aws-lc-sys uses its cc builder there.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
        ca-certificates clang file lld llvm pkg-config; \
    rm -rf /var/lib/apt/lists/*

# The CLI is a native host tool, so it is installed before the target is
# pinned. Keep it version-matched with the `topcoat` dependency: a mismatched
# CLI writes a bundle whose asset IDs the binary cannot resolve.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo install topcoat-cli@0.12.1 --locked

COPY --from=xx / /

ARG TARGETPLATFORM

# Target-arch libc headers and binutils for the C dependencies.
RUN set -eux; \
    xx-apt-get install -y --no-install-recommends xx-c-essentials; \
    rm -rf /var/lib/apt/lists/*

WORKDIR /build

# Resolve the cargo triple for $TARGETPLATFORM. xx-cargo also installs the
# matching rustup target and sets up the <triple>-clang aliases used below.
RUN set -eux; \
    xx-cargo --print-target-triple > /build/.target-triple; \
    cat /build/.target-triple

# Pin the target through the cargo config, not the environment: `topcoat asset
# bundle` runs its own cargo build, and the config file is what makes that
# build produce target/<triple>/release alongside the dependency layer.
# PKG_CONFIG_LIBDIR deliberately contains only the target multiarch directory
# so host .pc files (for example a host bzip2 or openssl) cannot leak into the
# cross link.
RUN set -eux; \
    triple="$(cat /build/.target-triple)"; \
    tripled="$(printf '%s' "$triple" | sed 's/-/_/g')"; \
    multiarch="$(dpkg-architecture -a"$(xx-info debian-arch)" -qDEB_HOST_MULTIARCH)"; \
    mkdir -p .cargo; \
    printf '[build]\ntarget = "%s"\n\n' "$triple" > .cargo/config.toml; \
    printf '[target.%s]\nlinker = "%s-clang"\n\n' "$triple" "$triple" >> .cargo/config.toml; \
    printf '[env]\n' >> .cargo/config.toml; \
    printf 'PKG_CONFIG_ALLOW_CROSS = "1"\n' >> .cargo/config.toml; \
    printf 'PKG_CONFIG_LIBDIR = "/usr/lib/%s/pkgconfig"\n' "$multiarch" >> .cargo/config.toml; \
    printf 'CC_%s = "%s-clang"\n' "$tripled" "$triple" >> .cargo/config.toml; \
    printf 'CXX_%s = "%s-clang++"\n' "$tripled" "$triple" >> .cargo/config.toml; \
    printf 'AR_%s = "%s-ar"\n' "$tripled" "$triple" >> .cargo/config.toml; \
    cat .cargo/config.toml

# The bundler cache (target/topcoat/cache/assets) and the build-script cache
# (target/<triple>/topcoat/cache/<scope>) are unified under one BuildKit cache
# mount. The iconify cache writes are not atomic, so concurrent platform builds
# serialize on it.
RUN set -eux; \
    triple="$(cat /build/.target-triple)"; \
    mkdir -p "target/$triple/topcoat" target/topcoat/cache; \
    ln -s /build/target/topcoat/cache "target/$triple/topcoat/cache"

# Warm the dependency graph. Only manifests and empty crates are present, so a
# source edit or a page change does not rebuild every dependency. New workspace
# members must be added to the stub list here.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/inference-api/Cargo.toml crates/inference-api/
COPY crates/inference-api-axum/Cargo.toml crates/inference-api-axum/
COPY crates/inference-router/Cargo.toml crates/inference-router/
COPY crates/inference-server/Cargo.toml crates/inference-server/
RUN set -eux; \
    mkdir -p crates/inference-api/src crates/inference-api-axum/src \
        crates/inference-router/src crates/inference-server/src; \
    for crate in inference-api inference-api-axum inference-router; do \
        echo '' > "crates/$crate/src/lib.rs"; \
    done; \
    echo 'fn main() {}' > crates/inference-server/src/main.rs
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target/topcoat/cache,sharing=locked \
    cargo build --release --locked -p inference-server

COPY crates ./crates

# `topcoat asset bundle` builds the binary and then writes the bundle next to
# it. Do not add a second cargo build: rebuilding afterwards can change the
# asset IDs embedded in the binary. COPY preserves host mtimes, which can be
# older than the stub artifacts from the warm layer, so touch the real sources
# first; otherwise Cargo can mistake the empty stub rlibs for up-to-date builds.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target/topcoat/cache,sharing=locked \
    set -eux; \
    find crates -type f -exec touch {} +; \
    topcoat asset bundle --package inference-server --release

RUN set -eux; \
    triple="$(cat /build/.target-triple)"; \
    mkdir -p /out; \
    cp "target/$triple/release/inference-server" /out/inference-server; \
    cp -r "target/$triple/release/assets" /out/assets; \
    "$triple-strip" /out/inference-server; \
    xx-verify /out/inference-server

FROM debian:trixie-slim

LABEL org.opencontainers.image.title="inference-router" \
      org.opencontainers.image.description="OpenAI, Anthropic and Ollama inference gateway with a control plane" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --create-home app \
    && mkdir -p /data \
    && chown app:app /data
WORKDIR /app
COPY --from=builder /out/inference-server /app/inference-server
COPY --from=builder /out/assets /app/assets
USER app
ENV INFERENCE_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/app/inference-server"]
