# Decision Note: Record client IP on session login rows

**Date:** 2026-12-24
**PR:** #656
**Risk tier:** elevated

## What was decided

Pass the client IP and user agent from all six `issue_session_token` login call sites (v1 login/register, v4 password and SSO code login, OAuth token exchange) into session issuance. Validate and canonicalize IP strings with `std::net::IpAddr` before storing them in `user_sessions.ip_address`, storing NULL for missing or invalid values.

## Why

`issue_session_token` already accepted and stored `ip_address` and every caller was passing `None`, while `middleware/rate_limit.rs` already had spoof-safe trusted-proxy extraction. Factoring that logic into `client_ip_from_parts` lets handlers reuse the same `X-Forwarded-For`/`X-Real-IP` trust rules instead of duplicating them. Validating `IpAddr` before writing to the `TEXT` column ensures proxy-supplied garbage never lands in the database, and both columns already exist so no schema migration is needed.
