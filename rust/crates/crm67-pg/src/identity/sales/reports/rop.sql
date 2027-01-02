-- CRM 67 — изменённая версия today CRM, 2027-01-02.
-- One response interval per run of incoming messages. An outgoing message
-- at the same instant precedes the request and cannot answer it.
, correspondence AS (
 SELECT d.id,d.owner_id,crm67_due(c.created_at) at_time,c.direction='incoming' incoming
 FROM facts d JOIN deal_communications c ON c.deal_id=d.id
 WHERE d.fresh AND d.first_touch IS NOT NULL AND crm67_due(c.created_at)>=d.first_touch
 AND (c.direction='incoming' OR c.user_id IS NOT NULL AND c.user_id NOT IN (SELECT id FROM service))
 UNION ALL
 SELECT d.id,d.owner_id,n.created_at,false FROM facts d JOIN notes n ON n.deal_id=d.id
 WHERE d.fresh AND n.created_at>=d.first_touch AND n.user_id IS NOT NULL AND n.user_id NOT IN (SELECT id FROM service)
), answered AS (
 SELECT *,min(at_time) FILTER(WHERE NOT incoming) OVER(PARTITION BY id ORDER BY at_time,incoming
 ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) answer FROM correspondence
), delays AS (
 SELECT id,owner_id,extract(epoch FROM answer-min(at_time)) seconds
 FROM answered WHERE incoming AND answer IS NOT NULL GROUP BY id,owner_id,answer
), replies AS (
 SELECT id,owner_id,grouping(id) by_user,grouping(owner_id) grand,count(*) n,
 percentile_cont(.5) WITHIN GROUP(ORDER BY seconds) median
 FROM delays GROUP BY GROUPING SETS ((id),(owner_id),())
), followed AS (
 SELECT deal_id,count(*) pings,count(*) FILTER(WHERE at_time>=lo AND at_time<hi) in_period
 FROM followups CROSS JOIN bounds GROUP BY deal_id
), counted AS (
 SELECT owner_id id,max(owner) name,grouping(owner_id) grand,
 count(*) FILTER(WHERE fresh) leads,
 count(*) FILTER(WHERE kind='active' AND NOT (outbound AND coalesce(sort_order<first_order,false))) not_base,
 count(*) FILTER(WHERE kind='active' AND outbound AND first_touch IS NULL) base_waiting,
 count(*) FILTER(WHERE kind='lost' AND closed) lost_period,
 count(*) FILTER(WHERE kind='won' AND prev_closed) won_period_prev,
 count(*) FILTER(WHERE proposal_at>=lo AND proposal_at<hi OR meeting_at>=lo AND meeting_at<hi) steps_period,
 count(*) FILTER(WHERE kind='won' AND closed) won_period,
 count(*) FILTER(WHERE fresh AND kind='won') won,count(*) FILTER(WHERE fresh AND kind='lost') lost,
 count(*) FILTER(WHERE kind='active') open,count(*) FILTER(WHERE abandoned) abandoned,
 count(*) FILTER(WHERE first_touch IS NOT NULL AND CASE WHEN (f->>'new')::bool THEN
 replied_at IS NOT NULL OR kind='won' OR stage_role IN ('meeting','proposal','replied') ELSE replied_at>=lo AND replied_at<hi END) replied,count(*) FILTER(WHERE fresh AND first_touch IS NOT NULL) touched,
 count(*) FILTER(WHERE first_touch>=lo AND first_touch<hi) first_touches,
 count(*) FILTER(WHERE CASE WHEN (f->>'new')::bool THEN first_touch IS NOT NULL ELSE moves+sent+done>0 OR closed END) worked,
 count(*) FILTER(WHERE CASE WHEN (f->>'new')::bool THEN pings ELSE in_period END>0) followup_deals,
 coalesce(sum(CASE WHEN (f->>'new')::bool THEN pings ELSE in_period END),0) followups,
 count(*) FILTER(WHERE kind='active' AND sort_order>=late_order) late,coalesce(sum(price) FILTER(WHERE kind='active' AND sort_order>=late_order),0) late_sum,
 count(*) FILTER(WHERE kind='active' AND sort_order>=late_order AND price>0) late_priced,
 count(*) FILTER(WHERE kind='won' AND closed) cycle_count,
 percentile_cont(.5) WITHIN GROUP(ORDER BY extract(epoch FROM entered-created_at)/86400) FILTER(WHERE kind='won' AND closed) cycle_days_median,
 round(avg(price) FILTER(WHERE kind='won' AND closed AND price>0)) avg_check,count(*) FILTER(WHERE kind='won' AND closed AND price>0) avg_check_count,
 coalesce(sum(price) FILTER(WHERE kind='won' AND closed),0) revenue
 FROM facts LEFT JOIN followed ON followed.deal_id=facts.id CROSS JOIN bounds GROUP BY GROUPING SETS ((owner_id),())
), reactions AS (
 SELECT owner_id,pipeline_id,grouping(owner_id) go,grouping(pipeline_id) gp,part,
 jsonb_build_object('leads',count(*),'touched',count(reaction),'not_touched',count(*)-count(reaction),
 'median_min',floor(.5+percentile_cont(.5) WITHIN GROUP(ORDER BY reaction)),
 'within_15m',CASE WHEN count(reaction)>0 THEN round(100.0*count(*) FILTER(WHERE reaction<=15)/count(*),1) END,
 'within_1h',CASE WHEN count(reaction)>0 THEN round(100.0*count(*) FILTER(WHERE reaction<=60)/count(*),1) END,
 'within_1d',CASE WHEN count(reaction)>0 THEN round(100.0*count(*) FILTER(WHERE reaction<=1440)/count(*),1) END,
 'buckets',jsonb_build_array(
 jsonb_build_object('label','до 15 минут','count',count(*) FILTER(WHERE reaction<15)),
 jsonb_build_object('label','15–60 минут','count',count(*) FILTER(WHERE reaction>=15 AND reaction<60)),
 jsonb_build_object('label','1–4 часа','count',count(*) FILTER(WHERE reaction>=60 AND reaction<240)),
 jsonb_build_object('label','4–24 часа','count',count(*) FILTER(WHERE reaction>=240 AND reaction<1440)),
 jsonb_build_object('label','дольше суток','count',count(*) FILTER(WHERE reaction>=1440)),
 jsonb_build_object('label','нет касания','count',count(*)-count(reaction)))) data
 FROM facts CROSS JOIN LATERAL (VALUES('all',true),('working',working),('off',NOT working),('in_working',working AND NOT outbound),('in_off',NOT working AND NOT outbound)) x(part,keep)
 WHERE fresh AND keep GROUP BY GROUPING SETS((owner_id,part),(pipeline_id,part),(part))
), reaction_groups AS (
 SELECT owner_id,pipeline_id,go,gp,jsonb_object_agg(part,data) parts FROM reactions GROUP BY owner_id,pipeline_id,go,gp
), empty_reaction AS (
 SELECT '{"leads":0,"touched":0,"not_touched":0,"median_min":null,"within_15m":null,"within_1h":null,"within_1d":null,"buckets":[{"label":"до 15 минут","count":0},{"label":"15–60 минут","count":0},{"label":"1–4 часа","count":0},{"label":"4–24 часа","count":0},{"label":"дольше суток","count":0},{"label":"нет касания","count":0}]}'::jsonb blank
), stats AS (
 SELECT c.*,wd working_days,c.open open_now,coalesce(a.n,0) reply_count,floor(.5+a.median/60) reply_median_min,
 coalesce(parts->'in_working',blank) inbound_reaction_working,coalesce(parts->'in_off',blank) inbound_reaction_off,
 round(leads::numeric/greatest(wd,1),1) leads_per_day,round(leads*5.0/greatest(wd,1),1) leads_per_week,
 round(leads*21.0/greatest(wd,1),1) leads_per_month,round(won*100.0/nullif(leads,0),1) won_pct,
 round(lost*100.0/nullif(leads,0),1) lost_pct,round((won+lost)*100.0/nullif(leads,0),1) closed_pct,
 round(abandoned*100.0/nullif(not_base,0),1) abandoned_pct,round(replied*100.0/nullif(worked,0),1) replied_pct,
 round(followup_deals*100.0/nullif(worked,0),1) followup_pct,EXISTS(SELECT FROM pipeline_rules WHERE late_order IS NOT NULL) late_stages,
 coalesce(parts->'all',blank) reaction_all,coalesce(parts->'working',blank) reaction_working,coalesce(parts->'off',blank) reaction_off
 FROM counted c CROSS JOIN bounds CROSS JOIN empty_reaction LEFT JOIN reaction_groups r ON gp=1 AND go=c.grand AND r.owner_id IS NOT DISTINCT FROM c.id
 LEFT JOIN replies a ON a.by_user=1 AND a.grand=c.grand AND a.owner_id IS NOT DISTINCT FROM c.id
), pipelines_data AS (
 SELECT p.id,p.name,EXISTS(SELECT FROM pipeline_rules r WHERE r.pipeline_id=p.id AND r.outbound) outbound
 FROM pipelines p WHERE p.id=ANY($3)
), stages_data AS (
 SELECT id,name,pipeline_id,kind,sort_order,role FROM stage_rules
), reached AS (
 SELECT m.to_stage_id id,count(DISTINCT m.deal_id) reached FROM moves m CROSS JOIN bounds WHERE (f->>'new')::bool OR (m.created_at>=lo AND m.created_at<hi) GROUP BY m.to_stage_id
), visits AS (
 SELECT to_stage_id id,extract(epoch FROM lead(created_at) OVER(PARTITION BY deal_id ORDER BY created_at,to_stage_id)-created_at)/86400 days FROM moves
), times AS (
 SELECT id,count(days) passed,percentile_cont(.5) WITHIN GROUP(ORDER BY days) median_days FROM visits GROUP BY id
), current_stage AS (
 SELECT stage_id id,count(*) now,percentile_cont(.5) WITHIN GROUP(ORDER BY extract(epoch FROM now()-entered)/86400) now_median_days FROM facts GROUP BY stage_id
), funnel AS (
 SELECT s.pipeline_id,s.id stage_id,s.name,s.kind,s.role,s.sort_order,coalesce(r.reached,0) reached,coalesce(c.now,0) now,
 round(100.0*coalesce(r.reached,0)/nullif(l.leads,0),1) reached_pct,
 round(100.0*coalesce(r.reached,0)/nullif(lag(r.reached) OVER(PARTITION BY s.pipeline_id ORDER BY sort_order,s.id),0),1) conversion
 FROM stages_data s LEFT JOIN reached r USING(id) LEFT JOIN current_stage c USING(id)
 LEFT JOIN (SELECT pipeline_id,count(*) leads FROM facts WHERE fresh GROUP BY pipeline_id) l USING(pipeline_id)
), sources AS (
 SELECT row_number() OVER(ORDER BY count(*) DESC,source) i,source,count(*) leads,count(replied_at) replied,
 count(*) FILTER(WHERE kind='won') won,round(100.0*count(*) FILTER(WHERE kind='won')/count(*),1) won_pct,
 coalesce(sum(price) FILTER(WHERE kind='won'),0) revenue FROM facts WHERE fresh GROUP BY source
), weeks AS (
 SELECT date_trunc('week',first_touch AT TIME ZONE 'Europe/Moscow')::date week,count(*) touched,count(replied_at) replied,
 count(proposal_at) proposal,count(meeting_at) meeting,count(*) FILTER(WHERE kind='won') won FROM facts CROSS JOIN bounds
 WHERE first_touch>=lo AND first_touch<hi GROUP BY 1
), monthly AS (
 SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow','YYYY-MM') AS month,count(*) leads FROM facts WHERE fresh GROUP BY 1
), lost AS (
 SELECT id,name,price,owner,coalesce(nullif(loss_reason,''),'Без причины') reason,extract(epoch FROM entered)*1000 lost_at,closed,prev_closed
 FROM facts WHERE kind='lost' AND (closed OR prev_closed)
), lost_groups AS (
 SELECT reason,count(*) FILTER(WHERE closed) count,count(*) FILTER(WHERE prev_closed) prev,sum(price) FILTER(WHERE closed) amount
 FROM lost GROUP BY reason HAVING bool_or(closed)
), reasons AS (
 SELECT g.*,g.count deals_total,round(100.0*g.count/nullif(sum(g.count) OVER(),0),1) share,
 ARRAY(SELECT jsonb_build_object('name',owner,'count',count(*)) FROM lost l WHERE l.closed AND l.reason=g.reason GROUP BY owner ORDER BY count(*) DESC) owners,
 ARRAY(SELECT to_jsonb(l) FROM lost l WHERE l.closed AND l.reason=g.reason ORDER BY lost_at DESC,id LIMIT 50) deals
 FROM lost_groups g
), stale AS (
 SELECT id,name,price,owner,stage,idle_days FROM facts WHERE abandoned
), pages AS (
 SELECT to_jsonb(s) item,idle_days rank,id FROM stale s CROSS JOIN bounds WHERE f->>'list'='abandoned'
 UNION ALL SELECT to_jsonb(l),lost_at,id FROM lost l CROSS JOIN bounds WHERE l.closed AND l.reason=f->>'reason' AND f->>'list'='reason'
)
SELECT jsonb_build_object(
 'deals',CASE WHEN (f->>'details')::boolean THEN ARRAY(SELECT jsonb_build_object('id',d.id,'name',d.name,'price',d.price,'pipeline_id',d.pipeline_id,'status_id',d.stage_id,
 'responsible_user_id',d.owner_id,'created_at',floor(extract(epoch FROM d.created_at)),'created_in_working_hours',d.working,
 'first_touch_at',floor(extract(epoch FROM d.first_touch)),'won',d.kind='won','lost',d.kind='lost','loss_reason',CASE WHEN d.kind='lost' THEN nullif(d.loss_reason,'') END,
 'closed_at',CASE WHEN d.kind<>'active' THEN floor(extract(epoch FROM d.entered)) END,'followups',coalesce(fl.pings,0),
 'reply_median_seconds',floor(.5+a.median),'replied',d.replied_at IS NOT NULL OR d.kind='won' OR coalesce(d.stage_role IN ('meeting','proposal','replied'),false),'has_open_task',d.has_task,'abandoned',d.abandoned,'idle_days',d.idle_days,'overdue_tasks',d.overdue_count) FROM facts d LEFT JOIN followed fl ON fl.deal_id=d.id LEFT JOIN replies a ON a.by_user=0 AND a.id=d.id WHERE d.fresh ORDER BY d.id) END,
 'period',jsonb_build_object('working_days',wd),'scope',CASE WHEN (f->>'new')::bool THEN 'new' ELSE 'all' END,
 'pipeline_names',coalesce((SELECT jsonb_object_agg(id,name) FROM pipelines_data),'{}'),
 'outbound',coalesce((SELECT bool_and(outbound) FROM pipelines_data),false),
 'total',(SELECT to_jsonb(t) FROM stats t WHERE grand=1),
 'managers',ARRAY(SELECT to_jsonb(t) FROM stats t WHERE grand=0 AND id IS NOT NULL ORDER BY leads DESC,id),
 'by_month',ARRAY(SELECT to_jsonb(m) FROM monthly m ORDER BY month),
 'funnel',ARRAY(SELECT to_jsonb(t) FROM funnel t ORDER BY pipeline_id,sort_order,stage_id),
 'reaction_by_pipeline',ARRAY(SELECT jsonb_build_object('id',p.id,'pipeline_id',p.id,'name',p.name,'outbound',p.outbound,'all',coalesce(parts->'all',blank),
 'working',coalesce(parts->'working',blank),'off',coalesce(parts->'off',blank)) FROM pipelines_data p CROSS JOIN empty_reaction LEFT JOIN reaction_groups r ON r.pipeline_id=p.id AND gp=0 ORDER BY p.id),
 'lost_reasons',jsonb_build_object('total',(SELECT count(*) FROM lost WHERE closed),'prev_total',(SELECT count(*) FROM lost WHERE prev_closed),
 'items',ARRAY(SELECT to_jsonb(t) FROM reasons t ORDER BY count DESC,reason)),
 'abandoned',ARRAY(SELECT to_jsonb(t) FROM stale t ORDER BY idle_days DESC,id LIMIT 50),'abandoned_total',(SELECT count(*) FROM stale),
 'sources',ARRAY(SELECT to_jsonb(t) FROM sources t ORDER BY i),
 'cohort_weeks',ARRAY(SELECT to_jsonb(t) FROM weeks t ORDER BY week),
 'stage_times',ARRAY(SELECT jsonb_build_object('id',s.id,'name',s.name,'pipeline_id',s.pipeline_id,'passed',coalesce(t.passed,0),'median_days',t.median_days,
 'now',coalesce(c.now,0),'now_median_days',c.now_median_days,
 'stuck',ARRAY(SELECT jsonb_build_object('id',d.id,'name',d.name,'owner',d.owner,'days',floor(extract(epoch FROM now()-d.entered)/86400))
 FROM facts d WHERE d.stage_id=s.id AND d.entered IS NOT NULL ORDER BY d.entered,d.id LIMIT 10))
 FROM stages_data s LEFT JOIN times t USING(id) LEFT JOIN current_stage c USING(id) ORDER BY s.pipeline_id,s.sort_order,s.id),
 'page',jsonb_build_object('total',(SELECT count(*) FROM pages),'items',ARRAY(SELECT item FROM pages ORDER BY rank DESC,id LIMIT (SELECT lim FROM bounds) OFFSET (SELECT off_n FROM bounds)))
)::text FROM bounds
