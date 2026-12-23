# Email Configuration for RustChat

## Current Status

Email tables and the outbox worker ship with the backend. Delivery only works
after you configure real SMTP/provider credentials; the defaults are
placeholders. The supported configuration surface is the admin console
(`Admin Console → Email`), which writes to `mail_provider_settings`.

## Quick Setup

### Option 1: Gmail (Easiest for testing)

1. **Generate App Password** (NOT your regular Gmail password):
   - Go to https://myaccount.google.com/apppasswords
   - Select "Mail" → "Other (Custom name)" → "RustChat"
   - Copy the 16-character password

2. **Configure RustChat** (run from the repository root):
   ```bash
   # Update SMTP settings
   docker exec rustchat-postgres psql -U rustchat -d rustchat -c "
   UPDATE mail_provider_settings 
   SET 
       host = 'smtp.gmail.com',
       port = 587,
       username = 'your-email@gmail.com',
       password_encrypted = 'xxxx xxxx xxxx xxxx',  -- your app password
       from_name = 'RustChat',
       from_address = 'your-email@gmail.com',
       enabled = true
   WHERE id = '00000000-0000-0000-0000-000000000001';
   "
   ```

### Option 2: AWS SES (Production)

```bash
docker exec rustchat-postgres psql -U rustchat -d rustchat -c "
UPDATE mail_provider_settings 
SET 
    host = 'email-smtp.us-east-1.amazonaws.com',
    port = 587,
    username = 'SES-USERNAME',
    password_encrypted = 'SES-PASSWORD',
    from_name = 'RustChat',
    from_address = 'noreply@yourdomain.com',
    enabled = true
WHERE id = '00000000-0000-0000-0000-000000000001';
"
```

### Option 3: Mailgun

```bash
docker exec rustchat-postgres psql -U rustchat -d rustchat -c "
UPDATE mail_provider_settings 
SET 
    host = 'smtp.mailgun.org',
    port = 587,
    username = 'postmaster@yourdomain.com',
    password_encrypted = 'MAILGUN-PASSWORD',
    from_name = 'RustChat',
    from_address = 'noreply@yourdomain.com',
    enabled = true
WHERE id = '00000000-0000-0000-0000-000000000001';
"
```

## Test Email Configuration

After configuring, test it:

```bash
# Check logs
docker logs -f rustchat-backend 2>&1 | grep -i email

# Try password reset from the UI
# Or test via API (requires admin token):
curl -X POST http://localhost:3000/api/v1/admin/email/test \
  -H "Authorization: Bearer YOUR_ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"to_email": "your-test-email@example.com"}'
```

## Troubleshooting

### "failed to send" error in UI
- Check SMTP credentials are correct
- Check backend logs: `docker logs rustchat-backend`
- For Gmail: Make sure you're using App Password, not regular password

### Email not queued
- Check email provider is enabled: 
  ```sql
  SELECT enabled FROM mail_provider_settings;
  ```

### Check email outbox
```bash
docker exec rustchat-postgres psql -U rustchat -d rustchat -c "
SELECT status, attempt_count, recipient_email, error_message 
FROM email_outbox 
ORDER BY created_at DESC 
LIMIT 10;
"
```

## Available Email Workflows

| Workflow | Purpose |
|----------|---------|
| `user_registration` | Welcome email with verification |
| `password_reset` | Password reset link |
| `email_verification` | Email verification code |
| `offline_messages` | Missed message notifications |
| `announcements` | System announcements |

## Disable Email

If you want to disable email temporarily:

```bash
docker exec rustchat-postgres psql -U rustchat -d rustchat -c "
UPDATE mail_provider_settings SET enabled = false;
"
```

Disabling providers does **not** stop the background email worker from polling: the worker still claims `queued` rows and fails or retries them when no enabled provider is available.

## Delivery and retry semantics

- **Atomic claim:** workers claim one row at a time via a conditional `UPDATE ... WHERE status = 'queued'` that re-evaluates schedule/retry predicates under PostgreSQL row locking. Concurrent workers cannot both transition the same row from `queued` to `sending`.
- **Crash recovery:** rows left in `sending` for more than 600 seconds (`updated_at`) are reclaimed to `queued` by any running worker's next batch and claimed again. `reclaim` itself does not increment `attempt_count`; `schedule_retry` increments it, while permanent `mark_failed` leaves it unchanged.
- **Late outcome fencing:** `sent`/retry/failed outcome writes are fenced on `status = 'sending'` and the claim's exact `updated_at`, and record no event rows when the fence misses (stale outcomes are ignored as `StaleOutcome` without error logs or failure counters). On older images without this fence, a worker whose slow row was reclaimed after 600s could overwrite the newer owner's state or insert stale events.
- **At-least-once SMTP residual:** if a process crashes after the SMTP relay accepts a message but before the `sent` transaction commits, the row stays `sending` until lease reclaim and is delivered again. Generic SMTP provides no protocol idempotency key, and RustChat does not send a deterministic per-outbox `Message-ID` or guarantee relay/MUA deduplication. Plan downstream handling around possible duplicate delivery.
