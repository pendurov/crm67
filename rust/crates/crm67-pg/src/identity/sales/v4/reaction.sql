-- CRM 67 — изменённая версия today CRM, 2027-01-02.
, times AS (
 SELECT d.id,d.name,d.pipeline_id,d.stage_id status_id,d.owner_id responsible_user_id,d.owner,
 floor(extract(epoch FROM d.created_at))::bigint created_at,d.working created_in_working_hours,
 floor(extract(epoch FROM first_touch))::bigint first_touch_at,
 floor(extract(epoch FROM first_touch))::bigint-floor(extract(epoch FROM d.created_at))::bigint reaction_seconds,
 crm67_business_seconds(d.created_at,d.first_touch,f->'settings') reaction_business_seconds,
 CASE WHEN d.first_touch IS NULL AND d.kind='active' THEN floor(extract(epoch FROM now()))-floor(extract(epoch FROM d.created_at)) END waiting_seconds
 FROM facts d CROSS JOIN bounds WHERE d.fresh
), measures AS (
 SELECT grouping(responsible_user_id) g,grouping(created_in_working_hours) w,responsible_user_id,
 max(owner) FILTER(WHERE responsible_user_id IS NOT NULL) name,created_in_working_hours,
 jsonb_build_object('leads',count(*),'touched',count(first_touch_at),'not_touched',count(*)-count(first_touch_at),
 'median_seconds',floor(.5+percentile_cont(.5) WITHIN GROUP (ORDER BY reaction_seconds)),
 'median_business_seconds',floor(.5+percentile_cont(.5) WITHIN GROUP (ORDER BY reaction_business_seconds)),
 'within_15m_business_pct',round(100.0*count(*) FILTER(WHERE reaction_business_seconds<=900)/nullif(count(*),0),1),
 'within_1h_business_pct',round(100.0*count(*) FILTER(WHERE reaction_business_seconds<=3600)/nullif(count(*),0),1)) item
 FROM times GROUP BY GROUPING SETS((),(responsible_user_id),(created_in_working_hours))
), requests AS (
 SELECT status,crm67_due(created_at) started,crm67_due(resolved_at) finished
 FROM inbox_leads CROSS JOIN bounds
 WHERE pipeline_id=ANY($3) AND crm67_due(created_at)>=lo AND crm67_due(created_at)<hi
), late AS (
 -- Current workload is independent of the report period and selected pipelines.
 SELECT t.id,t.owner_id,crm67_due(t.due_at) due,
 row_number() OVER (PARTITION BY t.owner_id ORDER BY t.due_at,t.id) pos,
 count(*) OVER (PARTITION BY t.owner_id) amount
 FROM tasks t LEFT JOIN deals d ON d.id=t.deal_id
 WHERE t.deleted_at IS NULL AND t.completed_at IS NULL AND t.due_at IS NOT NULL
 AND crm67_due(t.due_at)<date_trunc('second',now()) AND d.deleted_at IS NULL
 AND ($4::bigint[] IS NULL OR t.owner_id=ANY($4))
), workload AS (
 SELECT t.owner_id responsible_user_id,max(u.name) name,max(l.amount) count,
 floor(extract(epoch FROM min(l.due)))::bigint oldest_due_at,min(t.id) FILTER(WHERE pos=1) first_id,
 jsonb_agg(jsonb_build_object('id',t.id,'text',t.title,'complete_till',floor(extract(epoch FROM l.due)),
 'overdue_seconds',floor(extract(epoch FROM now()))-floor(extract(epoch FROM l.due)),
 'entity_id',coalesce(t.deal_id,c.id,co.id),'entity_type',CASE WHEN t.deal_id IS NOT NULL THEN 'leads'
 WHEN c.id IS NOT NULL THEN 'contacts' WHEN co.id IS NOT NULL THEN 'companies' END) ORDER BY l.pos) tasks
 FROM late l JOIN tasks t ON t.id=l.id LEFT JOIN users u ON u.id=t.owner_id
 LEFT JOIN contacts c ON c.id=t.contact_id AND c.deleted_at IS NULL
 LEFT JOIN companies co ON co.id=t.company_id AND co.deleted_at IS NULL
 WHERE l.pos<=20 GROUP BY t.owner_id
), empty_speed AS (
 SELECT '{"leads":0,"touched":0,"not_touched":0,"median_seconds":null,"median_business_seconds":null,
 "within_15m_business_pct":null,"within_1h_business_pct":null}'::jsonb blank
)
SELECT jsonb_build_object('total',(SELECT item FROM measures WHERE g=1 AND w=1),
 'working_hours',coalesce((SELECT item FROM measures WHERE w=0 AND created_in_working_hours),blank),
 'off_hours',coalesce((SELECT item FROM measures WHERE w=0 AND NOT created_in_working_hours),blank),
 'outbound_pipeline_id',ARRAY(SELECT p FROM unnest($3) p WHERE EXISTS(SELECT FROM times WHERE pipeline_id=p)
 AND EXISTS(SELECT FROM stages s JOIN report_stage_roles r ON r.stage_id=s.id WHERE s.pipeline_id=p AND r.role='first_touch')),
 'inbox',(SELECT jsonb_build_object('received',count(*),'pending',count(*) FILTER(WHERE status='pending'),'resolved',count(finished),
 'median_seconds',floor(.5+percentile_cont(.5) WITHIN GROUP (ORDER BY floor(extract(epoch FROM finished))-floor(extract(epoch FROM started)))),
 'median_business_seconds',floor(.5+percentile_cont(.5) WITHIN GROUP (ORDER BY crm67_business_seconds(started,finished,f->'settings'))))
 FROM requests CROSS JOIN bounds),
 'overdue_tasks',ARRAY(SELECT to_jsonb(w)-'first_id' FROM workload w ORDER BY oldest_due_at,first_id),
 'by_responsible',ARRAY(SELECT item||jsonb_build_object('responsible_user_id',responsible_user_id,'name',name) FROM measures WHERE g=0 ORDER BY responsible_user_id),
 '_embedded',jsonb_build_object('leads',ARRAY(SELECT to_jsonb(t)-'owner' FROM times t ORDER BY created_at DESC,id DESC LIMIT 500))
)::text FROM empty_speed
