-- CRM 67 — изменённая версия today CRM, 2027-01-01.
, path AS (
 SELECT h.deal_id,h.to_stage_id stage_id,h.created_at started,
 lead(h.created_at) OVER seq finished,lead(h.to_stage_id) OVER seq next_stage,
 lead(h.to_pipeline_id) OVER seq next_pipe,h.to_pipeline_id pipeline_id
 FROM deal_stage_history h JOIN selected d ON d.id=h.deal_id
 WINDOW seq AS (PARTITION BY h.deal_id ORDER BY h.created_at,h.id)
), visits AS (
 SELECT p.*,p.started>=lo AND p.started<hi entered,
 floor(extract(epoch FROM finished-started)) seconds,
 crm67_business_seconds(started,finished,f->'settings') business,
 CASE WHEN p.finished IS NULL THEN NULL WHEN p.next_pipe<>p.pipeline_id THEN 'other_pipeline'
 WHEN n.kind IN('won','lost') THEN n.kind WHEN n.sort_order>s.sort_order THEN 'forward' ELSE 'back' END outcome
 FROM path p JOIN stages s ON s.id=p.stage_id LEFT JOIN stages n ON n.id=p.next_stage CROSS JOIN bounds
 WHERE p.pipeline_id=ANY($3)
), stats AS (
 SELECT stage_id,count(*) entered_in_period,count(finished) passed_through,
 percentile_cont(.5) WITHIN GROUP(ORDER BY seconds) median_seconds,round(avg(seconds)) avg_seconds,
 percentile_cont(.5) WITHIN GROUP(ORDER BY business) median_business_seconds,round(avg(business)) avg_business_seconds,
 jsonb_build_object('forward',count(*) FILTER(WHERE outcome='forward'),'back',count(*) FILTER(WHERE outcome='back'),
 'won',count(*) FILTER(WHERE outcome='won'),'lost',count(*) FILTER(WHERE outcome='lost'),
 'other_pipeline',count(*) FILTER(WHERE outcome='other_pipeline')) exits,
 round(100.0*count(*) FILTER(WHERE outcome IN ('forward','won'))/nullif(count(finished),0),1) forward_pct,
 round(100.0*count(*) FILTER(WHERE outcome='lost')/nullif(count(finished),0),1) lost_pct
 FROM visits WHERE entered GROUP BY stage_id
), present AS (
 SELECT d.id lead_id,d.name,d.owner_id responsible_user_id,d.stage_id,coalesce(d.entered,d.created_at) entered_at,
 row_number() OVER (PARTITION BY d.stage_id ORDER BY coalesce(d.entered,d.created_at),d.id) ranking
 FROM facts d
), current_rows AS (
 SELECT stage_id,count(*) leads_now,jsonb_agg(jsonb_build_object('lead_id',lead_id,'name',name,'responsible_user_id',responsible_user_id,
 'entered_at',floor(extract(epoch FROM entered_at)),'seconds',floor(extract(epoch FROM now()-entered_at)),
 'business_seconds',crm67_business_seconds(entered_at,now(),f->'settings')) ORDER BY ranking) FILTER(WHERE ranking<=5) longest
 FROM present CROSS JOIN bounds GROUP BY stage_id
)
SELECT jsonb_build_object('generated_at',floor(extract(epoch FROM now())),'_embedded',jsonb_build_object('stages',
 ARRAY(SELECT jsonb_build_object('status_id',s.id,'name',s.name,'kind',s.kind,'leads_now',coalesce(c.leads_now,0),
 'longest_now',coalesce(c.longest,'[]'))||coalesce(to_jsonb(t)-'stage_id',
 '{"passed_through":0,"entered_in_period":0,"exits":{"forward":0,"back":0,"won":0,"lost":0,"other_pipeline":0}}')
 FROM stages s LEFT JOIN current_rows c ON c.stage_id=s.id LEFT JOIN stats t ON t.stage_id=s.id
 WHERE s.pipeline_id=ANY($3) ORDER BY s.sort_order,s.id)))::text
