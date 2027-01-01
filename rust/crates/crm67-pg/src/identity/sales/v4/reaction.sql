-- CRM 67 — изменённая версия today CRM, 2027-01-01.
, times AS (
 SELECT d.id,d.name,d.pipeline_id,d.stage_id status_id,d.owner_id responsible_user_id,d.owner,
 floor(extract(epoch FROM d.created_at))::bigint created_at,d.working created_in_working_hours,
 floor(extract(epoch FROM first_touch))::bigint first_touch_at,
 floor(60*reaction)::bigint reaction_seconds,
 crm67_business_seconds(d.created_at,d.first_touch,f->'settings') reaction_business_seconds,
 CASE WHEN d.first_touch IS NULL AND d.kind='active' THEN greatest(0,floor(extract(epoch FROM now()-d.created_at))) END waiting_seconds
 FROM facts d CROSS JOIN bounds WHERE d.fresh
), measures AS (
 SELECT grouping(responsible_user_id) g,grouping(created_in_working_hours) w,responsible_user_id,max(owner) name,created_in_working_hours,
 jsonb_build_object('leads',count(*),'touched',count(first_touch_at),'not_touched',count(*)-count(first_touch_at),
 'median_seconds',percentile_cont(.5) WITHIN GROUP (ORDER BY reaction_seconds),
 'median_business_seconds',percentile_cont(.5) WITHIN GROUP (ORDER BY reaction_business_seconds),
 'within_15m_business_pct',round(100.0*count(*) FILTER(WHERE reaction_business_seconds<=900)/nullif(count(*),0),1),
 'within_1h_business_pct',round(100.0*count(*) FILTER(WHERE reaction_business_seconds<=3600)/nullif(count(*),0),1)) item
 FROM times GROUP BY GROUPING SETS((),(responsible_user_id),(created_in_working_hours))
)
SELECT jsonb_build_object('total',(SELECT item FROM measures WHERE g=1 AND w=1),
 'working_hours',coalesce((SELECT item FROM measures WHERE w=0 AND created_in_working_hours),'{"leads":0,"touched":0,"not_touched":0}'),
 'off_hours',coalesce((SELECT item FROM measures WHERE w=0 AND NOT created_in_working_hours),'{"leads":0,"touched":0,"not_touched":0}'),
 'by_responsible',ARRAY(SELECT item||jsonb_build_object('responsible_user_id',responsible_user_id,'name',name) FROM measures WHERE g=0 ORDER BY responsible_user_id),
 '_embedded',jsonb_build_object('leads',ARRAY(SELECT to_jsonb(t)-'owner' FROM times t ORDER BY created_at DESC,id DESC LIMIT 1000))
)::text
