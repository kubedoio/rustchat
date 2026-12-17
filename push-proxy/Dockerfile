FROM public.ecr.aws/docker/library/rust:1.100-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
# --locked keeps the dependency graph identical to the reviewed lockfile:
# if Cargo.lock and Cargo.toml disagree, the build fails instead of silently
# re-resolving inside the image.
RUN cargo build --release --locked --bin push-proxy

# We use public.ecr.aws/docker/library/debian:bookworm-slim for the runtime image
FROM public.ecr.aws/docker/library/debian:bookworm-slim@sha256:96e378d7e6531ac9a15ad505478fcc2e69f371b10f5cdf87857c4b8188404716 AS runtime
WORKDIR /app
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates libssl3 wget \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/push-proxy /usr/local/bin

# Run as non-root user
RUN useradd -m -u 1000 pushproxy
USER pushproxy

HEALTHCHECK --interval=30s --timeout=5s --retries=3 \
  CMD wget -qO- http://127.0.0.1:3000/health 2>&1 | grep -q 'ok' || exit 1

ENTRYPOINT ["/usr/local/bin/push-proxy"]
