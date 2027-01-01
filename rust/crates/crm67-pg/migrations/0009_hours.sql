-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Count at most seven weekday buckets, even for long-running leads.
CREATE FUNCTION crm67_business_seconds(started timestamptz, finished timestamptz, settings jsonb)
RETURNS bigint LANGUAGE sql STABLE STRICT PARALLEL SAFE AS $$
 WITH local_times AS (
   SELECT started AT TIME ZONE 'Europe/Moscow' a, finished AT TIME ZONE 'Europe/Moscow' b,
     (settings->>'work_start')::time lo,(settings->>'work_end')::time hi
 ), days AS (
   SELECT *,a::date+i d,(b::date-a::date-i)/7+1 n
   FROM local_times CROSS JOIN generate_series(0,6) i
   WHERE a<b AND a::date+i<=b::date AND settings->'work_days' @> jsonb_build_array(extract(dow FROM a::date+i)::int)
 )
 SELECT coalesce(floor(sum(
   n*extract(epoch FROM hi-lo)
   - CASE WHEN a::date=d THEN extract(epoch FROM least(hi,greatest(lo,a::time))-lo) ELSE 0 END
   - CASE WHEN b::date=d+7*(n-1) THEN extract(epoch FROM hi-least(hi,greatest(lo,b::time))) ELSE 0 END
 )),0)::bigint FROM days
$$;
