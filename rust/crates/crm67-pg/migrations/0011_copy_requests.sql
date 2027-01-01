-- CRM 67 — изменённая версия today CRM, 2027-01-01.
CREATE TABLE crm67_copy_requests (
  key_id bigint NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
  request_id text NOT NULL,
  fingerprint text NOT NULL,
  result jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(key_id,request_id)
);
CREATE INDEX crm67_copy_expiry ON crm67_copy_requests(created_at);
