# Decision Note: #580 native push mixed-version/downgrade privacy isolation and kill switch

**Date:** 2026-12-31
**PR:** #717
**Risk tier:** architectural (ADR-012 remains `Proposed` pending independent human security and non-author compatibility sign-offs)

## What was decided

Store native Lite device registrations in a dedicated expand-only table `lite_push_devices` (`PRIMARY KEY (user_id, device_id)`, `session_id` FK `ON DELETE CASCADE`) rather than adding `client_kind`/`session_id` columns to `user_devices`, and gate capability advertisement (`NativePushProfile`), `client_kind=lite` attach (`503` when disabled), and native fan-out dispatch behind `NATIVE_PUSH_ENABLED` (default `false`, also forwarded in Compose). Also move push-proxy `seen_nonces` insertion strictly after HMAC verification under the existing mutex and document single-replica private-network deployment and nonce-capacity vs HTTP rate-limiting distinction per maintainer decision [#issuecomment-8260349771](https://github.com/kubedoio/rustchat/issues/580#issuecomment-8260349771).

## Why

Pre-#580 backend binaries execute `SELECT token, platform FROM user_devices WHERE user_id = $1 AND token IS NOT NULL` without a `client_kind` predicate. Storing Lite tokens in `user_devices` would leak previews from any old replica in a mixed pool or after binary rollback, and manual cleanup SQL cannot close the attach race while new replicas still advertise `NativePushProfile`. Dedicated-table storage makes legacy access structurally impossible without altering `user_devices` schema or legacy push behavior at all. Default-off server flag satisfies maintainer condition to verify mixed-version/rollback before enabling registrations and provides a tested emergency kill switch.

## Scope and removal condition

Amends unmerged migration `20261231000001` (any disposable DB that ran pre-amendment `92c27e50` version must be recreated due to SQLx checksum change), Lite session/admin cleanup SQL, `native_push.rs`/`push_notifications.rs` fan-out, `sessions.rs`/`config_client.rs` gates, integration tests, and admin/ratification runbooks. If ADR-012 is rejected, roll back with the documented runbook (`DROP TABLE` new tables + `_sqlx_migrations` row removal); `user_devices` requires no schema restore because it was never modified.
