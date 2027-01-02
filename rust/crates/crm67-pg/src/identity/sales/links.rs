// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    pub async fn deal_link(
        &self,
        h: &HeaderMap,
        deal: i64,
        new: bool,
        remove: Option<i64>,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(if new {
            &[DEALS_EDIT, CONTACTS_CREATE]
        } else {
            &[DEALS_EDIT]
        })
        .with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        r.require_visible(Kind::Deal, deal).await?;
        query("SELECT id FROM deals WHERE id=$1 AND deleted_at IS NULL FOR UPDATE")
            .bind(deal)
            .fetch_one(&mut *r.tx)
            .await?;
        let id = if new {
            r.save(Kind::Contact, None, b).await?
        } else {
            let id = remove
                .or_else(|| b["contact_id"].as_i64())
                .ok_or("Укажите контакт")?;
            if r.sales_rows(Kind::Contact, 0, 1, Some(id))
                .await?
                .is_empty()
            {
                return Err(if remove.is_some() {
                    "Запись не найдена"
                } else {
                    "Проверьте контакт"
                }
                .into());
            }
            id
        };
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(me.to_string())
            .execute(&mut *r.tx)
            .await?;
        let action = if remove.is_some() {
            if query("DELETE FROM deal_contacts WHERE deal_id=$1 AND contact_id=$2")
                .bind(deal)
                .bind(id)
                .execute(&mut *r.tx)
                .await?
                .rows_affected()
                == 0
            {
                return Err("Запись не найдена".into());
            }
            query("UPDATE deals SET contact_id=(SELECT dc.contact_id FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id AND c.deleted_at IS NULL WHERE dc.deal_id=$1 ORDER BY dc.created_at,dc.contact_id LIMIT 1),updated_at=now() WHERE id=$1 AND contact_id=$2").bind(deal).bind(id).execute(&mut *r.tx).await?;
            "Контакт отвязан"
        } else {
            if query("INSERT INTO deal_contacts(deal_id,contact_id) VALUES($1,$2) ON CONFLICT DO NOTHING").bind(deal).bind(id).execute(&mut *r.tx).await?.rows_affected()==0{return Err("Контакт уже связан со сделкой".into())}
            query("UPDATE deals SET contact_id=$2,updated_at=now() WHERE id=$1 AND contact_id IS NULL").bind(deal).bind(id).execute(&mut *r.tx).await?;
            "Контакт добавлен"
        };
        query("INSERT INTO activity(deal_id,user_id,event) SELECT $1,$2,$3::text||' '||name FROM contacts WHERE id=$4").bind(deal).bind(me).bind(action).bind(id).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(json!({"ok":true,"id":id,"deal_id":deal}))
    }
}

impl Request {
    pub async fn related(
        &mut self,
        id: i64,
        limit: u16,
        offset: i64,
    ) -> Result<(Vec<Value>, i64, Value)> {
        self.require_visible(Kind::Deal, id).await?;
        self.related_rows(id, limit, offset).await
    }
    pub(super) async fn related_rows(
        &mut self,
        id: i64,
        limit: u16,
        offset: i64,
    ) -> Result<(Vec<Value>, i64, Value)> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let (raw,n,twin):(String,i64,Option<String>)=query_as(
 "WITH linked AS (SELECT DISTINCT b.deal_id FROM deal_contacts a JOIN deal_contacts b USING(contact_id) WHERE a.deal_id=$1),
 candidates AS (SELECT d.id,d.name,d.price,d.updated_at,s.name stage_name,s.color stage_color,p.name pipeline_name,u.name owner_name,
 (l.deal_id IS NOT NULL AND s.kind='active' AND own.kind='active' AND s.pipeline_id=own.pipeline_id) twin
 FROM deals base JOIN stages own ON own.id=base.stage_id JOIN deals d ON d.id<>base.id JOIN stages s ON s.id=d.stage_id JOIN pipelines p ON p.id=s.pipeline_id LEFT JOIN users u ON u.id=d.owner_id LEFT JOIN linked l ON l.deal_id=d.id
 WHERE base.id=$1 AND d.deleted_at IS NULL AND (d.company_id=base.company_id OR l.deal_id IS NOT NULL)
 AND ($2::bigint[] IS NULL OR d.owner_id=ANY($2)) AND ($3::bigint[] IS NULL OR s.pipeline_id=ANY($3)))
 SELECT coalesce(jsonb_agg(to_jsonb(x)-'twin' ORDER BY updated_at DESC,id DESC),'[]')::text,(SELECT count(*) FROM candidates),
 (SELECT jsonb_build_object('id',id,'name',name)::text FROM candidates WHERE twin ORDER BY updated_at DESC,id DESC LIMIT 1)
 FROM (SELECT * FROM candidates ORDER BY updated_at DESC,id DESC LIMIT $4 OFFSET $5) x")
 .bind(id).bind(people).bind(u.pipeline_ids.clone()).bind(i64::from(limit)).bind(offset.max(0)).fetch_one(&mut *self.tx).await?;
        let mut items: Vec<Value> = serde_json::from_str(&raw)?;
        let mut other: Value = serde_json::from_str(twin.as_deref().unwrap_or("null"))?;
        if !details {
            for item in items.iter_mut().chain([&mut other]) {
                if let Some(name) = item["name"].as_str() {
                    item["name"] = json!(crm_core::sql::mask(name))
                }
            }
        }
        Ok((items, n, other))
    }
}
