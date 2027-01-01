-- CRM 67 — изменённая версия today CRM, 2027-01-02.
-- Fetch one page at a time. History IDs break ties between transitions in the same second.
WITH steps AS (
  SELECT id, deal_id, to_stage_id status_id, to_pipeline_id pipeline_id, to_stage_name name,
         date_trunc('second',created_at) entered,
         lead(date_trunc('second',created_at)) OVER seq departed,
         lead(to_stage_id) OVER seq next_status_id
  FROM deal_stage_history WHERE deal_id=ANY($1)
  WINDOW seq AS (PARTITION BY deal_id ORDER BY id)
), visits AS (
  SELECT *, greatest(0,extract(epoch FROM coalesce(departed,now())-entered))::bigint seconds,
         crm67_business_seconds(entered,coalesce(departed,now()),$2::text::jsonb) business_seconds,
         extract(epoch FROM entered)::bigint entered_at,extract(epoch FROM departed)::bigint left_at
  FROM steps
)
SELECT deal_id,(to_jsonb(v)-'entered'-'departed'-'deal_id'-'id')::text
FROM visits v ORDER BY deal_id,id
