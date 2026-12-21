# Build stage
FROM public.ecr.aws/docker/library/rust:1.100-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS builder

RUN apk add --no-cache musl-dev pkgconfig openssl-dev

# Keep builds architecture-neutral across amd64/arm64 hosts.
ENV RUSTFLAGS="-C target-cpu=generic"

WORKDIR /app

# Copy manifests
COPY Cargo.toml Cargo.lock ./

FROM public.ecr.aws/docker/library/alpine:3.25@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc AS ci-validate

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY compat ./compat
COPY migrations ./migrations
RUN test -f Cargo.toml && test -f Cargo.lock && test -f src/main.rs && test -f compat/capabilities.json

FROM builder AS app-builder

ARG TARGETARCH

# Create dummy src for dependency caching
RUN mkdir src && echo "fn main() {}" > src/main.rs

# Build dependencies only
RUN --mount=type=cache,id=backend-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=backend-cargo-target-${TARGETARCH},target=/app/target \
    cargo build --release --locked && \
    rm -rf src

# Copy actual source
COPY src ./src
# The capability manifest is embedded with include_str!, so it must be
# present in the build context at compile time.
COPY compat ./compat
COPY migrations ./migrations
# COPY .sqlx ./.sqlx

# Build with cache mounts for faster rebuilds
# BuildKit caches cargo registry and build artifacts between builds
ENV SQLX_OFFLINE=true
RUN --mount=type=cache,id=backend-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=backend-cargo-target-${TARGETARCH},target=/app/target \
    touch src/main.rs && \
    cargo build --release --locked && \
    cp /app/target/release/rustchat /tmp/rustchat

# Runtime stage
FROM public.ecr.aws/docker/library/debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

ARG VERSION
ARG BUILD_DATE
ARG VCS_REF

LABEL org.opencontainers.image.title="rustchat-backend" \
      org.opencontainers.image.description="Rustchat Backend Server" \
      org.opencontainers.image.source="https://github.com/kubedoio/rustchat" \
      org.opencontainers.image.version=$VERSION \
      org.opencontainers.image.created=$BUILD_DATE \
      org.opencontainers.image.revision=$VCS_REF \
      org.opencontainers.image.licenses="Apache-2.0"

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates libgcc-s1 wget \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Copy the binary (from tmp since target is a cache mount)
COPY --from=app-builder /tmp/rustchat /usr/local/bin/rustchat

# Copy migrations for runtime
COPY --from=app-builder /app/migrations ./migrations

# Create non-root user
RUN useradd -m -u 1000 rustchat
USER rustchat

EXPOSE 3000

ENV RUST_LOG=info

HEALTHCHECK --interval=30s --timeout=5s --retries=3 \
  CMD wget --no-verbose --tries=1 --spider http://127.0.0.1:3000/api/v1/health/live || exit 1

CMD ["rustchat"]
