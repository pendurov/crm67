-- CRM 67 — изменённая версия today CRM, 2027-01-02.
-- Only an explicit disconnect should persist when a provisioned service returns.
ALTER TABLE integration_links ADD COLUMN hosted_paused boolean NOT NULL DEFAULT false;
-- Older installations did not distinguish pauses from unavailable services.
UPDATE integration_links SET hosted_paused=true WHERE hosted_id IS NOT NULL AND active=0;
