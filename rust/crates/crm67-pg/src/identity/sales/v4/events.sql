-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Expand multi-event edits before filtering, sorting and pagination.
SELECT h.id,'sh'||h.id event_id,h.deal_id entity_id,s.pipeline_id,coalesce(h.user_id,0) created_by,h.created_at,
 CASE WHEN h.from_stage_id IS NULL THEN 'lead_added' ELSE 'lead_status_changed' END event_type,
 CASE WHEN h.from_stage_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object('lead_status',
 jsonb_build_object('id',h.from_stage_id,'pipeline_id',h.from_pipeline_id,'name',h.from_stage_name))) END value_before,
 jsonb_build_array(jsonb_build_object('lead_status',jsonb_build_object('id',h.to_stage_id,'pipeline_id',h.to_pipeline_id,'name',h.to_stage_name))) value_after
FROM deal_stage_history h JOIN deals d ON d.id=h.deal_id JOIN stages s ON s.id=d.stage_id
UNION ALL
SELECT f.id,'fh'||f.id||e.suffix,f.deal_id,s.pipeline_id,coalesce(f.user_id,0),f.created_at,e.event_type,
 coalesce(jsonb_agg(v.item) FILTER(WHERE side.before AND v.item IS NOT NULL),'[]'),
 coalesce(jsonb_agg(v.item) FILTER(WHERE NOT side.before AND v.item IS NOT NULL),'[]')
FROM deal_field_history f JOIN deals d ON d.id=f.deal_id JOIN stages s ON s.id=d.stage_id
LEFT JOIN custom_fields cf ON f.field='custom:'||cf.id AND cf.entity_type='deal'
CROSS JOIN LATERAL (
 SELECT '' suffix,CASE f.field
 WHEN 'price' THEN 'sale_field_changed' WHEN 'name' THEN 'name_field_changed'
 WHEN 'responsible' THEN 'entity_responsible_changed' WHEN 'loss_reason' THEN 'loss_reason_changed'
 WHEN 'deleted' THEN CASE WHEN f.new_value IS NULL THEN 'lead_restored' ELSE 'lead_deleted' END
 ELSE 'custom_field_'||substr(f.field,8)||'_value_changed' END event_type
 WHERE f.field IN ('price','responsible','name','loss_reason','deleted') OR f.field ~ '^custom:[0-9]+$'
 UNION ALL SELECT 'u','entity_unlinked' WHERE f.field IN ('contact','company') AND f.old_value IS NOT NULL
 UNION ALL SELECT 'l','entity_linked' WHERE f.field IN ('contact','company') AND f.new_value IS NOT NULL
 UNION ALL SELECT 'a','entity_tag_added' WHERE f.field='tags'
 UNION ALL SELECT 'd','entity_tag_deleted' WHERE f.field='tags'
) e
CROSS JOIN LATERAL (VALUES(true,f.old_value,f.new_value),(false,f.new_value,f.old_value)) side(before,val,other)
LEFT JOIN LATERAL (
 SELECT jsonb_build_object('tag',jsonb_build_object('id',NULL,'name',trim(t))) item
 FROM unnest(string_to_array(side.val,',')) t
 WHERE f.field='tags' AND trim(t)<>'' AND NOT EXISTS
 (SELECT FROM unnest(string_to_array(side.other,',')) o WHERE crm67_lower(trim(o))=crm67_lower(trim(t)))
 UNION ALL
 SELECT CASE f.field
 WHEN 'price' THEN jsonb_build_object('sale_field_value',jsonb_build_object('sale',side.val::numeric))
 WHEN 'name' THEN jsonb_build_object('name_field_value',jsonb_build_object('name',side.val))
 WHEN 'responsible' THEN jsonb_build_object('responsible_user',jsonb_build_object('id',side.val::bigint))
 WHEN 'loss_reason' THEN jsonb_build_object('loss_reason',jsonb_build_object('id',
 (SELECT id FROM loss_reasons WHERE crm67_lower(name)=crm67_lower(trim(side.val)) ORDER BY id LIMIT 1),'name',side.val))
 WHEN 'deleted' THEN NULL
 WHEN 'contact' THEN jsonb_build_object('link',jsonb_build_object('entity',jsonb_build_object('type','contact','id',side.val::bigint)))
 WHEN 'company' THEN jsonb_build_object('link',jsonb_build_object('entity',jsonb_build_object('type','company','id',side.val::bigint)))
 ELSE jsonb_build_object('custom_field_value',jsonb_build_object('field_id',substr(f.field,8)::bigint,'field_type',cf.field_type,'enum_id',NULL,'text',side.val)) END
 WHERE f.field<>'tags' AND coalesce(side.val,'')<>''
) v ON true
WHERE e.suffix='' OR (side.before AND e.suffix IN ('u','d')) OR (NOT side.before AND e.suffix IN ('l','a'))
GROUP BY f.id,e.suffix,s.pipeline_id,e.event_type
HAVING f.field<>'tags' OR count(v.item)>0
