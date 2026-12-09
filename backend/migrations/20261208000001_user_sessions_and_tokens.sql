-- E2-T1: revocable sessions and personal access tokens (expand-only).
-- Adds users.token_version plus the user_sessions and user_tokens tables.
-- No destructive statements; safe to apply to an existing database.

ALTER TABLE users
    ADD COLUMN IF NOT EXISTS token_version BIGINT NOT NULL DEFAULT 0;

COMMENT ON COLUMN users.token_version IS
    'Bumped to invalidate every issued session for the user (ADR-008).';

CREATE TABLE IF NOT EXISTS user_sessions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_version BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL,
    last_activity_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    revoked_at TIMESTAMPTZ,
    revoked_reason TEXT,
    user_agent TEXT,
    ip_address TEXT,
    props JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE INDEX IF NOT EXISTS idx_user_sessions_user_id
    ON user_sessions (user_id);
CREATE INDEX IF NOT EXISTS idx_user_sessions_active
    ON user_sessions (user_id, expires_at) WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_user_sessions_expires_at
    ON user_sessions (expires_at);

CREATE TABLE IF NOT EXISTS user_tokens (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    token_prefix TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    scopes TEXT[] NOT NULL DEFAULT '{}',
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_user_tokens_user_id
    ON user_tokens (user_id);
-- Cheap filtering for active-token lookups; expiry is checked row-locally.
CREATE INDEX IF NOT EXISTS idx_user_tokens_active
    ON user_tokens (user_id) WHERE is_active;
CREATE INDEX IF NOT EXISTS idx_user_tokens_expires_at
    ON user_tokens (expires_at);

COMMENT ON TABLE user_sessions IS
    'Server-side session rows (sid claim) validated on every authenticated request.';
COMMENT ON TABLE user_tokens IS
    'Personal access tokens; only the hash is stored and the secret is shown once.';
COMMENT ON COLUMN user_sessions.token_version IS
    'Snapshot of users.token_version at issue time; a mismatch invalidates the session.';
COMMENT ON COLUMN user_sessions.revoked_at IS
    'Set when the session is revoked; non-NULL rows are never accepted.';
COMMENT ON COLUMN user_tokens.token_hash IS
    'One-way hash of the token secret; never exposed by the API.';
