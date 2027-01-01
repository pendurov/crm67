-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- Imported jobs and communication bridge actions are never picked up by the general worker.
ALTER TABLE webhook_deliveries ADD COLUMN crm67_managed boolean NOT NULL DEFAULT false;
CREATE FUNCTION crm67_hook_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  topic text;
  detail jsonb;
  event bigint;
  destinations bigint[];
BEGIN
  IF current_setting('crm67.importing',true)='yes' THEN RETURN NULL; END IF;
  IF TG_TABLE_NAME='inbox_leads' THEN topic:='lead.created';
  ELSIF TG_OP='INSERT' THEN topic:='deal.created';
  ELSIF OLD.stage_id IS DISTINCT FROM NEW.stage_id THEN topic:='deal.stage_changed';
  ELSE RETURN NULL; END IF;
  SELECT array_agg(w.id) INTO destinations FROM webhook_endpoints w
  WHERE w.active=1 AND w.events_json ? topic AND NOT EXISTS(SELECT FROM integration_links l WHERE l.webhook_endpoint_id=w.id);
  IF destinations IS NULL THEN RETURN NULL; END IF;
  IF topic='lead.created' THEN
    detail:=jsonb_build_object('id',NEW.id,'pipeline_id',NEW.pipeline_id,'title',NEW.title,'contact_name',NEW.contact_name,
    'company_name',NEW.company_name,'phone',NEW.phone,'email',NEW.email,'source',NEW.source,'status',NEW.status);
  ELSE
    detail:=jsonb_build_object('id',NEW.id,'pipeline_id',(SELECT pipeline_id FROM stages WHERE id=NEW.stage_id),
    'stage_id',NEW.stage_id,'name',NEW.name,'price',NEW.price,'owner_id',NEW.owner_id);
    IF TG_OP='INSERT' THEN detail:=detail||jsonb_build_object('source',NEW.source);
    ELSE detail:=detail||jsonb_build_object('previous_stage_id',OLD.stage_id); END IF;
  END IF;
  INSERT INTO webhook_events(event_type,payload_json) VALUES(topic,detail) RETURNING id INTO event;
  INSERT INTO webhook_deliveries(endpoint_id,event_id,crm67_managed) SELECT unnest(destinations),event,true;
  RETURN NULL;
END;
$$;
CREATE TRIGGER crm67_lead_hook AFTER INSERT ON inbox_leads FOR EACH ROW EXECUTE FUNCTION crm67_hook_event();
CREATE TRIGGER crm67_deal_hook AFTER INSERT OR UPDATE OF stage_id ON deals FOR EACH ROW EXECUTE FUNCTION crm67_hook_event();
