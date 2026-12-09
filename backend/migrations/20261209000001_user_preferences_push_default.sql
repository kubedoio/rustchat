-- Align the auto-created default with the UI (`mentions`) while preserving rows the user actually updated.
ALTER TABLE user_preferences ALTER COLUMN notify_push SET DEFAULT 'mentions';

UPDATE user_preferences
SET notify_push = 'mentions'
WHERE notify_push = 'all'
  AND updated_at IS NOT DISTINCT FROM created_at;
