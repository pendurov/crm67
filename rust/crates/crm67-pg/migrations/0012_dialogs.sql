-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- The inbox and room keys share the same namespace as the original dialog list.
CREATE INDEX crm67_thread_place ON deal_communications
 (conv_key,(coalesce(deal_id,-inbox_lead_id,0)),id DESC) WHERE kind='message';
CREATE VIEW crm67_messages AS
 SELECT coalesce(deal_id,-inbox_lead_id,0) AS place,conv_key,integration_id,channel,id,
        (direction='incoming')::int AS waiting,(direction='incoming' AND seen_at IS NULL)::int AS unread
 FROM deal_communications
 WHERE kind='message' AND source='integration' AND integration_id IS NOT NULL
 AND conv_key IS NOT NULL AND channel IS NOT NULL AND peer<>'';

-- Rebuild the derived index once for installations upgraded from versions 1–11.
DELETE FROM comms_chats;
INSERT INTO comms_chats(place,conv_key,integration_id,channel,last_id,waiting,unseen,owner_id)
 SELECT DISTINCT ON (place,conv_key) place,conv_key,integration_id,channel,m.id,waiting,
 sum(unread) OVER (PARTITION BY place,conv_key),d.owner_id
 FROM crm67_messages m LEFT JOIN deals d ON d.id=m.place ORDER BY place,conv_key,m.id DESC;

CREATE FUNCTION crm67_dialog_owner() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE comms_chats SET owner_id=NEW.owner_id WHERE place=NEW.id;
 RETURN NULL;
END $$;
CREATE TRIGGER crm67_dialog_owner AFTER UPDATE OF owner_id ON deals
 FOR EACH ROW WHEN (OLD.owner_id IS DISTINCT FROM NEW.owner_id) EXECUTE FUNCTION crm67_dialog_owner();

CREATE FUNCTION crm67_dialog_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF current_setting('crm67.importing',true)='yes' THEN RETURN NULL; END IF;
 INSERT INTO comms_chats AS t(place,conv_key,integration_id,channel,last_id,waiting,unseen,owner_id)
 VALUES(coalesce(NEW.deal_id,-NEW.inbox_lead_id,0),NEW.conv_key,NEW.integration_id,NEW.channel,
 NEW.id,(NEW.direction='incoming')::int,(NEW.direction='incoming' AND NEW.seen_at IS NULL)::int,
 (SELECT owner_id FROM deals WHERE id=NEW.deal_id))
 ON CONFLICT(place,conv_key) DO UPDATE SET
 unseen=t.unseen+excluded.unseen, last_id=greatest(t.last_id,excluded.last_id),
 waiting=CASE WHEN excluded.last_id>t.last_id THEN excluded.waiting ELSE t.waiting END,
 channel=CASE WHEN excluded.last_id>t.last_id THEN excluded.channel ELSE t.channel END,
 integration_id=CASE WHEN excluded.last_id>t.last_id THEN excluded.integration_id ELSE t.integration_id END;
 RETURN NULL;
END $$;
CREATE TRIGGER crm67_dialog_insert AFTER INSERT ON deal_communications FOR EACH ROW WHEN
 (NEW.kind='message' AND NEW.source='integration' AND NEW.integration_id IS NOT NULL
 AND NEW.conv_key IS NOT NULL AND NEW.channel IS NOT NULL AND NEW.peer<>'')
 EXECUTE FUNCTION crm67_dialog_insert();

-- A bulk move or read receipt should refresh each affected conversation only once.
CREATE FUNCTION crm67_dialog_refresh() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE pair record; affected text;
BEGIN
 IF current_setting('crm67.importing',true)='yes' THEN RETURN NULL; END IF;
 affected:='SELECT DISTINCT coalesce(deal_id,-inbox_lead_id,0) AS place,conv_key FROM previous WHERE kind=''message'' AND conv_key IS NOT NULL';
 IF TG_OP='UPDATE' THEN
   affected:=affected||' UNION SELECT coalesce(deal_id,-inbox_lead_id,0),conv_key FROM current_rows WHERE kind=''message'' AND conv_key IS NOT NULL';
 END IF;
 FOR pair IN EXECUTE affected||' ORDER BY 1,2' LOOP
   DELETE FROM comms_chats WHERE place=pair.place AND conv_key=pair.conv_key;
   INSERT INTO comms_chats(place,conv_key,integration_id,channel,last_id,waiting,unseen,owner_id)
    SELECT place,conv_key,integration_id,channel,id,waiting,sum(unread) OVER (),
           (SELECT owner_id FROM deals WHERE id=pair.place)
    FROM crm67_messages WHERE place=pair.place AND conv_key=pair.conv_key ORDER BY id DESC LIMIT 1;
 END LOOP;
 RETURN NULL;
END $$;
CREATE TRIGGER crm67_dialog_update AFTER UPDATE ON deal_communications
 REFERENCING OLD TABLE AS previous NEW TABLE AS current_rows FOR EACH STATEMENT EXECUTE FUNCTION crm67_dialog_refresh();
CREATE TRIGGER crm67_dialog_delete AFTER DELETE ON deal_communications
 REFERENCING OLD TABLE AS previous FOR EACH STATEMENT EXECUTE FUNCTION crm67_dialog_refresh();
