# Push Notification Setup Guide

## Overview

This guide explains how to configure push notifications for the rustchat backend to support:
- **Call ringing notifications** on mattermost-mobile (Android/iOS)
- **Message notifications** for mentions and direct messages

## Architecture

Push notifications are sent via:
1. **FCM (Firebase Cloud Messaging)** for Android devices
2. **APNS (Apple Push Notification Service)** for iOS devices

The backend stores device tokens when mobile apps register and sends push notifications in addition to WebSocket events.

## Setup Instructions

### 1. Firebase Cloud Messaging (Android)

#### Step 1: Create Firebase Project
1. Go to [Firebase Console](https://console.firebase.google.com/)
2. Create a new project or select existing
3. Add an Android app with your package name (e.g., `com.mattermost.rnbeta`)
4. Download `google-services.json` (you'll need this for the mobile app)

#### Step 2: Generate Service Account Key
1. In Firebase Console, go to Project Settings → Service Accounts
2. Click "Generate new private key"
3. Save the JSON file securely

#### Step 3: Get Access Token
The backend needs an OAuth2 access token to send push notifications. You have two options:

**Option A: Using the private key directly (Recommended for testing)**
```bash
# Install google-auth-library
pip install google-auth

# Generate access token
python3 -c "
import json
from google.oauth2 import service_account
from google.auth.transport.requests import Request

# Load your service account JSON
with open('service-account.json') as f:
    credentials = service_account.Credentials.from_service_account_info(
        json.load(f),
        scopes=['https://www.googleapis.com/auth/cloud-platform']
    )

# Get access token
credentials.refresh(Request())
print(credentials.token)
"
```

**Option B: Set up token refresh (Recommended for production)**
For production, implement automatic token refresh. The token expires every hour.

#### Step 4: Configure Backend

**Via Environment Variables:**
```bash
export FCM_PROJECT_ID="your-project-id"
export FCM_ACCESS_TOKEN="your-access-token"
```

**Via Database (for runtime configuration):**
```sql
UPDATE server_config 
SET 
    fcm_project_id = 'your-project-id',
    fcm_access_token = 'your-access-token'
WHERE id = 'default';
```

### 2. Apple Push Notification Service (iOS)

#### Step 1: Create APNS Key
1. Go to [Apple Developer Portal](https://developer.apple.com/)
2. Go to Certificates, Identifiers & Profiles → Keys
3. Create a new key with "Apple Push Notifications service (APNs)" enabled
4. Download the `.p8` key file and note the Key ID

#### Step 2: Get Required Information
- **Team ID**: From Apple Developer Portal → Membership
- **Bundle ID**: Your app's bundle identifier (e.g., `com.mattermost.rnbeta`)
- **Key ID**: From the key you just created

#### Step 3: Configure the push proxy

Direct APNS delivery runs in the `push-proxy` service, not in the API backend.
Set these variables for the proxy (see `push-proxy/src/main.rs`):

```bash
export APNS_KEY_PATH="./secrets/AuthKey_XXXXXXXXXX.p8"
export APNS_KEY_ID="your-key-id"
export APNS_TEAM_ID="your-team-id"
export APNS_BUNDLE_ID="com.mattermost.rnbeta"
export APNS_USE_PRODUCTION="false"
```

Point the backend at the proxy with `RUSTCHAT_PUSH_PROXY_URL` (for the Compose
stack this is already `http://push-proxy:3000`).

## Mobile App Configuration

### Mattermost-Mobile Changes Required

The mobile app needs to register the device token with the backend. This is typically done during login or when the app starts.

**API Endpoint:**
```
POST /api/v4/users/me/device
Content-Type: application/json

{
    "device_id": "unique-device-id",
    "token": "fcm-or-apns-device-token",
    "platform": "ios" | "android"
}
```

The mobile app should call this endpoint:
1. When the user logs in
2. When the device token changes
3. Periodically to keep the registration active

### Token Management

**Android (FCM):**
```kotlin
FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
    if (task.isSuccessful) {
        val token = task.result
        // Send token to rustchat backend
        registerDevice(token, "android")
    }
}
```

**iOS (APNS):**
```swift
// In AppDelegate.swift
func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
    let token = deviceToken.map { String(format: "%02.2hhx", $0) }.joined()
    // Send token to rustchat backend
    registerDevice(token: token, platform: "ios")
}
```

## Notification Types

### 1. Call Ringing Notifications

**Triggered when:**
- A call starts in a DM/GM channel (auto-ringing)
- Someone clicks the "Ring" button

**Notification content:**
- **Title**: "Incoming call from [Caller Name]"
- **Body**: "Tap to answer"
- **Priority**: High (wakes device, shows as heads-up notification)
- **Sound**: Default notification sound
- **Data payload**: Includes call_id, channel_id, caller_name

**Android channel**: `calls` (high priority)

### 2. Message Notifications

**Triggered when:**
- Direct message received
- Mentioned in a message (@username)

**Notification content:**
- **Title**: Sender name (for DMs) or "Sender in Channel"
- **Body**: Message preview (first 100 characters)
- **Priority**: Normal
- **Sound**: Default notification sound
- **Data payload**: Includes channel_id, sender_name

**Android channel**: `messages` (normal priority)

## Testing

### 1. Verify Device Registration

Check that devices are registered:
```sql
SELECT user_id, device_id, platform, last_seen_at 
FROM user_devices 
WHERE user_id = 'your-user-uuid';
```

### 2. Test Push Notification

**Using cURL:**
```bash
curl -X POST https://fcm.googleapis.com/v1/projects/YOUR_PROJECT_ID/messages:send \
  -H "Authorization: Bearer YOUR_ACCESS_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "message": {
      "token": "DEVICE_TOKEN",
      "notification": {
        "title": "Test",
        "body": "Hello from rustchat!"
      }
    }
  }'
```

### 3. Check Backend Logs

Enable debug logging to see push notification activity:
```bash
cd backend
RUST_LOG=debug cargo run
```

Look for log messages:
- `Sending push notification for call`
- `Sent push notification for incoming call`
- `Sending push notification for message`
- `Sent push notification for message`

## Troubleshooting

### Issue: Push notifications not received

**Checklist:**
1. ✅ FCM configured in the backend (environment variables or database) and/or APNS configured in the push proxy
2. ✅ Device registered with backend (check `user_devices` table)
3. ✅ Mobile app has notification permission granted
4. ✅ Device token is valid and not expired
5. ✅ Backend/push proxy can reach FCM/APNS servers (no firewall blocking)

**Debug steps:**
```bash
# Check backend logs
docker compose logs -f backend | grep -i "push\|notification"

# Verify device registration
psql -d rustchat -c "SELECT * FROM user_devices WHERE user_id = '...';"

# Test FCM token validity
curl -H "Authorization: Bearer YOUR_TOKEN" \
  https://fcm.googleapis.com/v1/projects/YOUR_PROJECT_ID/messages:send \
  -d '{}'
```

### Issue: Call ringing not working

**Checklist:**
1. ✅ Call started in DM/GM channel (auto-ringing) or ring button clicked
2. ✅ Other user has registered device
3. ✅ Other user hasn't dismissed the notification
4. ✅ Push notification service is configured

**Debug steps:**
```bash
# Check if ringing event was sent
docker compose logs -f backend | grep "broadcast_ringing_event"

# Check dismissed notifications
# Look for calls_user_dismissed_notification events in logs
```

### Issue: Message notifications not working

**Checklist:**
1. ✅ Message is a DM or contains @mention
2. ✅ Recipient has registered device
3. ✅ Push notification service is configured

**Debug steps:**
```bash
# Check if mentions are parsed
docker compose logs -f backend | grep "mention"

# Verify message creation flow
docker compose logs -f backend | grep "create_post"
```

## Security Considerations

1. **Token Storage**: Store FCM access tokens and APNS keys securely
   - Use environment variables or secret management
   - Never commit tokens to version control
   - Rotate tokens periodically

2. **HTTPS Only**: Always use HTTPS for device token registration

3. **Token Expiry**: FCM access tokens expire after 1 hour
   - Implement automatic token refresh for production
   - The backend currently requires manual token updates

4. **Device Token Validation**: Validate device tokens before storing

## Performance Considerations

1. **Async Processing**: Push notifications are sent asynchronously
   - Won't block WebSocket event broadcasting
   - Failed notifications don't affect message delivery

2. **Batch Processing**: For high-volume scenarios, consider batching push notifications

3. **Rate Limiting**: FCM and APNS have rate limits
   - FCM: 500 messages/second per project
   - APNS: No explicit limit, but be reasonable

## Future Improvements

1. **Automatic Token Refresh**: Implement OAuth2 token refresh for FCM
2. **Notification Preferences**: Per-user notification settings
3. **Rich Notifications**: Images, actions, and custom UI
4. **Notification History**: Store notification delivery status
5. **Badge Counts**: Update app badge counts for unread messages


## RustChat Lite native push rollout, rollback and emergency disable

Applies only to servers running the #580/#717 native push implementation (`lite_push_devices` tables). ADR-012 and independent human ratification gates must be satisfied before production enablement. Related proxy deployment/HMAC rules: `push-proxy/CONFIGURATION.md` §5; tracking: #580, #719, #720.

Key design guarantees:

- Lite push tokens are stored in **`lite_push_devices`**, never `user_devices`. Pre-#580 binaries run `SELECT token, platform FROM user_devices WHERE user_id = $1 AND token IS NOT NULL`, which therefore **cannot select or deliver previews to Lite registrations** — in mixed rolling pools, during downgrade, or after binary rollback. No timing race with SQL cleanup is needed for privacy.
- Server flag **`NATIVE_PUSH_ENABLED`** (default `false`; forwarded by `docker-compose.yml` and `docker-compose.prod.yml`) gates three things together:
  - `GET /api/v4/config/client?format=old` `NativePushProfile` value (`"true"` only when enabled, else `"false"`).
  - `client_kind: "lite"` attach (returns `503` `"native push is disabled"` when disabled; zero DB writes).
  - Native push fan-out (`send_native_to_user` returns `0` immediately when disabled — even for already-populated `lite_push_devices` rows — while legacy `user_devices` Mattermost preview push continues unchanged).

### Safe rollout (enable after verification)

1. Keep push-proxy at **one replica** (`replicas: 1`) on a private Docker network with **no public port 3000** published (`docker-compose.prod.yml` already publishes none). Require non-empty matching `PUSH_PROXY_AUTH_KEY` on proxy and backend. Set `APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios` and match `APNS_USE_PRODUCTION` (`true` for TestFlight/production `aps-environment=production`, `false` for development sandbox builds). Never treat proxy `429` nonce-capacity responses as an HTTP rate limiter (`MAX_TRACKED_NONCES` is a replay-table bound only; v1 intentionally has no app-level HTTP `/send` rate limiter).
2. Deploy new backend binaries with **`NATIVE_PUSH_ENABLED=false`** (explicit env). Run migration checks and verify legacy push unaffected and `NativePushProfile` is `"false"`.
3. Verify mixed-version/downgrade safety (see #720 drill checklist), then set **`NATIVE_PUSH_ENABLED=true`** on all backend replicas and rolling-restart backends.
4. Confirm `NativePushProfile` is `"true"`, a Lite client attaches (`client_kind: "lite"` → `200`) and receives generic-only notifications, and legacy clients still receive unchanged previews.

### Binary rollback to pre-#580 server

Because SQLx runs with `ignore_missing: false` (verified in `sqlx-core` `migrator.rs`), an old binary fails startup with `VersionMissing(20261231000001)` if `_sqlx_migrations` still records `20261231000001` and its embedded migrations do not contain it. Take a DB snapshot and perform in a maintenance/drain window:

1. Set `NATIVE_PUSH_ENABLED=false` on backend deployment config and stop new backend replicas.
2. Optional purge (do this if Lite registrations must not resume on a later roll-forward; old binaries ignore these rows either way):
   ```sql
   DELETE FROM native_push_targets;
   DELETE FROM lite_push_devices;
   ```
3. Remove migration bookkeeping row so the pre-#580 embedded migrator starts:
   ```sql
   DELETE FROM _sqlx_migrations WHERE version = 20261231000001;
   ```
4. Leave `lite_push_devices` and `native_push_targets` tables in place (`user_devices` was never altered). Start the pre-#580 binary; verify health/migrations, confirm `GET /api/v4/config/client?format=old` omits `NativePushProfile` and legacy preview push still works on legacy devices.
5. Forward roll back to #717 binary: deploy #717 binary (migration uses `CREATE ... IF NOT EXISTS`, so leaving tables or dropping migration row re-applies cleanly); enable `NATIVE_PUSH_ENABLED=true` only when ready for Lite clients to attach again.

If full schema removal is explicitly required during the stopped maintenance window instead of step 4:

```sql
BEGIN;
DROP TABLE IF EXISTS native_push_targets;
DROP TABLE IF EXISTS lite_push_devices;
DELETE FROM _sqlx_migrations WHERE version = 20261231000001;
COMMIT;
```

Never run `ALTER TABLE user_devices DROP COLUMN` (no columns were added to `user_devices`).

### Emergency disable (no DB surgery required)

1. Set **`NATIVE_PUSH_ENABLED=false`** on all backend replicas and rolling-restart them (verify all replicas restarted, not just one).
2. Verify `GET /api/v4/config/client?format=old` returns `"NativePushProfile": "false"`, HTTP `client_kind: "lite"` attach returns `503`, and loopback/proxy logs or metrics show **zero** `profile=native_generic_v1` `/send` requests while legacy Mattermost push continues.
3. Optional DB purge to drop stored registrations/targets immediately (`DELETE FROM native_push_targets; DELETE FROM lite_push_devices;`) — **never** run `DELETE FROM user_devices` for native disable, and do not run `TRUNCATE user_devices`.
4. Disclose residual limits: notifications already handed to Apple/Google or in OS notification shade **cannot be recalled**. Already-delivered alerts are generic (`"RustChat"` / `"New RustChat activity"`), and resolving an old `target_ref` fails (`404`) once session/target/user authorization is gone or session logged out.

### Client release rollback

Rolling back an Android/iOS Lite client release uses Play internal testing track pause/previous higher-`versionCode` release and TestFlight build group removal / earlier build selection (see `mobile/docs/release-supply-chain.md` §§7–9). Server rollback above is independent because legacy `user_devices` schema and wire contract never changed.

## References

- [FCM HTTP v1 API Documentation](https://firebase.google.com/docs/cloud-messaging/send-message)
- [APNS Documentation](https://developer.apple.com/documentation/usernotifications)
- [Mattermost Mobile Documentation](https://developers.mattermost.com/contribute/more-info/mobile/)
