// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::sales_values as values;

pub(super) fn field<'a>(b: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    let s = match b.get(key) {
        None => "",
        Some(v) => v.as_str().ok_or("Проверьте поля заявки")?.trim(),
    };
    if s.encode_utf16().count() > max {
        return Err("Проверьте длину поля".into());
    }
    Ok(s)
}
impl Accounts {
    pub async fn lead(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        action: &str,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SECTION_INBOX, DEALS_CREATE]).with_handler(());
        let mut req = self
            .request(h, &Method::POST, "/api/inbox", "local", &route)
            .await?;
        let u = req.user().ok_or("Нет прав")?;
        let me = u.id;
        let pipes = u.pipeline_ids.clone();
        let Some(id) = id else {
            let pipe = b["pipeline_id"].as_i64().ok_or("Укажите воронку")?;
            let title = field(b, "title", 255)?;
            if title.is_empty() {
                return Err("Укажите название".into());
            }
            let saved:i64=query_scalar(
                "INSERT INTO inbox_leads(pipeline_id,title,contact_name,company_name,phone,email,website,source,message,created_by)
                SELECT id,$2,$3,$4,$5,$6,$7,$8,$9,$10 FROM pipelines WHERE id=$1 AND archived_at IS NULL
                AND ($11::bigint[] IS NULL OR id=ANY($11)) RETURNING id")
                .bind(pipe).bind(title).bind(field(b,"contact_name",255)?).bind(field(b,"company_name",255)?)
                .bind(field(b,"phone",80)?).bind(field(b,"email",254)?).bind(field(b,"website",255)?)
                .bind(field(b,"source",255)?).bind(field(b,"message",10000)?).bind(me).bind(pipes)
                .fetch_optional(&mut *req.tx).await?.ok_or("Проверьте данные заявки")?;
            req.tx.commit().await?;
            return Ok(json!({"id":saved}));
        };
        let owners = req.people().await?;
        let raw:String=query_scalar("SELECT to_jsonb(l)::text FROM inbox_leads l JOIN pipelines p ON p.id=l.pipeline_id
            WHERE l.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR p.id=ANY($2))
            AND (l.status='pending' OR $3::bigint[] IS NULL OR l.resolved_by=ANY($3)) FOR UPDATE OF l")
            .bind(id).bind(pipes).bind(owners).fetch_optional(&mut *req.tx).await?.ok_or("Запись не найдена")?;
        let lead: Value = serde_json::from_str(&raw)?;
        let current = lead["status"].as_str().unwrap_or_default();
        let mut deal = None;
        let next = match (current, action) {
            ("pending", "accept") => {
                let deal_id = req.convert(&lead, b).await?;
                query("UPDATE deal_communications SET inbox_lead_id=NULL,deal_id=$1 WHERE inbox_lead_id=$2").bind(deal_id).bind(id).execute(&mut *req.tx).await?;
                deal = Some(deal_id);
                "accepted"
            }
            ("pending", "reject") => "rejected",
            ("rejected", "restore") => "pending",
            ("pending", "not-spam") => {
                query("UPDATE inbox_leads SET suspicious='' WHERE id=$1")
                    .bind(id)
                    .execute(&mut *req.tx)
                    .await?;
                "pending"
            }
            _ => return Err("Заявка уже обработана".into()),
        };
        query("UPDATE inbox_leads SET status=$2,deal_id=$3,resolved_by=CASE WHEN $2='pending' THEN NULL ELSE $4::bigint END,
            resolved_at=CASE WHEN $2='pending' THEN NULL ELSE to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') END WHERE id=$1")
            .bind(id).bind(next).bind(deal).bind(me).execute(&mut *req.tx).await?;
        req.tx.commit().await?;
        Ok(json!({"id":id,"deal_id":deal,"status":next}))
    }
}

