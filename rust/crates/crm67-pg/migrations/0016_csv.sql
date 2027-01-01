-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- One active CSV source per installation. The original bytes never enter the job view.
CREATE TABLE crm67_csv_source (
    job_id bigint PRIMARY KEY REFERENCES migration_jobs(id) ON DELETE CASCADE,
    singleton boolean NOT NULL UNIQUE DEFAULT true CHECK (singleton),
    payload bytea NOT NULL CHECK(octet_length(payload) BETWEEN 1 AND 20971520)
);
CREATE TABLE crm67_csv_pipelines (
    source_key text PRIMARY KEY,
    pipeline_id bigint NOT NULL UNIQUE REFERENCES pipelines(id) ON DELETE CASCADE
);
