-- CRM 67 — изменённая версия today CRM, 2027-01-01.
CREATE FUNCTION crm67_notify_comms() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF current_setting('crm67.importing', true) = 'yes' THEN RETURN NULL; END IF;
  PERFORM pg_notify('crm67_communications',json_build_object(
    'communication_id',NEW.id,
    'what',CASE WHEN TG_OP='INSERT' THEN 'new'
                WHEN NEW.seen_at IS DISTINCT FROM OLD.seen_at THEN 'seen'
                ELSE 'status' END)::text);
  RETURN NULL;
END $$;
CREATE TRIGGER crm67_live AFTER INSERT OR UPDATE OF status,seen_at,deal_id,chat_id,inbox_lead_id
ON deal_communications FOR EACH ROW EXECUTE FUNCTION crm67_notify_comms();
