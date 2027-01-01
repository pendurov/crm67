-- CRM 67 — изменённая версия today CRM, 2027-01-01.
WITH period AS (
    SELECT $3::text::date::timestamp AT TIME ZONE 'Europe/Moscow' AS start_at,
           ($4::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow' AS end_at
), scoped AS (
    SELECT d.id,d.price,d.created_at,s.kind,
           d.created_at>=p.start_at AND d.created_at<p.end_at AS fresh,
           h.closed>=p.start_at AND h.closed<p.end_at AS closed
    FROM deals d JOIN stages s ON s.id=d.stage_id CROSS JOIN period p
    LEFT JOIN LATERAL (
        SELECT max(created_at) AS closed FROM deal_stage_history
        WHERE deal_id=d.id AND to_stage_id=s.id AND s.kind IN ('won','lost')
    ) h ON true
    WHERE d.deleted_at IS NULL AND s.pipeline_id=ANY($1::bigint[])
      AND ($2::bigint[] IS NULL OR d.owner_id=ANY($2))
      AND (NOT $5 OR (d.created_at>=p.start_at AND d.created_at<p.end_at))
), monthly AS (
    SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow','YYYY-MM') AS month,count(*) AS leads
    FROM scoped WHERE fresh GROUP BY 1
), totals AS (
    SELECT count(*) FILTER(WHERE fresh)::text AS leads,
           count(*) FILTER(WHERE kind='won' AND closed)::text AS won,
           coalesce(sum(price) FILTER(WHERE kind='won' AND closed),0)::text AS amount,
           count(*) FILTER(WHERE kind='lost' AND closed)::text AS lost,
           count(*) FILTER(WHERE kind='active')::text AS open,
           count(*) FILTER(WHERE kind='active' AND NOT EXISTS(
               SELECT FROM tasks t WHERE t.deal_id=d.id AND t.deleted_at IS NULL AND t.completed_at IS NULL
           ))::text AS no_task,
           count(*) FILTER(WHERE kind='active' AND EXISTS(
               SELECT FROM tasks t WHERE t.deal_id=d.id AND t.deleted_at IS NULL AND t.completed_at IS NULL
                 AND crm67_due(t.due_at)<now()
           ))::text AS late
    FROM scoped d
)
SELECT (to_jsonb(totals)||jsonb_build_object('by_month',
    (SELECT coalesce(jsonb_agg(to_jsonb(m) ORDER BY month),'[]') FROM monthly m)))::text FROM totals
