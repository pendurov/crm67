-- CRM 67 — изменённая версия today CRM, 2027-01-02.
WITH params AS (
 SELECT $1::text::date a,$2::text::date b,$5::jsonb f
), bounds AS (
 SELECT f,a::timestamp AT TIME ZONE 'Europe/Moscow' lo,(b+1)::timestamp AT TIME ZONE 'Europe/Moscow' hi,
 (a-(b-a+1))::timestamp AT TIME ZONE 'Europe/Moscow' prev,
 (SELECT count(*) FROM generate_series(a::timestamp,b::timestamp,interval '1 day') dt
 WHERE f->'settings'->'work_days' @> jsonb_build_array(extract(dow FROM dt)::int)) wd,
 (f->>'limit')::int lim,(f->>'offset')::bigint off_n FROM params
), stage_rules AS (
 SELECT s.id,s.pipeline_id,s.sort_order,s.kind,s.name,f->'settings'->'stage_roles'->>s.id::text role
 FROM stages s CROSS JOIN bounds WHERE s.pipeline_id=ANY($3::bigint[])
), pipeline_rules AS (
 SELECT pipeline_id,min(sort_order) FILTER(WHERE role='first_touch') first_order,
 min(sort_order) FILTER(WHERE kind='active' AND role IN ('proposal','meeting')) late_order,
 bool_or(coalesce(role='ping',false) OR crm67_lower(name) LIKE ANY(ARRAY['%база%','%холод%'])) outbound
 FROM stage_rules GROUP BY pipeline_id
), service AS (
 SELECT jsonb_array_elements_text(f->'settings'->'service_users')::bigint id FROM bounds
), selected AS (
 SELECT d.id,d.name,d.price,d.stage_id,d.owner_id,d.source,d.created_at,d.updated_at,d.loss_reason,s.pipeline_id,
 s.kind,s.name stage,s.sort_order,s.role stage_role,r.first_order,r.late_order,r.outbound,coalesce(u.name,'—') owner,
 d.created_at>=lo AND d.created_at<hi fresh,
 (f->'settings'->'work_days' @> jsonb_build_array(extract(dow FROM d.created_at AT TIME ZONE 'Europe/Moscow')::int)
 AND to_char(d.created_at AT TIME ZONE 'Europe/Moscow','HH24:MI')>=f->'settings'->>'work_start'
 AND to_char(d.created_at AT TIME ZONE 'Europe/Moscow','HH24:MI')<f->'settings'->>'work_end') working
 FROM deals d JOIN stage_rules s ON s.id=d.stage_id JOIN pipeline_rules r ON r.pipeline_id=s.pipeline_id LEFT JOIN users u ON u.id=d.owner_id CROSS JOIN bounds
 WHERE d.deleted_at IS NULL AND s.pipeline_id=ANY($3::bigint[]) AND ((f->>'compare')::bool OR $4::bigint[] IS NULL OR d.owner_id=ANY($4))
 AND (NOT (f->>'new')::bool OR d.created_at>=lo AND d.created_at<hi)
), moves AS (
 SELECT h.id,h.deal_id,h.created_at,h.to_stage_id,h.user_id,h.from_stage_id,r.role,r.kind target_kind,r.sort_order target_order,
 h.user_id IS NOT NULL AND h.user_id NOT IN (SELECT id FROM service) human
 FROM deal_stage_history h JOIN selected d ON d.id=h.deal_id LEFT JOIN stage_rules r ON r.id=h.to_stage_id
 WHERE h.to_pipeline_id=ANY($3)
), history AS (
 SELECT m.deal_id,max(m.created_at) last_move,max(m.created_at) FILTER(WHERE m.to_stage_id=d.stage_id) entered,
 min(m.created_at) FILTER(WHERE m.human AND m.created_at>=d.created_at AND
 (m.target_kind='won' OR m.target_kind='active' AND m.target_order>=d.first_order)) touched,
 min(m.created_at) FILTER(WHERE m.role IN ('replied','proposal','meeting') OR m.target_kind='won') replied_at,
 min(m.created_at) FILTER(WHERE m.role='meeting' OR m.target_kind='won') meeting_at,min(m.created_at) FILTER(WHERE m.role='proposal' OR m.target_kind='won') proposal_at,
 count(*) FILTER(WHERE m.from_stage_id IS NOT NULL AND m.created_at>=lo AND m.created_at<hi) moves
 FROM moves m JOIN selected d ON d.id=m.deal_id CROSS JOIN bounds GROUP BY m.deal_id
), messages AS (
 SELECT c.deal_id,max(crm67_due(c.created_at)) last_message,
 min(crm67_due(c.created_at)) FILTER(WHERE direction='incoming') first_in,
 max(crm67_due(c.created_at)) FILTER(WHERE direction='incoming') last_in,
 min(crm67_due(c.created_at)) FILTER(WHERE direction='outgoing' AND c.user_id IS NOT NULL
 AND c.user_id NOT IN (SELECT id FROM service) AND crm67_due(c.created_at)>=d.created_at) first_out,
 count(*) FILTER(WHERE direction='outgoing' AND crm67_due(c.created_at)>=lo AND crm67_due(c.created_at)<hi) sent
 FROM deal_communications c JOIN selected d ON d.id=c.deal_id CROSS JOIN bounds GROUP BY c.deal_id
), task_dates AS (
 SELECT t.id,t.deal_id,t.task_type,t.owner_id,crm67_due(t.created_at) task_created,d.created_at deal_created,crm67_due(t.due_at) due,crm67_due(t.completed_at) finished,t.completed_at IS NULL pending
 FROM tasks t JOIN selected d ON d.id=t.deal_id WHERE t.deleted_at IS NULL
), task_counts AS (
 SELECT deal_id,max(greatest(task_created,finished)) last_task,min(finished) FILTER(WHERE owner_id IS NOT NULL AND owner_id NOT IN (SELECT id FROM service) AND finished>=deal_created) first_completed,bool_or(pending) has_task,count(*) FILTER(WHERE pending AND due<now()) overdue_count,
 min(due) FILTER(WHERE pending AND due<now()) overdue_due,
 (array_agg(task_type ORDER BY due) FILTER(WHERE pending AND due<now()))[1] overdue_type,
 count(*) FILTER(WHERE finished>=lo AND finished<hi) done,
 count(due) FILTER(WHERE finished>=lo AND finished<hi) due_closed,
 count(*) FILTER(WHERE finished>=lo AND finished<hi AND finished<=due) timely
 FROM task_dates CROSS JOIN bounds GROUP BY deal_id
), memos AS (
 SELECT n.deal_id,max(n.created_at) last_note,
 min(n.created_at) FILTER(WHERE n.user_id NOT IN (SELECT id FROM service) AND n.created_at>=d.created_at) first_note
 FROM notes n JOIN selected d ON d.id=n.deal_id WHERE n.user_id IS NOT NULL GROUP BY n.deal_id
), base AS (
 SELECT d.*,h.entered,h.proposal_at,h.meeting_at,least(h.touched,m.first_out,t.first_completed,n.first_note) first_touch,h.replied_at stage_reply,m.first_in,m.last_in,
 coalesce(m.sent,0) sent,coalesce(h.moves,0) moves,coalesce(t.done,0) done,
 coalesce(t.due_closed,0) due_closed,coalesce(t.timely,0) timely,coalesce(t.has_task,false) has_task,
 coalesce(t.overdue_count,0) overdue_count,t.overdue_due,t.overdue_type,
 extract(epoch FROM now()-greatest(d.created_at,h.last_move,m.last_message,t.last_task,n.last_note))/86400 idle_exact,
 floor(extract(epoch FROM now()-t.overdue_due)/86400) overdue_days,
 h.entered>=lo AND h.entered<hi closed,h.entered>=prev AND h.entered<lo prev_closed
 FROM selected d LEFT JOIN history h ON h.deal_id=d.id LEFT JOIN messages m ON m.deal_id=d.id
 LEFT JOIN task_counts t ON t.deal_id=d.id LEFT JOIN memos n ON n.deal_id=d.id CROSS JOIN bounds
),
-- Count one follow-up per Moscow day before the first customer reply.
-- Resolve simultaneous actions by stage, task, then outgoing message.
attempts AS (
 SELECT deal_id,user_id,created_at at_time,0 priority,id FROM moves WHERE human AND role='ping'
 UNION ALL SELECT deal_id,owner_id,finished,1,id FROM task_dates
 WHERE NOT pending AND task_type='пинг' AND owner_id IS NOT NULL AND owner_id NOT IN (SELECT id FROM service)
 UNION ALL SELECT c.deal_id,c.user_id,crm67_due(c.created_at),2,c.id FROM deal_communications c
 JOIN selected d ON d.id=c.deal_id WHERE c.direction='outgoing' AND c.user_id IS NOT NULL AND c.user_id NOT IN (SELECT id FROM service)
), interactions AS (
 -- Only conversations spanning the first touch need another indexed lookup.
 SELECT base.*,CASE WHEN first_in>first_touch THEN first_in
 WHEN last_in>first_touch THEN (SELECT min(crm67_due(c.created_at)) FROM deal_communications c
 WHERE c.deal_id=base.id AND c.direction='incoming' AND crm67_due(c.created_at)>base.first_touch) END customer_reply
 FROM base
), followups AS (
 SELECT DISTINCT ON (a.deal_id,(at_time AT TIME ZONE 'Europe/Moscow')::date) a.deal_id,a.user_id,at_time
 FROM attempts a JOIN interactions i ON i.id=a.deal_id
 WHERE at_time>first_touch AND (customer_reply IS NULL OR at_time<customer_reply)
 ORDER BY a.deal_id,(at_time AT TIME ZONE 'Europe/Moscow')::date,at_time,priority,a.id
), facts AS (
 SELECT i.*,floor(idle_exact) idle_days,least(stage_reply,customer_reply) replied_at,
 kind='active' AND NOT has_task AND first_touch IS NOT NULL AND
 (NOT outbound OR idle_exact>(f->'settings'->>'abandon_days')::int) no_task,
 kind='active' AND NOT has_task AND NOT (outbound AND coalesce(sort_order<first_order,false)) AND idle_exact>(f->'settings'->>'abandon_days')::int abandoned,
 CASE WHEN first_touch IS NOT NULL THEN greatest(0,extract(epoch FROM first_touch-created_at)/60) END reaction
 FROM interactions i CROSS JOIN bounds
)
