-- CRM 67 — изменённая версия today CRM, 2027-01-01.
WITH bounds AS (
 SELECT $1::text::date::timestamp AT TIME ZONE 'Europe/Moscow' lo,
        ($2::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow' hi
), visible AS NOT MATERIALIZED (
 SELECT d.id,d.name,s.pipeline_id FROM deals d JOIN stages s ON s.id=d.stage_id
 WHERE ($3::bigint[] IS NULL OR d.owner_id=ANY($3)) AND s.pipeline_id=ANY($4::bigint[])
), events AS (
 SELECT 'a'||a.id key,'deal' entity_type,d.id entity_id,d.name entity_name,d.pipeline_id,a.user_id,a.event,a.created_at,a.via,
 CASE WHEN a.user_id IS NULL OR a.event LIKE 'Триггер%' THEN 'system'
 WHEN a.event LIKE 'Этап%' THEN 'stage' WHEN a.event LIKE 'Задача выполнена%' THEN 'task_done'
 WHEN a.event LIKE 'Задача создана%' THEN 'task_new' WHEN a.event LIKE 'Задача%' THEN 'task_edit'
 WHEN a.event ILIKE '%заметк%' THEN 'note' WHEN a.event ILIKE '%файл%' THEN 'file'
 WHEN a.event ILIKE '%создан%' THEN 'created' WHEN a.event ILIKE '%удал%' THEN 'deleted' ELSE 'edit' END type
 FROM activity a JOIN visible d ON d.id=a.deal_id CROSS JOIN bounds WHERE a.created_at>=lo AND a.created_at<hi
 UNION ALL
 SELECT 'c'||c.id,'deal',d.id,d.name,d.pipeline_id,c.user_id,
 CASE c.direction WHEN 'incoming' THEN 'Входящее' ELSE 'Исходящее' END||' · '||left(coalesce(nullif(c.subject,''),c.body),160),
 crm67_due(c.created_at),NULL,CASE WHEN c.user_id IS NULL THEN 'system' ELSE c.kind END
 FROM deal_communications c JOIN visible d ON d.id=c.deal_id CROSS JOIN bounds
 WHERE c.created_at>=to_char(lo AT TIME ZONE 'UTC','YYYY-MM-DD') AND c.created_at<to_char(hi AT TIME ZONE 'UTC','YYYY-MM-DD')||'Z'
 AND crm67_due(c.created_at)>=lo AND crm67_due(c.created_at)<hi
 UNION ALL
 SELECT 'e'||e.id,e.entity_type,e.entity_id,coalesce(c.name,o.name),NULL,e.user_id,e.event,e.created_at,e.via,
 CASE WHEN e.user_id IS NULL THEN 'system' WHEN e.event ILIKE '%создан%' THEN 'created' WHEN e.event ILIKE '%удал%' THEN 'deleted' WHEN e.event ILIKE '%заметк%' THEN 'note' ELSE 'edit' END
 FROM entity_activity e LEFT JOIN contacts c ON e.entity_type='contact' AND c.id=e.entity_id
 LEFT JOIN companies o ON e.entity_type='company' AND o.id=e.entity_id CROSS JOIN bounds
 WHERE $5 AND e.created_at>=lo AND e.created_at<hi
 UNION ALL
 SELECT 'x'||x.id,x.target_type,x.target_id,x.target_name,NULL,x.user_id,CASE WHEN x.target_type='user' THEN x.target_name||': '||x.event ELSE x.event END,x.created_at,x.via,'access'
 FROM access_activity x CROSS JOIN bounds WHERE $6 AND x.created_at>=lo AND x.created_at<hi
), filtered AS (
 SELECT e.*,u.name user_name,e.created_at AT TIME ZONE 'Europe/Moscow' local_at
 FROM events e LEFT JOIN users u ON u.id=e.user_id
 WHERE ($3 IS NULL OR e.user_id=ANY($3)) AND ($7::bigint[] IS NULL OR e.user_id=ANY($7))
 AND ($8::text[] IS NULL OR type=ANY($8)) AND (NOT $9 OR (e.user_id IS NOT NULL AND type<>'system'))
 AND ($10='' OR strpos(crm67_lower(concat_ws(' ',event,entity_name,u.name)),crm67_lower($10))>0)
 AND to_char(e.created_at AT TIME ZONE 'Europe/Moscow','HH24:MI') BETWEEN $11 AND $12
)
