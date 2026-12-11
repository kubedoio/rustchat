-- Notification email templates for post delivery (E1-T5b).
--
-- The seed migration ships an offline_messages v1 template built for digest
-- payloads (message_count/channel_link). Per-post delivery uses a different
-- payload (user_name, sender_name, channel_name, message, post_link, site_name)
-- and the renderer runs Handlebars in strict mode, so this migration publishes
-- an offline_messages v2 that uses exactly that payload and adds the missing
-- mention_notifications family/template.
--
-- Upgrade safety:
--   * families are resolved by key, so a database that already has an
--     equivalent family row under a different id is still wired correctly;
--   * any archived row left by an earlier upgrade is removed before the
--     digest-shaped seed version is archived, because the schema permits at
--     most one archived row per family/locale.

-- ------------------------------------------------------------
-- Family: offline_messages_default (ordinary channel messages)
-- ------------------------------------------------------------

-- The schema allows at most one archived row per family/locale, so clear any
-- archive left by an earlier upgrade before retiring the digest-shaped seed
-- version. Without this, an upgraded database that already has an archived
-- version would fail the unique constraint below.
DELETE FROM email_template_versions v
USING email_template_families f
WHERE v.family_id = f.id
  AND f.key = 'offline_messages_default'
  AND v.locale = 'en'
  AND v.status = 'archived';

-- Retire the digest-shaped seed version before publishing the post-shaped v2.
-- Guarded by `version < 2` so the migration stays idempotent.
UPDATE email_template_versions v
SET status = 'archived'
FROM email_template_families f
WHERE v.family_id = f.id
  AND f.key = 'offline_messages_default'
  AND v.locale = 'en'
  AND v.status = 'published'
  AND v.version < 2;

INSERT INTO email_template_versions (
    id, family_id, version, status, locale, subject, body_text, body_html,
    variables_schema_json, is_compiled_from_mjml, created_by, published_at
) VALUES (
    '00000000-0000-0000-0000-000000000208'::uuid,
    (SELECT id FROM email_template_families WHERE key = 'offline_messages_default'),
    2,
    'published',
    'en',
    'New message in #{{channel_name}} from {{sender_name}}',
    'Hi {{user_name}},

{{sender_name}} sent a new message in #{{channel_name}}:

"{{message}}"

{{#if post_link}}View it in {{site_name}}: {{post_link}}{{/if}}

You are receiving this because email notifications are enabled on {{site_name}}.',
    '<!DOCTYPE html>
<html><body>
<p>Hi {{user_name}},</p>
<p><strong>{{sender_name}}</strong> sent a new message in <strong>#{{channel_name}}</strong>:</p>
<blockquote>{{message}}</blockquote>
{{#if post_link}}<p><a href="{{post_link}}">View it in {{site_name}}</a></p>{{/if}}
<p>You are receiving this because email notifications are enabled on {{site_name}}.</p>
</body></html>',
    '[
        {"name": "user_name", "required": true, "description": "The recipient''s display name"},
        {"name": "sender_name", "required": true, "description": "The post author''s name"},
        {"name": "channel_name", "required": true, "description": "The channel display name"},
        {"name": "message", "required": true, "description": "Bounded excerpt of the new message"},
        {"name": "post_link", "required": false, "description": "Link to the conversation"},
        {"name": "site_name", "required": false, "default_value": "RustChat", "description": "The site name"}
    ]'::jsonb,
    false,
    NULL,
    NOW()
) ON CONFLICT (family_id, version, locale) DO NOTHING;

-- ------------------------------------------------------------
-- Family: mention_notifications_default (mentions)
-- ------------------------------------------------------------

INSERT INTO email_template_families (
    id, key, name, description, workflow_key, is_system
) VALUES (
    '00000000-0000-0000-0000-000000000107'::uuid,
    'mention_notifications_default',
    'Default Mention Notifications',
    'Notification email sent when a user is mentioned in a post',
    'mention_notifications',
    true
) ON CONFLICT DO NOTHING;

-- Resolve the family by key so a pre-existing row with a different id (from a
-- partial earlier upgrade) is still wired correctly.
UPDATE notification_workflows
SET selected_template_family_id = (
    SELECT id FROM email_template_families
    WHERE key = 'mention_notifications_default'
)
WHERE workflow_key = 'mention_notifications'
  AND selected_template_family_id IS NULL;

INSERT INTO email_template_versions (
    id, family_id, version, status, locale, subject, body_text, body_html,
    variables_schema_json, is_compiled_from_mjml, created_by, published_at
) VALUES (
    '00000000-0000-0000-0000-000000000210'::uuid,
    (SELECT id FROM email_template_families WHERE key = 'mention_notifications_default'),
    1,
    'published',
    'en',
    '{{sender_name}} mentioned you in #{{channel_name}}',
    'Hi {{user_name}},

{{sender_name}} mentioned you in #{{channel_name}}:

"{{message}}"

{{#if post_link}}View it in {{site_name}}: {{post_link}}{{/if}}

You are receiving this because mention notifications are enabled on {{site_name}}.',
    '<!DOCTYPE html>
<html><body>
<p>Hi {{user_name}},</p>
<p><strong>{{sender_name}}</strong> mentioned you in <strong>#{{channel_name}}</strong>:</p>
<blockquote>{{message}}</blockquote>
{{#if post_link}}<p><a href="{{post_link}}">View it in {{site_name}}</a></p>{{/if}}
<p>You are receiving this because mention notifications are enabled on {{site_name}}.</p>
</body></html>',
    '[
        {"name": "user_name", "required": true, "description": "The recipient''s display name"},
        {"name": "sender_name", "required": true, "description": "The post author''s name"},
        {"name": "channel_name", "required": true, "description": "The channel display name"},
        {"name": "message", "required": true, "description": "Bounded excerpt of the mention"},
        {"name": "post_link", "required": false, "description": "Link to the conversation"},
        {"name": "site_name", "required": false, "default_value": "RustChat", "description": "The site name"}
    ]'::jsonb,
    false,
    NULL,
    NOW()
) ON CONFLICT (family_id, version, locale) DO NOTHING;
