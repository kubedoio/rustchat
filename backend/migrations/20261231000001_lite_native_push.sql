-- #580 native Lite push storage (ADR-012 Proposed pending independent human sign-offs).
-- Purely additive expand-only tables: Lite registrations live in lite_push_devices,
-- never user_devices, so pre-#580 binaries querying user_devices can never select
-- or deliver preview notifications to Lite push tokens. Legacy user_devices
-- schema and rows are untouched.

CREATE TABLE IF NOT EXISTS lite_push_devices (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id VARCHAR(255) NOT NULL,
    token VARCHAR(255) NOT NULL,
    platform VARCHAR(32) NOT NULL,
    session_id UUID NOT NULL REFERENCES user_sessions(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, device_id)
);
CREATE INDEX IF NOT EXISTS idx_lite_push_devices_session_id ON lite_push_devices (session_id);

CREATE TABLE IF NOT EXISTS native_push_targets (
    token_hash CHAR(64) PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id UUID NOT NULL REFERENCES user_sessions(id) ON DELETE CASCADE,
    channel_id UUID NOT NULL,
    post_id UUID NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_native_push_targets_user_expiry ON native_push_targets (user_id, expires_at);
