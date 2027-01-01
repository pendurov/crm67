-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Allocate one stable mapping for deals and all their dependent rows.
WITH mapping AS MATERIALIZED (
 SELECT old_id,nextval(pg_get_serial_sequence('deals','id')) AS new_id
 FROM unnest($1::bigint[]) old_ids(old_id)
), created AS (
 INSERT INTO deals(id,name,stage_id,company_id,contact_id,owner_id,price,source,tags,description)
 SELECT m.new_id,d.name,$2,co.id,c.id,coalesce($3,
    CASE WHEN u.disabled_at IS NULL AND r.kind<>'guest'
      AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())) THEN u.id
      WHEN d.owner_id IS NOT NULL THEN $4::bigint END),
    d.price,d.source,d.tags,d.description
 FROM mapping m JOIN deals d ON d.id=m.old_id
 LEFT JOIN companies co ON co.id=d.company_id AND co.deleted_at IS NULL
 LEFT JOIN contacts c ON c.id=d.contact_id AND c.deleted_at IS NULL
 LEFT JOIN users u ON u.id=d.owner_id LEFT JOIN roles r ON r.id=u.role_id
 RETURNING id
), links AS (
 INSERT INTO deal_contacts(deal_id,contact_id,created_at)
 SELECT n.id,dc.contact_id,dc.created_at FROM created n JOIN mapping m ON m.new_id=n.id
 JOIN deal_contacts dc ON dc.deal_id=m.old_id JOIN contacts c ON c.id=dc.contact_id AND c.deleted_at IS NULL
 ON CONFLICT DO NOTHING
), fields AS (
 INSERT INTO custom_field_values(field_id,entity_id,value)
 SELECT v.field_id,n.id,v.value FROM created n JOIN mapping m ON m.new_id=n.id
 JOIN custom_field_values v ON v.entity_id=m.old_id
 JOIN custom_fields f ON f.id=v.field_id AND f.entity_type='deal' AND f.api_only=0
 WHERE v.value<>''
)
INSERT INTO activity(deal_id,user_id,event)
SELECT id,$4,'Сделка скопирована вместе с воронкой' FROM created
