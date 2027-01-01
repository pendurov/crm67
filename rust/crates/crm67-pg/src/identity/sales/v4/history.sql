-- CRM 67 — изменённая версия today CRM, 2027-01-01.
SELECT a.id,'leads' AS entity_type,a.deal_id entity_id,d.name AS entity_name,s.pipeline_id,
       coalesce(a.user_id,0) created_by,a.created_at,a.event
FROM activity a JOIN deals d ON d.id=a.deal_id JOIN stages s ON s.id=d.stage_id
WHERE d.deleted_at IS NULL
UNION ALL
SELECT a.id,'contacts',a.entity_id,c.name,NULL,coalesce(a.user_id,0),a.created_at,a.event
FROM entity_activity a JOIN contacts c ON c.id=a.entity_id
WHERE a.entity_type='contact' AND c.deleted_at IS NULL
UNION ALL
SELECT a.id,'companies',a.entity_id,c.name,NULL,coalesce(a.user_id,0),a.created_at,a.event
FROM entity_activity a JOIN companies c ON c.id=a.entity_id
WHERE a.entity_type='company' AND c.deleted_at IS NULL
