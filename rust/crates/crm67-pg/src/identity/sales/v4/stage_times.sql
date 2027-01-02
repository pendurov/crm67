-- CRM 67 — изменённая версия today CRM, 2027-01-02.
WITH bounds AS (
 SELECT CASE WHEN $1::text LIKE '@%' THEN substr($1,2)::bigint
             WHEN $1 IS NOT NULL THEN extract(epoch FROM ((crm67_due($1) AT TIME ZONE 'UTC') AT TIME ZONE 'Europe/Moscow'))::bigint END lo,
        CASE WHEN $2::text LIKE '@%' THEN substr($2,2)::bigint
             WHEN $2 IS NOT NULL THEN extract(epoch FROM (((crm67_due($2) AT TIME ZONE 'UTC')+interval '1 day') AT TIME ZONE 'Europe/Moscow'))::bigint-1 END hi,
        floor(extract(epoch FROM now()))::bigint stamp,$5::jsonb hours
), selected AS (
 SELECT d.id,d.stage_id,d.name,d.owner_id FROM deals d JOIN stages s ON s.id=d.stage_id
 WHERE d.deleted_at IS NULL AND s.pipeline_id=$3 AND ($4::bigint[] IS NULL OR d.owner_id=ANY($4))
), path AS (
 SELECT h.deal_id,h.to_stage_id stage_id,floor(extract(epoch FROM h.created_at))::bigint started,
 floor(extract(epoch FROM lead(h.created_at) OVER seq))::bigint finished,lead(h.to_stage_id) OVER seq next_stage
 FROM deal_stage_history h JOIN selected d ON d.id=h.deal_id
 WINDOW seq AS (PARTITION BY h.deal_id ORDER BY h.id)
), entries AS (
 SELECT stage_id,count(*) entered FROM path CROSS JOIN bounds
 WHERE (lo IS NULL OR started>=lo) AND (hi IS NULL OR started<=hi) GROUP BY stage_id
), exits AS (
 SELECT p.stage_id,greatest(0,finished-started) seconds,
 crm67_business_seconds(to_timestamp(started),to_timestamp(finished),hours) business,
 CASE WHEN n.pipeline_id IS DISTINCT FROM s.pipeline_id THEN 'other_pipeline'
 WHEN n.kind IN ('won','lost') THEN n.kind WHEN (n.sort_order,n.id)>(s.sort_order,s.id) THEN 'forward' ELSE 'back' END outcome
 FROM path p JOIN stages s ON s.id=p.stage_id LEFT JOIN stages n ON n.id=p.next_stage CROSS JOIN bounds
 WHERE s.pipeline_id=$3 AND finished IS NOT NULL AND (lo IS NULL OR finished>=lo) AND (hi IS NULL OR finished<=hi)
), stats AS (
 SELECT stage_id,count(*) passed_through,
 floor(.5+percentile_cont(.5) WITHIN GROUP(ORDER BY seconds)) median_seconds,round(avg(seconds)) avg_seconds,
 floor(.5+percentile_cont(.5) WITHIN GROUP(ORDER BY business)) median_business_seconds,round(avg(business)) avg_business_seconds,
 jsonb_build_object('forward',count(*) FILTER(WHERE outcome='forward'),'back',count(*) FILTER(WHERE outcome='back'),
 'won',count(*) FILTER(WHERE outcome='won'),'lost',count(*) FILTER(WHERE outcome='lost'),
 'other_pipeline',count(*) FILTER(WHERE outcome='other_pipeline')) exits,
 round(100.0*count(*) FILTER(WHERE outcome IN ('forward','won'))/count(*),1) forward_pct,
 round(100.0*count(*) FILTER(WHERE outcome='lost')/count(*),1) lost_pct
 FROM exits GROUP BY stage_id
), present AS (
 SELECT d.id lead_id,d.name,d.owner_id responsible_user_id,d.stage_id,p.started,
 row_number() OVER (PARTITION BY d.stage_id ORDER BY p.started,d.id) ranking
 FROM selected d LEFT JOIN path p ON p.deal_id=d.id AND p.finished IS NULL
), current_rows AS (
 SELECT stage_id,count(*) leads_now,jsonb_agg(jsonb_build_object('lead_id',lead_id,'name',name,'responsible_user_id',responsible_user_id,
 'entered_at',started,'seconds',greatest(0,stamp-started),
 'business_seconds',crm67_business_seconds(to_timestamp(started),to_timestamp(stamp),hours)) ORDER BY ranking)
 FILTER(WHERE ranking<=5 AND started IS NOT NULL) longest
 FROM present CROSS JOIN bounds GROUP BY stage_id
)
SELECT jsonb_build_object('generated_at',stamp,'from',lo,'to',hi,'_embedded',jsonb_build_object('stages',
 ARRAY(SELECT jsonb_build_object('status_id',s.id,'name',s.name,'kind',s.kind,'leads_now',coalesce(c.leads_now,0),
 'entered_in_period',coalesce(e.entered,0),'longest_now',coalesce(c.longest,'[]'))||coalesce(to_jsonb(t)-'stage_id',
 '{"passed_through":0,"median_seconds":null,"avg_seconds":null,"median_business_seconds":null,"avg_business_seconds":null,
 "forward_pct":null,"lost_pct":null,"exits":{"forward":0,"back":0,"won":0,"lost":0,"other_pipeline":0}}')
 FROM stages s LEFT JOIN current_rows c ON c.stage_id=s.id LEFT JOIN stats t ON t.stage_id=s.id LEFT JOIN entries e ON e.stage_id=s.id
 WHERE s.pipeline_id=$3 ORDER BY s.sort_order,s.id)))::text FROM bounds WHERE ($1 IS NULL OR lo IS NOT NULL) AND ($2 IS NULL OR hi IS NOT NULL)
