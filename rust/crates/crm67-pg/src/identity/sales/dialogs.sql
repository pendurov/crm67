-- CRM 67 — изменённая версия today CRM, 2027-01-01.
SELECT to_jsonb(x)::text FROM (
 SELECT t.place||':'||t.conv_key AS id,t.conv_key AS thread,t.channel,
 CASE WHEN i.hosted_id IS NULL THEN i.name ELSE
   (SELECT ch->>'title' FROM jsonb_array_elements(i.channels_json) ch WHERE ch->>'code'=t.channel LIMIT 1)
 END AS channel_title,
 d.id AS deal_id,l.id AS lead_id,r.id AS chat_id,d.name AS deal_name,l.title AS lead_title,
 coalesce(s.pipeline_id,l.pipeline_id,r.pipeline_id) AS pipeline_id,d.stage_id,s.name AS stage_name,
 s.color AS stage_color,coalesce(d.owner_id,l.assigned_to,r.assigned_to) AS owner_id,u.name AS owner_name,
 coalesce(nullif(ct.name,''),nullif(l.contact_name,''),r.contact_name,'') AS name,
 t.last_id,c.created_at AS last_at,c.direction AS last_direction,left(c.body,160) AS last_text,
 t.waiting=1 AS waiting,t.unseen,c.peer ~ '^tg@.*[.][gs][0-9]' AS telegram_group
 FROM comms_chats t JOIN deal_communications c ON c.id=t.last_id AND c.conv_key=t.conv_key
 JOIN integration_links i ON i.id=c.integration_id
 LEFT JOIN deals d ON d.id=c.deal_id AND d.deleted_at IS NULL
 LEFT JOIN stages s ON s.id=d.stage_id
 LEFT JOIN contacts ct ON ct.id=d.contact_id AND ct.deleted_at IS NULL
 LEFT JOIN inbox_leads l ON l.id=c.inbox_lead_id AND l.status='pending'
 LEFT JOIN chat_rooms r ON r.id=c.chat_id AND r.conv_key=t.conv_key
 LEFT JOIN users u ON u.id=coalesce(d.owner_id,l.assigned_to,r.assigned_to)
 JOIN pipelines p ON p.id=coalesce(s.pipeline_id,l.pipeline_id,r.pipeline_id)
 WHERE t.last_id<$1 AND ($2='' OR t.channel=$2) AND ($3<>'waiting' OR t.waiting=1)
 AND ($4::bigint[] IS NULL OR p.id=ANY($4))
 AND ((d.id IS NOT NULL AND ($5::bigint[] IS NULL OR d.owner_id=ANY($5)) AND ($3<>'mine' OR d.owner_id=$6))
    OR ($7 AND ($3<>'mine' OR coalesce(l.assigned_to,r.assigned_to)=$6) AND p.archived_at IS NULL AND (l.id IS NOT NULL OR r.id IS NOT NULL)))
 AND ($8='' OR strpos(crm67_lower(concat_ws(' ',ct.name,d.name,l.contact_name,l.title,r.contact_name,r.title,c.body)),crm67_lower($8))>0)
 ORDER BY t.last_id DESC LIMIT $9
) x ORDER BY last_id DESC
