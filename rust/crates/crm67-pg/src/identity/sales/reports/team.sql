, totals AS (
 SELECT owner_id,count(*) FILTER(WHERE late) overdue,count(*) FILTER(WHERE planned AND upcoming) today,
 count(*) FILTER(WHERE completed) done FROM tasks_day GROUP BY owner_id
), activity_counts AS (
 SELECT user_id,count(*) actions,(array_agg(to_jsonb(events) ORDER BY created_at DESC,id DESC))[1] last FROM events GROUP BY user_id
), rows AS (
 SELECT w.*,coalesce(t.overdue,0) overdue,coalesce(t.today,0) today,coalesce(t.done,0) done,
 coalesce(a.actions,0) actions,a.last,coalesce(i.n,0) no_task
 FROM work w LEFT JOIN totals t ON t.owner_id=w.id LEFT JOIN activity_counts a ON a.user_id=w.id
 LEFT JOIN (SELECT owner_id,count(*) n FROM idle GROUP BY owner_id) i ON i.owner_id=w.id
)
SELECT jsonb_build_object('day',lo,'period',period,'rows',coalesce((SELECT jsonb_agg(to_jsonb(rows) ORDER BY name,id) FROM rows),'[]'))::text FROM bounds
