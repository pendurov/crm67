-- CRM 67 — изменённая версия today CRM, 2027-01-02.
, spans AS (
 SELECT true current_period,lo start_at,hi end_at FROM bounds UNION ALL SELECT false,prev,lo FROM bounds
), counts AS (
 SELECT u.id,u.name,current_period,
 count(*) FILTER(WHERE first_touch>=start_at AND first_touch<end_at) first_touches,
 count(*) FILTER(WHERE replied_at>=start_at AND replied_at<end_at) replied,
 count(*) FILTER(WHERE proposal_at>=start_at AND proposal_at<end_at) proposal,
 count(*) FILTER(WHERE meeting_at>=start_at AND meeting_at<end_at) meeting,
 count(*) FILTER(WHERE kind='won' AND entered>=start_at AND entered<end_at) won,
 coalesce(sum(price) FILTER(WHERE kind='won' AND entered>=start_at AND entered<end_at),0) revenue,
 round(avg(price) FILTER(WHERE price>0 AND kind='won' AND entered>=start_at AND entered<end_at)) avg_check,
 floor(.5+percentile_cont(.5) WITHIN GROUP(ORDER BY reaction) FILTER(WHERE created_at>=start_at AND created_at<end_at AND (working OR outbound))) reaction_min,
 count(*) FILTER(WHERE first_touch>=start_at AND first_touch<end_at AND replied_at IS NOT NULL) converted,
 count(*) FILTER(WHERE first_touch>=start_at AND first_touch<end_at AND proposal_at IS NOT NULL) proposed,
 count(*) FILTER(WHERE first_touch>=start_at AND first_touch<end_at AND meeting_at IS NOT NULL) met,
 count(*) FILTER(WHERE first_touch>=start_at AND first_touch<end_at AND kind='won') successes,
 CASE WHEN current_period THEN count(*) FILTER(WHERE no_task) END no_task,
 CASE WHEN current_period THEN count(*) FILTER(WHERE abandoned) END abandoned,
 CASE WHEN current_period THEN count(*) FILTER(WHERE kind='active') END open
 FROM (SELECT id,name FROM users WHERE
 ($4::bigint[] IS NOT NULL AND id=ANY($4)) OR ($4 IS NULL AND id NOT IN (SELECT id FROM service))) u
 CROSS JOIN spans LEFT JOIN facts d ON d.owner_id=u.id GROUP BY u.id,u.name,current_period
), events AS (
 -- Activity follows the author even when somebody else owns the deal.
 SELECT user_id id,created_at at_time,'move' action FROM moves WHERE from_stage_id IS NOT NULL AND human
 UNION ALL SELECT c.user_id,crm67_due(c.created_at),'message' FROM deal_communications c
 JOIN selected d ON d.id=c.deal_id WHERE c.direction='outgoing'
 UNION ALL SELECT owner_id,finished,CASE WHEN due IS NULL THEN 'done' WHEN finished<=due+interval '1 minute' THEN 'timely' ELSE 'late' END
 FROM task_dates WHERE NOT pending
 UNION ALL SELECT owner_id,now(),'overdue' FROM task_dates WHERE pending AND due<now()
 UNION ALL SELECT user_id,created_at,'ping' FROM moves WHERE human AND role='ping'
), totals AS (
 SELECT id,current_period,count(*) FILTER(WHERE action='ping') pings,count(*) FILTER(WHERE action='move') moves,
 count(*) FILTER(WHERE action='overdue') overdue,count(*) FILTER(WHERE action='message') messages,count(*) FILTER(WHERE action IN ('timely','late','done')) tasks_done,
 count(*) FILTER(WHERE action IN ('timely','late')) due_closed,
 round(100.0*count(*) FILTER(WHERE action='timely')/nullif(count(*) FILTER(WHERE action IN ('timely','late')),0),1) on_time_pct
 FROM events JOIN spans ON CASE WHEN action='overdue' THEN current_period ELSE at_time>=start_at AND at_time<end_at END
 WHERE id IS NOT NULL AND id NOT IN (SELECT id FROM service) GROUP BY id,current_period
), stats AS (
 SELECT c.*,CASE WHEN current_period THEN coalesce(overdue,0) END overdue,coalesce(pings,0) pings,coalesce(moves,0) moves,coalesce(messages,0) messages,coalesce(tasks_done,0) tasks_done,coalesce(due_closed,0) due_closed,on_time_pct,
 round(100.0*converted/nullif(first_touches,0),1) replied_pct,round(100.0*proposed/nullif(first_touches,0),1) proposal_pct,
 round(100.0*met/nullif(first_touches,0),1) meeting_pct,round(100.0*successes/nullif(first_touches,0),1) won_pct
 FROM counts c LEFT JOIN totals USING(id,current_period)
), managers AS (
 SELECT c.id,c.name,c.first_touches cohort,c.due_closed,
 (SELECT jsonb_object_agg(k,jsonb_build_object('v',to_jsonb(c)->k,'prev',to_jsonb(p)->k)) FROM jsonb_object_keys(to_jsonb(c)) k
 WHERE k NOT IN ('current_period','id','name','converted','proposed','met','successes','due_closed')) AS values
 FROM stats c JOIN stats p ON p.id=c.id AND NOT p.current_period WHERE c.current_period
 AND ($4 IS NOT NULL OR c.open+c.first_touches+c.pings+c.messages+c.tasks_done+c.moves+c.replied+c.proposal+c.meeting+c.won+coalesce(c.reaction_min,0)>0)
)
SELECT jsonb_build_object('period',jsonb_build_object('working_days',wd),'managers',ARRAY(SELECT to_jsonb(m) FROM managers m ORDER BY cohort+(values->'open'->>'v')::bigint DESC,id))::text FROM bounds
