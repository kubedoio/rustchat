# Configuration Guide: RustChat Push Proxy

This guide explains how to configure the Push Proxy service with your Firebase credentials.

## 1. Firebase Service Account Key

To interact with the Firebase HTTP v1 API, you need a Google Service Account JSON key.

1. Go to the [Firebase Console](https://console.firebase.google.com/).
2. Select your project.
3. Go to **Project Settings** > **Service accounts**.
4. Click **Generate new private key** and download the JSON file.
5. Save this file as `firebase-key.json` in your project's `secrets/` directory (or any secure location).

## 2. Environment Variables

The service requires the following environment variables:

| Variable | Description | Example |
| :--- | :--- | :--- |
| `PUSH_PROXY_AUTH_KEY` | Shared secret required to authenticate backend requests (service exits if unset) | `replace-me-with-a-random-secret` |
| `FIREBASE_PROJECT_ID` | Your Firebase Project ID | `rustchat-prod-123` |
| `GOOGLE_APPLICATION_CREDENTIALS` | Path to the service account JSON file | `/etc/firebase/service-account.json` |
| `RUST_LOG` | Logging level | `push_proxy=info,tower_http=info` |

### APNS and Native Lite Push Topic

Legacy iOS message/VoIP routing uses `APNS_KEY_PATH`, `APNS_KEY_ID`, `APNS_TEAM_ID`, and `APNS_BUNDLE_ID` (`build_alert_topic` strips any `.voip` suffix).

Optional `APNS_LITE_BUNDLE_ID` sets the APNS topic for the native generic push profile (`profile: "native_generic_v1"`) on iOS. It is read from the proxy's server environment only — never from the push request body — so a backend or client cannot steer a push to another app's topic. When Lite's iOS bundle ID (`io.rustchat.lite.ios`) differs from the legacy Mattermost `APNS_BUNDLE_ID`, set `APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios` and ensure the configured APNS key/team credentials are authorized to publish for that bundle ID (a single team key covers all app IDs in the same Apple Developer team; otherwise run a proxy configured with matching provider credentials). If unset or empty, native iOS alerts use `APNS_BUNDLE_ID` as the APNS topic. The native profile on iOS requires a configured APNS client: when APNS is not configured the proxy returns `503` with `{"success":false,"message":"APNS not configured"}` and does **not** fall back to FCM (an APNs device token is not an FCM token, and sending it to FCM could produce `INVALID_ARGUMENT` responses that cause valid APNs rows to be deleted). Legacy non-native iOS message push behavior is unchanged.

## 3. Docker Sidecar Configuration

The recommended way to run the service is as a Docker sidecar alongside the main `rustchat-server`.

```yaml
services:
  push-proxy:
    image: rustchat/push-proxy:latest
    environment:
      - PUSH_PROXY_AUTH_KEY=${PUSH_PROXY_AUTH_KEY:?PUSH_PROXY_AUTH_KEY must be set to a non-empty secret}
      - FIREBASE_PROJECT_ID=your-project-id
      - GOOGLE_APPLICATION_CREDENTIALS=/etc/firebase/service-account.json
    volumes:
      # Mount the secret key as read-only
      - ./secrets/firebase-key.json:/etc/firebase/service-account.json:ro
    networks:
      - rustchat-internal
    restart: unless-stopped
```

For native Lite pushes, `APNS_USE_PRODUCTION` selects the APNs endpoint (`true`/`1` = production `api.push.apple.com`, otherwise sandbox `api.sandbox.push.apple.com`) and **must** match the iOS app's `aps-environment` entitlement: `false` for `aps-environment = development` (Debug/development-signed builds) and `true` for `aps-environment = production` (Release, Ad Hoc, TestFlight, App Store). A mismatch causes APNs to reject device tokens (`BadDeviceToken`) or route pushes to the wrong environment.

## 4. Security Notes

- **Read-Only Mounts:** Always mount the service account key as `:ro` (read-only) in Docker.
- **Internal Network:** Ensure the `push-proxy` only listens on an internal Docker network. It should **not** expose port `3000` to the public internet.
- **Secrets Management:** Do not commit the `firebase-key.json` file to version control. Use a `.gitignore` to exclude your `secrets/` folder.

## 5. Supported deployment, ingress protection, and nonce capacity vs HTTP rate limiting

### Supported v1 topology

Run **exactly one** push-proxy replica (`replicas: 1`, a single proxy process per deployment). Do **not** run a multi-replica pool or horizontally scale `push-proxy`.

- Place it on a private Docker network reachable **only** by the RustChat backend. The backend connects via `RUSTCHAT_PUSH_PROXY_URL=http://push-proxy:3000` (the default in both compose files).
- `PUSH_PROXY_AUTH_KEY` must be non-empty and **identical** on both the proxy and the backend. The proxy refuses to start without a non-empty key, and the backend requires it for authenticated `/send` requests.
- **Never expose container port `3000` publicly.** `docker-compose.prod.yml` publishes no host port for `push-proxy`. The development `docker-compose.yml` maps `${RUSTCHAT_BIND_HOST:-127.0.0.1}:3001:3000` for local debugging only — do not override `RUSTCHAT_BIND_HOST` to a public or LAN interface for `push-proxy`.

### Why single replica (and residual restart window)

Replay protection uses `seen_nonces`, a **per-process, in-memory** table. It is not shared between processes and is cleared whenever the process restarts. If multiple replicas ran behind a load balancer, a replayed request could hit a different replica that never saw the nonce and be accepted within the 5-minute window.

A shared nonce store (such as Redis) is intentionally **not** added in v1 — it would introduce new infrastructure and operational coupling for no benefit within the supported single-replica topology.

**Residual limitation:** restarting the push-proxy process within the 300-second timestamp window clears `seen_nonces`, opening a bounded replay window for nonces seen before the restart. This is accepted because the backend generates fresh UUIDv4 nonces for its own sends and the proxy is reachable only by the backend on the internal Docker network.

### Nonce capacity vs HTTP rate limiting

`MAX_TRACKED_NONCES = 50_000` is an **in-memory replay-table bound** with a 300-second TTL, **not** general HTTP rate limiting:

- Nonces are inserted into `seen_nonces` **only after** HMAC-SHA256 signature verification succeeds. Invalid-signature requests never insert nonces, never burn someone else's nonce, and never consume replay-table capacity (they return `401`).
- Replayed nonces (already in the table) return `401`.
- When 50,000 live nonces are already tracked, additional **validly signed** requests fail closed with `429 Too Many Requests` without being inserted, rather than evicting live nonces and weakening replay protection.

Because it is not an HTTP rate limiter, unauthenticated or invalid-signature traffic still consumes TCP connections, request parsing, and HMAC computation CPU and receives `401`/`400` responses — and 50,000 distinct validly signed requests inside one second would all pass HMAC until the table fills. This is separate from backend v4 API rate limits (configured on backend API routes) and from Apple (APNs) / Google (FCM) provider-side quotas, which apply downstream at the push providers.

### Rate-limit decision and ingress protection scope

v1 intentionally adds **no application-level HTTP rate limiter** on `/send` (maintainer decision on issue #580, 2026-12-31) in order to preserve burst notification fan-out (for example, a single message fanning out to thousands of devices at once).

The primary ingress protection is **private network placement plus HMAC authentication**:

1. Keep the container port unpublished in production and reachable only from the backend container on the private Docker network.
2. Optionally enforce firewall rules or Docker network policies restricting access to port `3000` to the backend container/host IP only.

If an operator nevertheless places an HTTP reverse proxy or ingress in front of `push-proxy`, keep burst fan-out in mind:

- **Do not use strict per-IP rate limits** keyed on the backend's IP address. Every push from the backend shares that single source IP, so a tight per-IP limit (e.g. a few requests per second) will throttle legitimate fan-out and drop notifications.
- If an ingress rate limit is used, apply a **global** limit with a **generous burst sized above peak fan-out** (for example nginx `limit_req` with `burst=<above-peak-fanout> nodelay`) and/or a connection limit, and monitor `429` responses. Note that nginx `limit_req` rejects excess requests with `503` by default unless `limit_req_status 429;` is configured. These are optional operator ingress controls only; the project does not ship an nginx sidecar or additional compose service for them.

Backend operator rollout, rollback, and emergency-disable (`NATIVE_PUSH_ENABLED`) procedures for native Lite push are in [`docs/admin/push-notifications.md`](../docs/admin/push-notifications.md#rustchat-lite-native-push-rollout-rollback-and-emergency-disable).
