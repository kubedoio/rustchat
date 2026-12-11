-- Notification email templates for post delivery (E1-T5b).
--
-- The seed migration ships an offline_messages v1 template built for digest
-- payloads (message_count/channel_link). Per-post delivery uses a different
-- payload (user_name, sender_name, channel_name, message, post_link, site_name)
-- and the renderer runs Handlebars in strict mode. Instead of mutating or
-- archiving the legacy digest family, this migration publishes dedicated
-- system families for the post-shaped offline and mention templates and points
-- the workflows at them.
--
-- Upgrade safety: system families are resolved by key with tenant_id IS NULL,
-- inserts are guarded and ids generated; the legacy family is left untouched.

-- ------------------------------------------------------------
-- Family: offline_messages_post_default (ordinary channel messages)
-- ------------------------------------------------------------

INSERT INTO email_template_families (
    tenant_id, key, name, description, workflow_key, is_system
)
SELECT NULL, 'offline_messages_post_default', 'Default Post Offline Notifications',
       'Per-post offline message notification template', 'offline_messages', true
WHERE NOT EXISTS (
    SELECT 1 FROM email_template_families
    WHERE key = 'offline_messages_post_default' AND tenant_id IS NULL
);

INSERT INTO email_template_versions (
    family_id, version, status, locale, subject, body_text, body_html,
    variables_schema_json, is_compiled_from_mjml, created_by, published_at
) VALUES (
    (SELECT id FROM email_template_families
     WHERE key = 'offline_messages_post_default' AND tenant_id IS NULL
     ORDER BY id LIMIT 1),
    1,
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

-- Point the workflow at the post-shaped family only when it has no selection or
-- still points at the legacy digest family; never override an operator choice.
UPDATE notification_workflows w
SET selected_template_family_id = (
    SELECT id FROM email_template_families
    WHERE key = 'offline_messages_post_default' AND tenant_id IS NULL
    ORDER BY id LIMIT 1
)
WHERE w.workflow_key = 'offline_messages'
  AND (
      w.selected_template_family_id IS NULL
      OR w.selected_template_family_id = (
          SELECT id FROM email_template_families
          WHERE key = 'offline_messages_default' AND tenant_id IS NULL
          ORDER BY id LIMIT 1
      )
  );

-- ------------------------------------------------------------
-- Family: mention_notifications_default (mentions)
-- ------------------------------------------------------------

INSERT INTO email_template_families (
    tenant_id, key, name, description, workflow_key, is_system
)
SELECT NULL, 'mention_notifications_default', 'Default Mention Notifications',
       'Notification email sent when a user is mentioned in a post',
       'mention_notifications', true
WHERE NOT EXISTS (
    SELECT 1 FROM email_template_families
    WHERE key = 'mention_notifications_default' AND tenant_id IS NULL
);

INSERT INTO email_template_versions (
    family_id, version, status, locale, subject, body_text, body_html,
    variables_schema_json, is_compiled_from_mjml, created_by, published_at
) VALUES (
    (SELECT id FROM email_template_families
     WHERE key = 'mention_notifications_default' AND tenant_id IS NULL
     ORDER BY id LIMIT 1),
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

UPDATE notification_workflows w
SET selected_template_family_id = (
    SELECT id FROM email_template_families
    WHERE key = 'mention_notifications_default' AND tenant_id IS NULL
    ORDER BY id LIMIT 1
)
WHERE w.workflow_key = 'mention_notifications'
  AND w.selected_template_family_id IS NULL;
