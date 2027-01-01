, open_rows AS (SELECT * FROM facts WHERE kind='active'),
issues AS (
 SELECT id,name,owner_id,owner,stage,stage_id,sort_order,pipeline_id,idle_days,first_touch,no_task,overdue_count,overdue_days,overdue_due,overdue_type,
 CASE WHEN no_task THEN idle_days ELSE overdue_days END problem_days FROM open_rows WHERE no_task OR overdue_count>0
), groups AS (
 SELECT mode,stage_id id,stage name,sort_order AS "order",count(*) AS count FROM issues
 CROSS JOIN LATERAL (VALUES('both',true),('no_task',no_task),('overdue',overdue_count>0)) x(mode,keep)
 WHERE keep GROUP BY mode,stage_id,stage,sort_order
), facets AS (
 SELECT mode,jsonb_build_object('total',sum(count),'stages',jsonb_agg(to_jsonb(g)-'mode' ORDER BY "order",id)) data FROM groups g GROUP BY mode
), managers AS (
 SELECT owner_id id,owner name,count(*) FILTER(WHERE overdue_count>0) overdue,count(*) FILTER(WHERE no_task) no_task,
 count(*) FILTER(WHERE abandoned) abandoned,count(*) open FROM open_rows WHERE owner_id IS NOT NULL GROUP BY owner_id,owner
), filtered AS (
 SELECT i.* FROM issues i CROSS JOIN bounds WHERE (f->>'mode'='both' OR (f->>'mode'='no_task' AND no_task) OR (f->>'mode'='overdue' AND overdue_count>0))
 AND (NOT f?'stage' OR stage_id=(f->>'stage')::bigint)
), batch AS (
 SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY problem_days DESC,id),'[]') items FROM
 (SELECT * FROM filtered ORDER BY problem_days DESC,id LIMIT (SELECT lim FROM bounds) OFFSET (SELECT off_n FROM bounds)) t
)
SELECT jsonb_build_object('control',items,'page',jsonb_build_object('items',items,'total',(SELECT count(*) FROM filtered)),
 'control_open',coalesce((SELECT jsonb_object_agg(stage_id,n) FROM (SELECT stage_id,count(*) n FROM open_rows GROUP BY stage_id) x),'{}'),
 'control_people',ARRAY(SELECT to_jsonb(m) FROM managers m ORDER BY overdue+no_task DESC,id),
 'control_facets',coalesce((SELECT jsonb_object_agg(mode,data) FROM facets),'{}'))::text FROM batch