impl Request {
    async fn convert(&mut self, lead: &Value, b: &Value) -> Result<i64> {
        let u = self.user().ok_or("Нет прав")?;
        let creates = can(u, CONTACTS_CREATE);
        let owner = b["owner_id"]
            .as_i64()
            .or_else(|| lead["assigned_to"].as_i64())
            .unwrap_or(u.id);
        let creator = if can(u, SECTION_BASE) { owner } else { u.id };
        let stage = b["stage_id"].as_i64().ok_or("Укажите этап")?;
        let active: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM stages WHERE id=$1 AND pipeline_id=$2 AND kind='active')",
        )
        .bind(stage)
        .bind(lead["pipeline_id"].as_i64())
        .fetch_one(&mut *self.tx)
        .await?;
        if !active {
            return Err("Проверьте этап воронки".into());
        }
        let mut matched_contact = None;
        let mut matched_company = None;
        let mut company = None;
        let mut contact = lead["contact_id"].as_i64();
        for kind in [Kind::Company, Kind::Contact] {
            let (keys, body) = if kind == Kind::Company {
                if lead["company_name"] == "" {
                    continue;
                }
                (
                    values::dup_keys("company", "", "", "", field(lead, "website", 255)?),
                    json!({"name":lead["company_name"],"website":lead["website"],"owner_id":creator}),
                )
            } else {
                if contact.is_some()
                    || (lead["phone"] == "" && lead["email"] == "" && lead["contact_name"] == "")
                {
                    continue;
                }
                (
                    values::dup_keys(
                        "contact",
                        field(lead, "phone", 80)?,
                        "",
                        field(lead, "email", 254)?,
                        "",
                    ),
                    json!({"name":lead["contact_name"],"phone":lead["phone"],"email":lead["email"],"company_id":company,"owner_id":creator}),
                )
            };
            let mut ids: Vec<i64> = query_scalar(
                "SELECT DISTINCT entity_id FROM entity_keys WHERE kind=$1 AND key=ANY($2) LIMIT 2",
            )
            .bind(kind.names().1)
            .bind(keys)
            .fetch_all(&mut *self.tx)
            .await?;
            if ids.is_empty() && kind == Kind::Company {
                let name = field(lead, "company_name", 255)?;
                let base = can(self.user().ok_or("Нет прав")?, SECTION_BASE);
                let normalized = values::company(name);
                ids=query_scalar("SELECT c.id FROM companies c
                    WHERE c.deleted_at IS NULL AND ($2 OR c.owner_id=$3)
                    AND (crm67_lower(c.name)=crm67_lower($1) OR ($4<>'' AND EXISTS(
                        SELECT FROM entity_keys k WHERE k.kind='company' AND k.entity_id=c.id AND k.key='name:'||$4)))
                    ORDER BY c.id LIMIT 2")
                    .bind(name).bind(base).bind(creator).bind(normalized)
                    .fetch_all(&mut *self.tx).await?;
            }
            let n = match ids.as_slice() {
                [one] if !self.sales_rows(kind, 0, 1, Some(*one)).await?.is_empty() => *one,
                [one] => {
                    // Link only the new deal. Never amend a hidden card or attach it to a new contact.
                    if kind == Kind::Contact {
                        matched_contact = Some(*one);
                    } else {
                        matched_company = Some(*one);
                    }
                    continue;
                }
                [] if creates => self.save(kind, None, &body).await?,
                [] => return Err("Нет прав".into()),
                _ => return Err("Проверьте совпадения карточек".into()),
            };
            if kind == Kind::Company {
                company = Some(n)
            } else {
                contact = Some(n)
            }
        }
        self.persist_card(Kind::Deal,None,&json!({"stage_id":stage,"name":lead["title"],"owner_id":owner,
            "source":lead["source"],"description":lead["message"],"contact_id":contact,"company_id":company}),true,super::write::SaveMode::InboxMatch{contact:matched_contact,company:matched_company}).await
    }

    pub async fn inbox(
        &mut self,
        pipeline: Option<i64>,
        state: &str,
        search: &str,
    ) -> Result<Vec<Value>> {
        let owners = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SECTION_INBOX) {
            return Err("Нет прав".into());
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        if !details && !search.is_empty() {
            return Err("Нет прав".into());
        }
        let pipes = u.pipeline_ids.clone();
        if let Some(id) = pipeline
            && (pipes.as_ref().is_some_and(|p| !p.contains(&id))
                || !query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pipelines WHERE id=$1 AND archived_at IS NULL)",
                )
                .bind(id)
                .fetch_one(&mut *self.tx)
                .await?)
        {
            return Err("Укажите воронку".into());
        }
        let raw:Vec<String>=query_scalar(
            "SELECT (to_jsonb(l)-'peer_key'-'contact_id'-'deal_id'||jsonb_build_object('deal_id',CASE WHEN EXISTS(SELECT FROM deals d JOIN stages ds ON ds.id=d.stage_id WHERE d.id=l.deal_id AND d.deleted_at IS NULL AND ($1 IS NULL OR ds.pipeline_id=ANY($1)) AND ($5::bigint[] IS NULL OR d.owner_id=ANY($5))) THEN l.deal_id END))::text FROM inbox_leads l
             WHERE ($1::bigint[] IS NULL OR pipeline_id=ANY($1)) AND ($2::bigint IS NULL OR pipeline_id=$2)
             AND (l.status='pending' OR $5 IS NULL OR l.resolved_by=ANY($5))
             AND ($3='all' OR (status=$3 AND ($3<>'pending' OR suspicious='')) OR ($3='suspicious' AND status='pending' AND suspicious<>'')) AND ($4='' OR strpos(crm67_lower(concat_ws(' ',title,contact_name,company_name,phone,email,message)),crm67_lower($4))>0)
             ORDER BY id DESC LIMIT 200")
            .bind(pipes).bind(pipeline).bind(state).bind(search).bind(owners).fetch_all(&mut *self.tx).await?;
        let mut out = Vec::new();
        for r in raw {
            let mut item: Value = serde_json::from_str(&r)?;
            if !details {
                for key in ["email", "phone", "website"] {
                    item[key] = json!("")
                }
                for key in [
                    "title",
                    "company_name",
                    "contact_name",
                    "message",
                    "source",
                    "suspicious",
                ] {
                    if let Some(s) = item[key].as_str() {
                        item[key] = json!(crm_core::sql::mask(s))
                    }
                }
            }
            out.push(item)
        }
        Ok(out)
    }
}
