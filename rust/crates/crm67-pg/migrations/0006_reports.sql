-- CRM 67 — изменённая версия today CRM, 2027-01-01.
CREATE INDEX crm67_activity_time ON activity(created_at,user_id);
CREATE INDEX crm67_entity_time ON entity_activity(created_at,user_id);
CREATE INDEX crm67_access_time ON access_activity(created_at,user_id);
CREATE INDEX crm67_communications_time ON deal_communications(created_at,user_id);
CREATE INDEX crm67_presence_time ON user_presence(minute,user_id);
CREATE INDEX crm67_chat_contact ON chat_rooms(contact_id);
CREATE INDEX crm67_merge_time ON entity_merges(created_at) WHERE undone_at IS NULL;
