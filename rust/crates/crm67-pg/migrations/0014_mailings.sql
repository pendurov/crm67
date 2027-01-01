-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Только явный запуск или продолжение в CRM 67 разрешает фоновую отправку.
CREATE TABLE crm67_mailing_runs (
 mailing_id bigint PRIMARY KEY REFERENCES mailings(id) ON DELETE CASCADE
);
CREATE VIEW crm67_mailing_dialogs AS
 SELECT d.id deal_id,t.conv_key,t.last_id,t.integration_id,t.channel,d.owner_id,s.pipeline_id,d.stage_id,d.tags,
 last.created_at,m.peer,d.name deal_name,coalesce(m.contact_id,last.contact_id,d.contact_id) contact_id
 FROM comms_chats t JOIN deals d ON d.id=t.place AND d.deleted_at IS NULL JOIN stages s ON s.id=d.stage_id
 JOIN deal_communications last ON last.id=t.last_id
 JOIN LATERAL (SELECT i.peer,i.contact_id FROM deal_communications i WHERE i.deal_id=t.place AND i.conv_key=t.conv_key
    AND i.integration_id=t.integration_id AND i.channel=t.channel AND i.source='integration' AND i.kind='message'
    AND i.direction='incoming' AND i.peer<>'' ORDER BY i.id DESC LIMIT 1) m ON true
 WHERE m.peer !~ '^tg@.*[.][gs][0-9]'
 AND NOT EXISTS(SELECT FROM mailing_optouts o WHERE o.contact_id=coalesce(m.contact_id,last.contact_id,d.contact_id))
 AND NOT EXISTS(SELECT FROM mailing_recipients r WHERE r.conv_key=t.conv_key AND r.sent_ms>extract(epoch FROM now())*1000-86400000 AND r.status IN ('pending','sent'))
 AND NOT EXISTS(SELECT FROM mailing_recipients r WHERE r.contact_id=coalesce(m.contact_id,last.contact_id,d.contact_id) AND r.sent_ms>extract(epoch FROM now())*1000-86400000 AND r.status IN ('pending','sent'));

CREATE FUNCTION crm67_mailing_message() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE mailing_recipients SET status=CASE WHEN NEW.status IN ('sent','read','delivered') THEN 'sent' ELSE NEW.status END WHERE message_id=NEW.id;
 RETURN NULL;
END $$;
CREATE TRIGGER crm67_mailing_message AFTER UPDATE OF status ON deal_communications FOR EACH ROW
 WHEN (NEW.subject='mailing' AND OLD.status IS DISTINCT FROM NEW.status AND NEW.status IS NOT NULL)
 EXECUTE FUNCTION crm67_mailing_message();

CREATE FUNCTION crm67_mailing_result() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE mailings SET sent=sent+(NEW.status='sent')::int-(OLD.status='sent')::int,
 errors=errors+(NEW.status='failed')::int-(OLD.status='failed')::int,
 skipped=skipped+(NEW.status='skipped')::int,
 streak=CASE WHEN NEW.status='failed' THEN streak+1 WHEN NEW.status='sent' THEN 0 ELSE streak END
 WHERE id=NEW.mailing_id;
 UPDATE mailings SET state=CASE WHEN streak>=5 THEN 'paused' ELSE 'done' END,reason=CASE WHEN streak>=5 THEN 'errors' END
 WHERE id=NEW.mailing_id AND state='running' AND (streak>=5 OR sent+errors+skipped=total);
 RETURN NULL;
END $$;
CREATE TRIGGER crm67_mailing_result AFTER UPDATE OF status ON mailing_recipients FOR EACH ROW
 WHEN (NEW.status<>OLD.status) EXECUTE FUNCTION crm67_mailing_result();
