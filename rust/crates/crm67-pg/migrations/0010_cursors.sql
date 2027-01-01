-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Store only a digest of each random page token, bound to its filter and API key.
CREATE TABLE crm67_cursors(
 token_hash text PRIMARY KEY,
 key_id bigint NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
 filter_hash text NOT NULL,
 message_id bigint NOT NULL REFERENCES deal_communications(id) ON DELETE CASCADE,
 expires_at timestamptz NOT NULL DEFAULT now()+interval '1 hour'
);
CREATE INDEX crm67_cursor_expiry ON crm67_cursors(expires_at);
