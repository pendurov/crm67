-- CRM 67 — изменённая версия today CRM, 2027-01-02.
, chosen AS (
 SELECT d.id,d.name,d.owner,d.stage,d.price,d.created_at FROM selected d CROSS JOIN bounds
 WHERE CASE WHEN f->>'metric'='now' THEN d.stage_id=(f->>'stage')::bigint ELSE
 EXISTS(SELECT FROM moves m WHERE m.deal_id=d.id AND m.to_stage_id=(f->>'stage')::bigint
 AND ((f->>'new')::boolean OR (m.created_at>=lo AND m.created_at<hi))) END
)
SELECT jsonb_build_object('key',f->>'drill','title',s.name || CASE
 WHEN f->>'metric'='now' THEN ' · сейчас на этапе'
 WHEN (f->>'new')::boolean THEN ' · дошли до этапа' ELSE ' · пришли на этап за период' END,
 'total',(SELECT count(*) FROM chosen),
 'deals',ARRAY(SELECT to_jsonb(d) FROM chosen d ORDER BY created_at DESC,id DESC LIMIT 200))::text
FROM bounds JOIN stage_rules s ON s.id=(f->>'stage')::bigint
