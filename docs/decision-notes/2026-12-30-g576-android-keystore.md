# Decision Note: Android Keystore-backed secure session storage

**Date:** 2026-12-30
**Tracking:** #576
**Risk tier:** elevated

## What was decided

`SecureSessionStore` encrypts a single versioned JSON session map (per-namespace records plus `active_key`) with AES-256-GCM using a non-exportable AES-256 master key in Android Keystore (`AndroidKeyStore`, alias `lite_secure_session_master_v1`), storing only `Base64(iv):Base64(ciphertext)` in `MODE_PRIVATE` SharedPreferences (`lite_session_keystore_v1`) via synchronous `commit()`. The master key deliberately uses `.setUserAuthenticationRequired(false)` so background token refresh and WebSocket reconnect work without a lockscreen prompt; Android Keystore hardware protection and `allowBackup="false"` still apply. Removing the active record sets `active_key` to null rather than auto-signing into another saved account; `clearAll()` overwrites a fresh empty envelope without decrypting old data. Corrupt or tampered envelopes throw `SecureStorageException` (never echoing token material) so callers explicitly wipe instead of silently overwriting other accounts.

## Why

- Single master key + encrypted record map avoids orphaned per-user Keystore aliases and extra key lifecycle state while keeping all tokens and metadata out of plaintext on disk (`allowBackup="false"` verified via `ApplicationInfo.FLAG_ALLOW_BACKUP`). JCA/Keystore platform APIs avoid adding `security-crypto`/`EncryptedSharedPreferences` dependencies.
- Failing closed on GCM tag verification failure distinguishes tamper/corruption from an empty session, and redacted `StoredSession.toString()` prevents accidental token logging. Input size bounds (32 KiB plaintext / 64 KiB envelope) cap memory and preference growth.
