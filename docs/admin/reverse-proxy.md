# Reverse Proxy Setup

This guide covers setting up a reverse proxy for RustChat.

## Recommended Proxies

- **Nginx** - Most common, battle-tested
- **Traefik** - Modern, Docker-native
- **Caddy** - Automatic HTTPS, simple config

## Why Use a Reverse Proxy?

- **TLS termination** - Handle HTTPS at the edge
- **Load balancing** - Distribute across multiple backends
- **WebSocket support** - Proper upgrade handling
- **Static file serving** - Cache frontend assets

## Nginx Configuration

### Basic Setup

The shipped `docker-compose.prod.yml` publishes **only the frontend** on host
port `8080`; it serves the SPA and proxies `/api/*` to the backend on the
Compose network. Point Nginx at the frontend, not at the backend: the backend's
port `3000` is internal and not published.

```nginx
upstream rustchat_frontend {
    server 127.0.0.1:8080;
}

server {
    listen 80;
    server_name chat.example.com;
    
    # Redirect HTTP to HTTPS
    return 301 https://$server_name$request_uri;
}

server {
    listen 443 ssl http2;
    server_name chat.example.com;
    
    # SSL certificates
    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;
    
    # Security headers. The shipped frontend nginx already sends enforcing
    # CSP and browser-hardening headers on static SPA responses; keep these
    # edge headers aligned and never strip them. Proxied API responses keep
    # the headers set by the backend middleware.
    add_header Strict-Transport-Security "max-age=63072000; includeSubDomains; preload" always;
    add_header Referrer-Policy "strict-origin-when-cross-origin" always;
    add_header X-Frame-Options "SAMEORIGIN" always;
    add_header X-Content-Type-Options "nosniff" always;
    add_header X-XSS-Protection "1; mode=block" always;
    
    # Proxy to the frontend container (the frontend proxies /api itself)
    location / {
        proxy_pass http://rustchat_frontend;
        proxy_http_version 1.1;
        
        # WebSocket support
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        
        # Standard proxy headers
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        
        # Timeouts
        proxy_connect_timeout 60s;
        proxy_send_timeout 60s;
        proxy_read_timeout 60s;
    }
}
```

If your Nginx runs as a container on the same Compose network, use
`proxy_pass http://frontend:8080;` and drop the `upstream` block.

### Rate Limiting (Optional)

```nginx
# Rate limiting zones
limit_req_zone $binary_remote_addr zone=auth:10m rate=10r/m;
limit_req_zone $binary_remote_addr zone=api:10m rate=100r/m;

server {
    # ...
    
    # Apply stricter limits to auth endpoints
    location /api/v4/users/login {
        limit_req zone=auth burst=5 nodelay;
        proxy_pass http://rustchat_frontend;
        # ...
    }
    
    location /api/ {
        limit_req zone=api burst=20 nodelay;
        proxy_pass http://rustchat_frontend;
        # ...
    }
}
```

## Traefik Configuration

### Docker Compose with Traefik

Traefik routes to the **frontend** service on its container port `8080`. Add the
labels to the `frontend` service in `docker-compose.prod.yml` (or an override
file); do not point Traefik at the backend's internal port `3000`.

```yaml
services:
  traefik:
    image: traefik:v3.0
    command:
      - "--api.insecure=true"
      - "--providers.docker=true"
      - "--entrypoints.web.address=:80"
      - "--entrypoints.websecure.address=:443"
      - "--certificatesresolvers.letsencrypt.acme.tlschallenge=true"
      - "--certificatesresolvers.letsencrypt.acme.email=admin@example.com"
      - "--certificatesresolvers.letsencrypt.acme.storage=/letsencrypt/acme.json"
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock
      - ./letsencrypt:/letsencrypt

  frontend:
    image: ${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-frontend:${RUSTCHAT_VERSION:-0.6.2}
    labels:
      - "traefik.enable=true"
      - "traefik.http.routers.rustchat.rule=Host(`chat.example.com`)"
      - "traefik.http.routers.rustchat.entrypoints=websecure"
      - "traefik.http.routers.rustchat.tls=true"
      - "traefik.http.routers.rustchat.tls.certresolver=letsencrypt"
      # The frontend container listens on 8080 and proxies /api itself.
      - "traefik.http.services.rustchat.loadbalancer.server.port=8080"
```

Keep the shipped frontend `8080:8080` host publish only when Traefik runs
outside the Compose network and reaches the stack through it. When Traefik is
attached to the Compose network it reaches `frontend:8080` directly, so you can
drop the frontend's `ports:` entry and stop exposing `8080` on the host.

## Caddy Configuration

