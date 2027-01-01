-- CRM 67 — изменённая версия today CRM, 2027-01-01.
WITH clock AS (
 SELECT (now() AT TIME ZONE 'Europe/Moscow')::date today,$1::text kind,$9::bool inbox
), anchor AS (
 SELECT *,coalesce(nullif($2,'')::date,today) a,nullif($3,'')::date b FROM clock
), span AS (
 SELECT *,CASE kind WHEN 'range' THEN least(a,b) WHEN 'month' THEN date_trunc('month',a)::date
 WHEN 'week' THEN date_trunc('week',a)::date ELSE a END lo FROM anchor
), dates AS (
 SELECT *,CASE kind WHEN 'range' THEN least(lo+92,greatest(a,b))+1 WHEN 'month' THEN (lo+interval '1 month')::date
 WHEN 'week' THEN lo+7 ELSE lo+1 END hi FROM span
), bounds AS (
 SELECT *,lo::timestamp AT TIME ZONE 'Europe/Moscow' start_at,hi::timestamp AT TIME ZONE 'Europe/Moscow' end_at,
 (CASE kind WHEN 'month' THEN hi+interval '1 month' WHEN 'week' THEN hi+interval '7 days'
 WHEN 'range' THEN hi::timestamp ELSE hi+interval '1 day' END) AT TIME ZONE 'Europe/Moscow' next_at,
 jsonb_build_object('kind',kind,'from',lo,'to',hi-1,'past',hi<=today) period FROM dates
), staff AS (
 SELECT u.id,u.name FROM users u JOIN roles r ON r.id=u.role_id WHERE r.kind<>'guest' AND u.disabled_at IS NULL
 AND ($5::bigint[] IS NULL OR u.id=ANY($5)) AND ($6::bigint IS NULL OR u.id=$6)
), visible AS NOT MATERIALIZED (
 SELECT d.id,d.owner_id,d.name,d.updated_at,d.contact_id,s.kind,s.name stage FROM deals d JOIN stages s ON s.id=d.stage_id
 WHERE s.pipeline_id=ANY($4::bigint[]) AND d.deleted_at IS NULL AND ($5 IS NULL OR d.owner_id=ANY($5))
), task_data AS (
 SELECT t.id,t.title,t.task_type,t.due_at,t.all_day,t.duration_minutes,t.important,t.completed_at,
 t.deal_id,d.name deal_name,t.owner_id,t.contact_id,c.name contact_name,t.company_id,o.name company_name,
 crm67_due(t.due_at) due,crm67_due(t.completed_at) finished,t.completed_at IS NULL pending
 FROM tasks t JOIN staff u ON u.id=t.owner_id LEFT JOIN visible d ON d.id=t.deal_id
 LEFT JOIN contacts c ON c.id=t.contact_id LEFT JOIN companies o ON o.id=t.company_id
 WHERE t.deleted_at IS NULL AND (t.deal_id IS NULL AND $7 OR d.id IS NOT NULL)
 AND c.deleted_at IS NULL AND o.deleted_at IS NULL
), tasks_day AS (
 SELECT t.*,due>=start_at AND due<end_at planned,finished>=start_at AND finished<end_at completed,
 pending AND due<now() late,CASE WHEN hi<=today THEN true ELSE pending AND due>=now() END upcoming,
 CASE today-(due AT TIME ZONE 'Europe/Moscow')::date WHEN 0 THEN 'today' WHEN 1 THEN 'yesterday'
 ELSE CASE WHEN today-(due AT TIME ZONE 'Europe/Moscow')::date<7 THEN 'week' ELSE 'older' END END age
 FROM task_data t CROSS JOIN bounds
), idle AS (
 SELECT d.id,d.name,d.owner_id,d.stage,d.updated_at,c.name contact_name FROM visible d JOIN staff u ON u.id=d.owner_id
 LEFT JOIN contacts c ON c.id=d.contact_id AND c.deleted_at IS NULL
 WHERE d.kind='active' AND NOT EXISTS(SELECT FROM tasks t WHERE t.deal_id=d.id AND t.deleted_at IS NULL AND t.completed_at IS NULL)
), events AS (
 SELECT a.id,a.user_id,a.deal_id,d.name deal_name,d.owner_id,a.event,a.created_at,u.name author,
 extract(hour FROM a.created_at AT TIME ZONE 'Europe/Moscow')::int h
 FROM activity a JOIN visible d ON d.id=a.deal_id LEFT JOIN users u ON u.id=a.user_id CROSS JOIN bounds
 WHERE $8 AND a.created_at>=start_at AND a.created_at<end_at
), hourly AS (
 SELECT user_id,h,count(*) n FROM events GROUP BY user_id,h
), work AS (
 SELECT u.id,u.name,(SELECT jsonb_agg(coalesce(n,0) ORDER BY i) FROM generate_series(0,23) i LEFT JOIN hourly x ON x.h=i AND x.user_id=u.id) hours
 FROM staff u
)
