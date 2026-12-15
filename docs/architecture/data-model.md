# Data Model

Overview of the RustChat database schema.

## Entity Relationship Diagram

```
┌─────────────┐     ┌─────────────┐     ┌─────────────┐
│   teams     │────<│ team_members│>────│   users     │
└─────────────┘     └─────────────┘     └─────────────┘
       │                                        │
       │         ┌─────────────┐               │
       └────────<│  channels   │>──────────────┘
                 └─────────────┘
                        │
                        │
                 ┌─────────────┐
                 │   posts     │
                 └─────────────┘
                        │
                 ┌─────────────┐
                 │   threads   │
                 └─────────────┘
```

## Core Tables

### users
```sql
CREATE TABLE users (
    id UUID PRIMARY KEY,
    username VARCHAR(64) UNIQUE NOT NULL,
    email VARCHAR(255) UNIQUE NOT NULL,
    password_hash VARCHAR(255),
    role VARCHAR(32) DEFAULT 'user',
    email_verified BOOLEAN DEFAULT FALSE,
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW(),
    updated_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### teams
```sql
CREATE TABLE teams (
    id UUID PRIMARY KEY,
    name VARCHAR(64) NOT NULL,
    display_name VARCHAR(128),
    description TEXT,
    type VARCHAR(32) DEFAULT 'O', -- 'O' public, 'I' invite
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### channels
```sql
CREATE TABLE channels (
    id UUID PRIMARY KEY,
    team_id UUID REFERENCES teams(id),
    name VARCHAR(64) NOT NULL,
    display_name VARCHAR(128),
    type VARCHAR(32) DEFAULT 'O', -- 'O' public, 'P' private, 'D' direct
    creator_id UUID REFERENCES users(id),
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### posts
```sql
CREATE TABLE posts (
    id UUID PRIMARY KEY,
    channel_id UUID REFERENCES channels(id),
    user_id UUID REFERENCES users(id),
    message TEXT NOT NULL,
    type VARCHAR(32) DEFAULT '',
    parent_id UUID REFERENCES posts(id), -- For threads
    edit_at TIMESTAMP WITH TIME ZONE,
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### files
```sql
CREATE TABLE files (
    id UUID PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    size BIGINT NOT NULL,
    mime_type VARCHAR(255),
    path VARCHAR(512) NOT NULL, -- S3 key
    user_id UUID REFERENCES users(id),
    post_id UUID REFERENCES posts(id),
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### sessions
```sql
CREATE TABLE sessions (
    id UUID PRIMARY KEY,
    user_id UUID REFERENCES users(id),
    token VARCHAR(255) UNIQUE NOT NULL,
    expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE DEFAULT NOW()
);
```

### preferences
```sql
CREATE TABLE preferences (
    id UUID PRIMARY KEY,
    user_id UUID REFERENCES users(id),
    category VARCHAR(64) NOT NULL,
    name VARCHAR(64) NOT NULL,
    value TEXT,
    UNIQUE(user_id, category, name)
);
```

## Membership lifecycle

`channel_members` is the channel access grant: channel reads, posting, search,
reactions, reminders, and channel-scoped integrations authorize against this
table directly.

Removing a user from a team deletes the user's non-DM `channel_members` rows
for that team's channels (`channels.type NOT IN ('direct', 'group')`) in the
same transaction as their `team_members` row. This shared team-removal rule
(#540) applies to API team removal
(`TeamRepository::remove_team_member_and_channel_memberships`) and to
group-sync team revocation (reconcile, unlink, soft delete, and channel/team
purges). Direct and group channel memberships survive because they are
user-scoped even when the channel row records the creator's team id. Post
history and other channel content are retained: membership is access, not
history.

Database revocation is immediate. Both API team-removal paths and group-sync
revocation also unsubscribe the revoked channel/team scopes from the live
WebSocket hub after the membership transaction commits, so revoked users stop
receiving in-memory channel and team broadcasts without reconnecting.

Group-sync `auto_add` syncables re-add group members to their linked team or
channel on the next reconcile, including members removed manually. To keep a
manual removal, unlink the syncable or remove the user from the group.

## Migrations

Migrations are in `backend/migrations/`:
- Numbered sequentially
- Applied automatically at startup
- Irreversible (add columns, don't remove)

## Indexing Strategy

Key indexes for performance:
```sql
-- User lookups
CREATE INDEX idx_users_username ON users(username);
CREATE INDEX idx_users_email ON users(email);

-- Channel membership
CREATE INDEX idx_channel_members_channel ON channel_members(channel_id);
CREATE INDEX idx_channel_members_user ON channel_members(user_id);

-- Posts (time-series)
CREATE INDEX idx_posts_channel_created ON posts(channel_id, created_at DESC);
CREATE INDEX idx_posts_user ON posts(user_id);

-- Sessions (cleanup)
CREATE INDEX idx_sessions_expires ON sessions(expires_at);
```

---

*For implementation details: See backend models in `backend/src/models/`*