### Caddyfile

A host-installed Caddy proxies to the published frontend port:

```
chat.example.com {
    reverse_proxy 127.0.0.1:8080 {
        # WebSocket support
        header_up Connection {>Connection}
        header_up Upgrade {>Upgrade}
        
        # Forward headers
        header_up Host {host}
        header_up X-Real-IP {remote}
        header_up X-Forwarded-For {remote}
        header_up X-Forwarded-Proto {scheme}
    }
    
    # Automatic HTTPS
    tls admin@example.com
}
```

If Caddy runs as a container on the Compose network, use
`reverse_proxy frontend:8080` instead.

## Security Headers and CSP

`frontend/nginx.conf` serves `/`, SPA deep links, `/index.html`, and `/assets/`
with an enforcing `Content-Security-Policy` that includes
`frame-ancestors 'self'`, plus `X-Frame-Options: SAMEORIGIN`,
`X-Content-Type-Options: nosniff`, `Referrer-Policy`,
`Permissions-Policy`, and `Strict-Transport-Security`. If your outer reverse
proxy adds headers, do not overwrite or remove the upstream CSP/framing
headers; API paths are proxied to the backend, which sets its own stricter API
headers.

When changing the SPA policy, update `frontend/nginx.conf` and the deployment
documentation together. The current allowances are Cloudflare Turnstile
(`script-src https://challenges.cloudflare.com`), call embeds (`frame-src
https:`), WebSocket/HTTPS connections (`connect-src`), and `data:`/`blob:`
media. Re-test login, calls, WebSockets, and media after any policy change.

```bash
curl -fsSI https://chat.example.com/ | grep -Ei \
  'content-security-policy|x-frame-options|x-content-type-options|referrer-policy|permissions-policy|strict-transport-security'
curl -fsSI https://chat.example.com/assets/app.js | grep -Ei 'content-security-policy|x-frame-options|x-content-type-options'
```

## WebSocket Considerations

WebSocket connections require special handling:

1. **Upgrade headers** must be forwarded:
   ```
   Connection: upgrade
   Upgrade: websocket
   ```

2. **Timeouts** should be longer for WebSocket connections

3. **Load balancing** should use sticky sessions or shared state (Redis)

## Health Checks

Configure passive failure detection for the frontend upstream, and probe the
public health endpoints through the proxy:

```nginx
# Passive failure detection (Nginx OSS has no active upstream health checks)
upstream rustchat_frontend {
    server 127.0.0.1:8080 max_fails=3 fail_timeout=30s;
}
```

```bash
# Readiness through the public proxy: 200 only when PostgreSQL, Redis, object
# storage, the email outbox and the embedded migrations are healthy.
curl -fsS https://chat.example.com/api/v1/health/ready
```

## Testing Your Setup

```bash
# Test HTTP
curl -I https://chat.example.com/api/v4/system/ping

# Test readiness through the proxy
curl -fsS https://chat.example.com/api/v1/health/ready

# Test WebSocket (the shipped frontend upgrades /api/v4/websocket only;
# /api/v1/ws is a direct backend route and is not proxied)
wss_url="wss://chat.example.com/api/v4/websocket"
# Use a WebSocket client to test connection

# Test with Mattermost mobile app
# Configure server URL: https://chat.example.com
```

## Object Storage

File uploads and downloads use presigned URLs built from
`RUSTCHAT_S3_PUBLIC_ENDPOINT`, so that origin must reach RustFS directly. The
shipped Compose stack keeps RustFS internal (`http://rustfs:9000`) and the
frontend Nginx configuration has no `/s3` location — do not point the public
endpoint at a path under the web UI host, because those presigned requests
would land on the SPA.

Give RustFS its own hostname and proxy it to the RustFS service. Nginx running
on the same host as the Compose network:

```nginx
server {
    listen 443 ssl;
    http2 on;
    server_name files.example.com;

    client_max_body_size 0;          # uploads stream straight through
    proxy_request_buffering off;
    proxy_buffering off;

    location / {
        proxy_pass http://127.0.0.1:9000;   # published RustFS S3 API
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

Set `RUSTCHAT_S3_PUBLIC_ENDPOINT=https://files.example.com` and keep
`RUSTCHAT_S3_ENDPOINT=http://rustfs:9000` for backend-to-RustFS traffic. The
Compose file does not publish port 9000; expose it only through this proxy, or
bind it to loopback (`127.0.0.1:9000:9000`) if the proxy runs on the same host.
Terminate TLS here: presigned URLs inherit the scheme, and `http://` endpoints
in a browser will be blocked as mixed content.

---

*For security hardening: See [Security Guide](./security.md)*
