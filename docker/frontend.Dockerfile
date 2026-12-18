# Build stage
FROM public.ecr.aws/docker/library/node:24-alpine@sha256:a0b9bf06e4e6193cf7a0f58816cc935ff8c2a908f81e6f1a95432d679c54fbfd AS builder
RUN apk add --no-cache git
WORKDIR /app
COPY package.json package-lock.json .npmrc dependency-policy.json dependency-patches.json ./
COPY scripts ./scripts
COPY patches ./patches
RUN node scripts/check-dependency-policy.mjs
RUN npm ci --ignore-scripts
RUN node scripts/apply-dependency-patches.mjs
COPY . .
RUN npm run build

# Production stage
FROM public.ecr.aws/docker/library/debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e

# Pick up patched Debian packages so the published image stays clear of the
# image scan barrier in docker-build-push.yml even when the pinned base index
# is older than the security fixes.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates nginx libnginx-mod-http-lua wget \
    && rm -rf /var/lib/apt/lists/*

# Create a dedicated non-root user and group for running the frontend server.
RUN groupadd --system --gid 1000 rustchat && \
    useradd --uid 1000 --gid rustchat --no-create-home --shell /usr/sbin/nologin rustchat

# Create required directories and ensure the non-root user owns the paths
# nginx needs to write to (logs, pid file, temp directories).
RUN mkdir -p /var/log/nginx /tmp/nginx /usr/share/nginx/html && \
    chown -R rustchat:rustchat /var/log/nginx /tmp/nginx /usr/share/nginx/html

# Copy built assets with non-root ownership.
COPY --from=builder --chown=rustchat:rustchat /app/dist /usr/share/nginx/html

# Copy the complete nginx main configuration (includes listen 8080 and pid /tmp/nginx.pid).
COPY --chown=rustchat:rustchat nginx.conf /etc/nginx/nginx.conf

EXPOSE 8080

USER rustchat

HEALTHCHECK --interval=30s --timeout=5s --retries=3 \
  CMD wget --no-verbose --tries=1 --spider http://127.0.0.1:8080/ || exit 1

CMD ["/usr/sbin/nginx", "-g", "daemon off;"]
