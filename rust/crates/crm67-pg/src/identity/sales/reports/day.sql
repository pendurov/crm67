, blocks AS (
 SELECT t.*,k,row_number() OVER(PARTITION BY k ORDER BY CASE WHEN k='today' THEN important END DESC,
 CASE WHEN k='done' THEN finished WHEN k='overdue' THEN due END DESC,due,id) rn
 FROM tasks_day t CROSS JOIN bounds b CROSS JOIN LATERAL (VALUES
 ('important',pending AND important=1),('overdue',late),('today',planned AND upcoming),
 ('done',completed),('next',pending AND hi>today AND due>=end_at AND due<next_at),('plan',planned AND all_day=0)
 ) flags(k,keep) WHERE keep
), task_lists AS (
 SELECT k,jsonb_build_object('total',count(*),'items',coalesce(jsonb_agg((to_jsonb(blocks)-'rn'-'k')||jsonb_build_object('done',NOT pending)
 ORDER BY rn) FILTER(WHERE rn<=50),'[]')) block FROM blocks GROUP BY k
), lists AS (
 SELECT jsonb_object_agg(k,block) l,'{"items":[],"total":0}'::jsonb empty FROM task_lists
), own AS (SELECT * FROM events WHERE user_id=$6), changes AS (
 SELECT * FROM events WHERE owner_id=$6 AND user_id IS DISTINCT FROM $6
), leads AS (
 SELECT i.id,i.title,i.contact_name,i.company_name,i.source,i.created_at,i.pipeline_id,p.name pipeline
 FROM inbox_leads i JOIN pipelines p ON p.id=i.pipeline_id CROSS JOIN bounds
 WHERE inbox AND i.status='pending' AND i.pipeline_id=ANY($4)
), day_counts AS (
 SELECT i::date AS day,(SELECT count(*) FROM tasks_day WHERE (finished AT TIME ZONE 'Europe/Moscow')::date=i::date) done,
 (SELECT count(*) FROM tasks_day WHERE pending AND (due AT TIME ZONE 'Europe/Moscow')::date=i::date) open
 FROM bounds CROSS JOIN LATERAL generate_series(lo::timestamp,(hi-1)::timestamp,interval '1 day') i
)
SELECT jsonb_build_object('day',lo,'period',period,'owner',(SELECT to_jsonb(staff) FROM staff),
 'summary',jsonb_build_object('done',coalesce(l->'done'->'total','0'),'left',(SELECT count(*) FROM tasks_day WHERE planned AND pending),
 'actions',(SELECT count(*) FROM own),'yesterday',(SELECT count(*) FROM tasks_day WHERE finished>=start_at-interval '1 day' AND finished<start_at)),
 'important',coalesce(l->'important',empty),'overdue',coalesce(l->'overdue',empty)||jsonb_build_object(
 'ids',ARRAY(SELECT id FROM tasks_day WHERE late ORDER BY due DESC,id LIMIT 1000),
 'buckets',coalesce((SELECT jsonb_object_agg(age,n) FROM (SELECT age,count(*) n FROM tasks_day WHERE late GROUP BY age) b),'{}')),
 'done',coalesce(l->'done',empty),'today',coalesce(l->'today',empty),'next',coalesce(l->'next',empty),
 'timeline',CASE WHEN kind='day' THEN jsonb_build_object('kind','hours','items',coalesce(l->'plan'->'items','[]'),
 'untimed',(SELECT count(*) FROM tasks_day WHERE planned AND pending AND all_day=1))
 ELSE jsonb_build_object('kind','days','days',(SELECT jsonb_agg(to_jsonb(day_counts) ORDER BY day) FROM day_counts)) END,
 'work',(SELECT jsonb_build_object('hours',hours,'first',(SELECT min(created_at) FROM own),'last',(SELECT max(created_at) FROM own)) FROM work WHERE EXISTS(SELECT FROM own)),
 'no_task',jsonb_build_object('total',(SELECT count(*) FROM idle),'items',ARRAY(SELECT to_jsonb(idle) FROM idle ORDER BY updated_at,id LIMIT 50)),
 'requests',jsonb_build_object('total',(SELECT count(*) FROM leads),'items',ARRAY(SELECT to_jsonb(leads) FROM leads ORDER BY created_at DESC,id LIMIT 50)),
 'actions',jsonb_build_object('total',(SELECT count(*) FROM own),'items',ARRAY(SELECT to_jsonb(own) FROM own ORDER BY created_at DESC,id DESC LIMIT 50)),
 'changes',jsonb_build_object('total',(SELECT count(*) FROM changes),'span',kind,'deals',(SELECT count(DISTINCT deal_id) FROM changes),
 'items',ARRAY(SELECT to_jsonb(changes) FROM changes ORDER BY created_at DESC,id DESC LIMIT 50)))::text FROM bounds CROSS JOIN lists
