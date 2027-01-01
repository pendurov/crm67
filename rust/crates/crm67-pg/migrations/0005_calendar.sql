-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Historical bulk imports can contain free-form dates. Keep the original value.
CREATE FUNCTION crm67_due(raw text) RETURNS timestamptz LANGUAGE plpgsql STABLE STRICT
SET timezone = 'UTC' AS $$
BEGIN
    IF raw !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN RETURN NULL; END IF;
    RETURN raw::timestamptz;
EXCEPTION WHEN data_exception THEN RETURN NULL;
END;
$$;
CREATE INDEX tasks_calendar ON tasks(owner_id,due_at,id) WHERE deleted_at IS NULL AND completed_at IS NULL;
