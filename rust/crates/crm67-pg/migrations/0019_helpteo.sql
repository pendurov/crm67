-- CRM 67 — изменённая версия today CRM, 2027-01-02.
CREATE TABLE helpteo_channels (
 hosted_id text PRIMARY KEY,
 endpoint text NOT NULL,
 codes text[] NOT NULL
);
ALTER TABLE integration_links ADD COLUMN helpteo_owner_id bigint REFERENCES users(id) ON DELETE SET NULL;
ALTER TABLE chat_rooms ADD COLUMN assigned_to bigint REFERENCES users(id) ON DELETE SET NULL;
ALTER TABLE inbox_leads ADD COLUMN assigned_to bigint REFERENCES users(id) ON DELETE SET NULL;
CREATE FUNCTION crm67_helpteo_owner(bigint,bigint) RETURNS bigint LANGUAGE sql STABLE STRICT AS $$
SELECT u.id FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND u.disabled_at IS NULL AND r.kind<>'guest' AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())) AND (r.pipeline_scope='all' OR EXISTS(SELECT FROM user_pipelines WHERE user_id=u.id AND pipeline_id=$2))
$$;
