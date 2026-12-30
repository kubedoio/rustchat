# Decision Note: #576 iOS Keychain session storage

**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576)
**Risk tier:** elevated

## What was decided

Store native iOS session tokens in the Keychain as one `kSecClassGenericPassword` JSON item per account `storageKey` under service `io.rustchat.lite.session.v1`, using `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, explicit `kSecAttrSynchronizable = false`, and no biometric ACL. A separate Keychain meta item under `io.rustchat.lite.session.meta.v1` tracks `active_key` so no account metadata touches `UserDefaults`; `StoredSession` redacts its token in `description` and `debugDescription` (never dump `Mirror` output to logs).

## Why

MASVS-STORAGE calls for OS-encrypted, unlocked-only storage isolated per origin+user namespace; `ThisDeviceOnly` and non-synchronizable settings prevent iCloud sync and device-backup migration of bearer tokens, while omitting biometry keeps session restore non-interactive. Bounds-checked JSON, embedded `storageKey` equality checks on read, and duplicate-upsert (`SecItemAdd` then `SecItemUpdate`) avoid namespace confusion, corruption crashes, and delete-then-add loss windows. `SecItemDelete` is scoped to this app's `kSecAttrService` for targeted or full sign-out wipes without network access.
