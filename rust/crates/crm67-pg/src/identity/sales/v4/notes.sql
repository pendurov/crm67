-- CRM 67 — изменённая версия today CRM, 2027-01-02.
-- v4 keeps separate id ranges for notes, communications and files.
SELECT n.* FROM (
    SELECT id,deal_id entity_id,user_id created_by,body,created_at,'common' note_type,
           NULL::text subject,attachments_json,pinned flag,NULL::bigint file_size
    FROM notes WHERE $5='deal'
    UNION ALL
    SELECT id,entity_id,user_id,body,created_at,'common',NULL,'[]'::jsonb,NULL,NULL
    FROM entity_notes WHERE entity_type=$5
    UNION ALL
    SELECT id+1000000000,deal_id,user_id,body,crm67_due(created_at),
           kind || CASE direction WHEN 'incoming' THEN '_in' ELSE '_out' END,
           subject,attachments_json,important,NULL
    FROM deal_communications WHERE $5='deal' AND deal_id IS NOT NULL AND chat_id IS NULL
    UNION ALL
    SELECT id+2000000000,entity_id,user_id,filename,crm67_due(created_at),
           'attachment',NULL,'[]'::jsonb,NULL,byte_size
    FROM attachments WHERE entity_type=$5
) n
WHERE ($5='deal' AND EXISTS (SELECT FROM deals WHERE id=n.entity_id AND deleted_at IS NULL))
   OR ($5='contact' AND EXISTS (SELECT FROM contacts WHERE id=n.entity_id AND deleted_at IS NULL))
   OR ($5='company' AND EXISTS (SELECT FROM companies WHERE id=n.entity_id AND deleted_at IS NULL))
