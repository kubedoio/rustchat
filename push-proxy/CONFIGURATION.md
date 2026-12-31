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

## 4. Security Notes

- **Read-Only Mounts:** Always mount the service account key as `:ro` (read-only) in Docker.
- **Internal Network:** Ensure the `push-proxy` only listens on an internal Docker network. It should **not** expose port `3000` to the public internet.
- **Secrets Management:** Do not commit the `firebase-key.json` file to version control. Use a `.gitignore` to exclude your `secrets/` folder.
