, counts AS (
 SELECT user_id,type,count(*) n FROM filtered GROUP BY user_id,type
), totals AS (
 SELECT user_id,max(user_name) name,count(*) actions,min(created_at) first_at,max(created_at) last_at,
 count(DISTINCT local_at::date) days,count(DISTINCT date_trunc('hour',local_at)) active_hours
 FROM filtered GROUP BY user_id
), minutes AS (
 SELECT user_id,date_trunc('minute',local_at) at_min,count(*) actions FROM filtered GROUP BY 1,2
), periods AS (
 SELECT DISTINCT user_id,at_min::date d,at_min::date+$13::text::time lo,
 least(at_min::date+$14::text::time,now() AT TIME ZONE 'Europe/Moscow') hi
 FROM minutes WHERE extract(dow FROM at_min)::int=ANY($15::int[])
), points AS (
 SELECT user_id,d,lo t FROM periods UNION ALL SELECT user_id,d,hi FROM periods UNION ALL
 SELECT m.user_id,d,at_min FROM minutes m JOIN periods p USING(user_id) WHERE at_min BETWEEN lo AND hi
), gaps AS (
 SELECT user_id,d,t,floor(extract(epoch FROM lead(t) OVER(PARTITION BY user_id,d ORDER BY t)-t)/60) duration FROM points
), longest AS (
 SELECT DISTINCT ON(user_id) user_id,d longest_pause_day,to_char(t,'HH24:MI') longest_pause_from,duration
 FROM gaps WHERE duration>0 ORDER BY user_id,duration DESC,t
), seen AS (
 SELECT user_id,crm67_due(minute) AT TIME ZONE 'Europe/Moscow' at_min FROM user_presence CROSS JOIN bounds
 WHERE minute>=to_char(lo AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI') AND minute<to_char(hi AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI')
 AND to_char(crm67_due(minute) AT TIME ZONE 'Europe/Moscow','HH24:MI') BETWEEN $11 AND $12
), hours AS (
 SELECT user_id,extract(hour FROM at_min)::int h,sum(coalesce(actions,0)) actions,count(seen.user_id) presence,
 count(*) FILTER(WHERE actions IS NULL) idle FROM minutes FULL JOIN seen USING(user_id,at_min) GROUP BY 1,2
), result AS (
 SELECT t.*,coalesce(l.duration,0) longest_pause_min,l.longest_pause_day,l.longest_pause_from,
 (SELECT jsonb_object_agg(type,n) FROM counts c WHERE c.user_id=t.user_id) by_type,
 (SELECT sum(idle) FROM hours h WHERE h.user_id=t.user_id) idle_min,
 (SELECT sum(presence) FROM hours h WHERE h.user_id=t.user_id) presence_min,
 (SELECT jsonb_agg(jsonb_build_object('h',i,'actions',coalesce(h.actions,0),'presence',coalesce(h.presence,0)) ORDER BY i)
 FROM generate_series(0,23) i LEFT JOIN hours h ON h.user_id=t.user_id AND h.h=i) hours
 FROM totals t LEFT JOIN longest l USING(user_id)
)
SELECT coalesce(jsonb_agg(to_jsonb(result) ORDER BY actions DESC,user_id),'[]')::text,count(*) FROM result
