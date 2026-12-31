-- #580 native Lite push contract (Proposed ADR-012; staged, non-ratifying).
-- Adds session/profile binding to user_devices and opaque native push target
-- mappings. Legacy rows default to client_kind='mattermost' with session_id NULL.

ALTER TABLE user_devices ADD COLUMN IF NOT EXISTS client_kind VARCHAR(32) NOT NULL DEFAULT 'mattermost';
ALTER TABLE user_devices ADD COLUMN IF NOT EXISTS session_id UUID NULL REFERENCES user_sessions(id) ON DELETE CASCADE;

CREATE INDEX IF NOT EXISTS idx_user_devices_session_id ON user_devices (session_id) WHERE session_id IS NOT NULL;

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
