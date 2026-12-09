-- `edit_history` is server-owned; values that predate E1-T8 were client-supplied.
UPDATE posts
SET props = props - 'edit_history'
WHERE props IS NOT NULL
  AND jsonb_typeof(props) = 'object'
  AND props ? 'edit_history';
