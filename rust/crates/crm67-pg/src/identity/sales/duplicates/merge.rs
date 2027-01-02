// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
const CHANGED: &str = "После объединения записи изменились";
const MISSING: &str = "Запись не найдена";

// Each link is addressed by its primary key. Never take SQL identifiers from a snapshot.
fn links(kind: Kind) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut refs = vec![
        ("entity_activity", "entity_id", "id"),
        ("entity_notes", "entity_id", "id"),
        ("attachments", "entity_id", "id"),
    ];
    if kind == Kind::Company {
        refs.extend([
            ("deals", "company_id", "id"),
            ("tasks", "company_id", "id"),
            ("contacts", "company_id", "id"),
        ]);
    } else {
        for table in [
            "deals",
            "tasks",
            "inbox_leads",
            "deal_communications",
            "chat_rooms",
        ] {
            refs.push((table, "contact_id", "id"));
        }
        refs.push(("channel_peers", "contact_id", "integration_id,channel,peer"));
        refs.push(("mailing_recipients", "contact_id", "mailing_id,seq"));
    }
    refs
}
impl Accounts {
    pub async fn merge(&self, h: &HeaderMap, undo: Option<i64>, body: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[CONTACTS_EDIT, CONTACTS_DELETE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/merge", "local", &route)
            .await?;
        let me = r.merge_access().await?;
        let result = if let Some(id) = undo {
            r.revert_merge(id, me).await?
        } else {
            let kind = kind_for(body["kind"].as_str().unwrap_or(""))?;
            let target = body["target_id"]
                .as_i64()
                .ok_or("Проверьте главную запись")?;
            let sources: Vec<i64> = serde_json::from_value(body["source_ids"].clone())
                .map_err(|_| "Проверьте записи")?;
            if !(1..=10).contains(&sources.len())
                || target <= 0
                || sources.iter().any(|&id| id <= 0 || id == target)
                || sources.iter().collect::<BTreeSet<_>>().len() != sources.len()
            {
                return Err("Проверьте записи".into());
            }
            let (table, label) = kind.names();
            for id in std::iter::once(&target).chain(&sources) {
                r.require_visible(kind, *id).await?;
            }
            let before = r.merge_state(kind, target, &sources).await?;
            let cards = before["cards"].as_array().ok_or(MISSING)?;
            if cards.len() != sources.len() + 1
                || cards
                    .iter()
                    .any(|v| !v["deleted_at"].is_null() || !v["merged_into"].is_null())
            {
                return Err(MISSING.into());
            }
            let mut values = body["values"].clone();
            if !values.is_object() {
                return Err("Проверьте значения".into());
            }
            if let Some(custom) = body.get("custom") {
                values["fields"] = custom.clone();
            }
            query(&format!(
                "UPDATE {table} SET deleted_at=now(),merged_into=$1 WHERE id=ANY($2)"
            ))
            .bind(target)
            .bind(&sources)
            .execute(&mut *r.tx)
            .await?;
            query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=ANY($2)")
                .bind(label)
                .bind(&sources)
                .execute(&mut *r.tx)
                .await?;
            r.save(kind, Some(target), &values).await?;
            r.move_links(kind, target, &sources).await?;
            let after = r.merge_state(kind, target, &sources).await?;
            let title = cards
                .iter()
                .map(|c| c["name"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(", ");
            let snapshot = json!({"version":"pg1","before":before,"after":after});
            let id:i64=query_scalar("INSERT INTO entity_merges(kind,target_id,source_ids_json,label,snapshot_json,user_id) VALUES($1,$2,$3::jsonb,$4,$5::jsonb,$6) RETURNING id").bind(label).bind(target).bind(json!(sources).to_string()).bind(title).bind(snapshot.to_string()).bind(me).fetch_one(&mut *r.tx).await?;
            let title = if kind == Kind::Contact {
                "Контакты объединены"
            } else {
                "Компании объединены"
            };
            let undo = r
                .undo_token(
                    &format!("{title}: {}", sources.len() + 1),
                    vec![json!({"merge":id})],
                )
                .await?;
            json!({"ok":true,"id":id,"merge_id":id,"target_id":target,"undo":undo})
        };
        r.tx.commit().await?;
        Ok(result)
    }
}
impl Request {
    async fn merge_state(&mut self, kind: Kind, target: i64, sources: &[i64]) -> Result<Value> {
        let mut ids = sources.to_vec();
        ids.push(target);
        let (table, label) = kind.names();
        let raw:String=query_scalar(&format!("SELECT jsonb_build_object(
        'cards',(SELECT jsonb_agg(to_jsonb(x) ORDER BY id) FROM (SELECT * FROM {table} WHERE id=ANY($1) ORDER BY id FOR UPDATE) x),
        'fields',(SELECT jsonb_agg(to_jsonb(v) ORDER BY v.field_id,v.entity_id) FROM custom_field_values v JOIN custom_fields f ON v.field_id=f.id WHERE v.entity_id=ANY($1) AND f.entity_type=$2),
        'keys',(SELECT jsonb_agg(to_jsonb(k) ORDER BY entity_id,key) FROM entity_keys k WHERE kind=$2 AND entity_id=ANY($1)))::text")).bind(&ids).bind(label).fetch_one(&mut *self.tx).await?;
        let mut state: Value = serde_json::from_str(&raw)?;
        for (table, col, pk) in links(kind) {
            let filter = if col == "entity_id" {
                format!("AND entity_type='{label}'")
            } else {
                String::new()
            };
            let raw:String=query_scalar(&format!("SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY {pk}),'[]')::text FROM (SELECT {pk},{col} FROM {table} WHERE {col}=ANY($1) {filter}) t")).bind(&ids).fetch_one(&mut *self.tx).await?;
            state[table] = serde_json::from_str(&raw)?;
        }
        if kind == Kind::Contact {
            for table in ["deal_contacts", "mailing_optouts"] {
                let raw:String=query_scalar(&format!("SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)),'[]')::text FROM {table} t WHERE contact_id=ANY($1)")).bind(&ids).fetch_one(&mut *self.tx).await?;
                state[table] = serde_json::from_str(&raw)?;
            }
        }
        Ok(state)
    }
    async fn move_links(&mut self, kind: Kind, target: i64, sources: &[i64]) -> Result<()> {
        let label = kind.names().1;
        for (table, col, _) in links(kind) {
            let filter = if col == "entity_id" {
                format!("AND entity_type='{label}'")
            } else {
                String::new()
            };
            query(&format!(
                "UPDATE {table} SET {col}=$1 WHERE {col}=ANY($2) {filter}"
            ))
            .bind(target)
            .bind(sources)
            .execute(&mut *self.tx)
            .await?;
        }
        if kind == Kind::Contact {
            query("INSERT INTO deal_contacts(deal_id,contact_id) SELECT DISTINCT deal_id,$1 FROM deal_contacts WHERE contact_id=ANY($2) ON CONFLICT DO NOTHING").bind(target).bind(sources).execute(&mut *self.tx).await?;
            query("DELETE FROM deal_contacts WHERE contact_id=ANY($1)")
                .bind(sources)
                .execute(&mut *self.tx)
                .await?;
            query("INSERT INTO mailing_optouts SELECT $1 WHERE EXISTS(SELECT FROM mailing_optouts WHERE contact_id=ANY($2)) ON CONFLICT DO NOTHING").bind(target).bind(sources).execute(&mut *self.tx).await?;
        } else {
            query(
                "UPDATE entity_keys SET company_id=$1 WHERE kind='contact' AND company_id=ANY($2)",
            )
            .bind(target)
            .bind(sources)
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }
    async fn restore_merge(
        &mut self,
        kind: Kind,
        target: i64,
        sources: &[i64],
        old: &Value,
    ) -> Result<()> {
        let (table, label) = kind.names();
        let cols = if kind == Kind::Contact {
            super::super::write::CONTACT
        } else {
            super::super::write::COMPANY
        };
        let sets = cols
            .iter()
            .map(|c| format!("{c}=v.{c}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut ids = sources.to_vec();
        ids.push(target);
        query(&format!("UPDATE {table} e SET {sets},deleted_at=NULL,merged_into=NULL FROM jsonb_populate_recordset(NULL::{table},$1::jsonb) v WHERE e.id=v.id AND e.id=ANY($2)")).bind(old["cards"].to_string()).bind(&ids).execute(&mut *self.tx).await?;
        for (table, col, pk) in links(kind) {
            let keys = pk
                .split(',')
                .map(|c| format!("e.{c}=v.{c}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            query(&format!("UPDATE {table} e SET {col}=v.{col} FROM jsonb_populate_recordset(NULL::{table},$1::jsonb) v WHERE {keys} AND e.{col}=$2 AND v.{col}=ANY($3)")).bind(old[table].to_string()).bind(target).bind(sources).execute(&mut *self.tx).await?;
        }
        if kind == Kind::Contact {
            query("DELETE FROM deal_contacts WHERE contact_id=ANY($1)")
                .bind(&ids)
                .execute(&mut *self.tx)
                .await?;
            query("INSERT INTO deal_contacts SELECT * FROM jsonb_populate_recordset(NULL::deal_contacts,$1::jsonb)").bind(old["deal_contacts"].to_string()).execute(&mut *self.tx).await?;
        } else {
            query("UPDATE entity_keys k SET company_id=c.company_id FROM contacts c WHERE k.kind='contact' AND k.entity_id=c.id AND c.company_id=ANY($1)").bind(sources).execute(&mut *self.tx).await?;
        }
        query("DELETE FROM custom_field_values v USING custom_fields f WHERE v.field_id=f.id AND f.entity_type=$1 AND v.entity_id=$2").bind(label).bind(target).execute(&mut *self.tx).await?;
        query("INSERT INTO custom_field_values SELECT * FROM jsonb_populate_recordset(NULL::custom_field_values,NULLIF($1::jsonb,'null')) WHERE entity_id=$2").bind(old["fields"].to_string()).bind(target).execute(&mut *self.tx).await?;
        query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=ANY($2)")
            .bind(label)
            .bind(&ids)
            .execute(&mut *self.tx)
            .await?;
        query("INSERT INTO entity_keys SELECT * FROM jsonb_populate_recordset(NULL::entity_keys,NULLIF($1::jsonb,'null'))").bind(old["keys"].to_string()).execute(&mut *self.tx).await?;
        Ok(())
    }
}

impl Request {
    pub(in crate::identity::sales) async fn merge_access(&mut self) -> Result<i64> {
        let u = self.user().ok_or("Нет прав")?;
        if ![SEE_CONTACT_DETAILS, CONTACTS_EDIT, CONTACTS_DELETE]
            .iter()
            .all(|&right| can(u, right))
        {
            return Err("Нет прав".into());
        }
        let me = u.id;
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(me.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(me)
    }
    pub(in crate::identity::sales) async fn revert_merge(
        &mut self,
        id: i64,
        me: i64,
    ) -> Result<Value> {
        let (label,target,ids,snap,undone):(String,i64,String,String,bool)=query_as("SELECT kind,target_id,source_ids_json::text,snapshot_json::text,undone_at IS NOT NULL FROM entity_merges WHERE id=$1 AND created_at>=now()-interval '30 days' FOR UPDATE").bind(id).fetch_optional(&mut *self.tx).await?.ok_or(MISSING)?;
        let kind = kind_for(&label)?;
        self.require_visible(kind, target).await?;
        if undone {
            return Err("Объединение уже отменено".into());
        }
        let sources: Vec<i64> = serde_json::from_str(&ids)?;
        let snap: Value = serde_json::from_str(&snap)?;
        if snap["version"] != "pg1"
            || self.merge_state(kind, target, &sources).await? != snap["after"]
        {
            return Err(CHANGED.into());
        }
        self.restore_merge(kind, target, &sources, &snap["before"])
            .await?;
        query("UPDATE entity_merges SET undone_at=now(),undone_by=$2 WHERE id=$1")
            .bind(id)
            .bind(me)
            .execute(&mut *self.tx)
            .await?;
        Ok(json!({"ok":true,"target_id":target}))
    }
}
