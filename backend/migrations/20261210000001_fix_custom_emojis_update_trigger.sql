-- The `custom_emojis` table names its timestamp column `update_at`, but its
-- trigger reused the generic `update_updated_at_column()` helper that writes
-- `NEW.updated_at`. Every UPDATE on `custom_emojis` therefore aborted with
-- `record "new" has no field "updated_at"`, which made
-- `DELETE /api/v4/emoji/{emoji_id}` (a soft delete) return 500.
--
-- Give the table a trigger that writes the column it actually has.

CREATE OR REPLACE FUNCTION update_custom_emojis_update_at_column()
RETURNS TRIGGER AS $$
BEGIN
    NEW.update_at = NOW();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS update_custom_emojis_updated_at ON custom_emojis;

CREATE TRIGGER update_custom_emojis_update_at
    BEFORE UPDATE ON custom_emojis
    FOR EACH ROW
    EXECUTE FUNCTION update_custom_emojis_update_at_column();
