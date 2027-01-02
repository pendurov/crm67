// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    pub async fn entity_note(&self, h: &HeaderMap, kind: Kind, id: i64, b: &Value) -> Result<i64> {
        if kind == Kind::Deal || h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[NOTES_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/entity-notes", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        if r.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        let body = b["body"].as_str().unwrap_or("").trim();
        if body.is_empty() || body.encode_utf16().count() > 10000 {
            return Err("Проверьте текст".into());
        }
        let n=query_scalar("INSERT INTO entity_notes(entity_type,entity_id,user_id,body) VALUES($1,$2,$3,$4) RETURNING id").bind(kind.names().1).bind(id).bind(me).bind(body).fetch_one(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(n)
    }
    pub async fn pin_note(&self, h: &HeaderMap, deal: i64, id: i64, b: &Value) -> Result<()> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[NOTES_CREATE, SEE_NOTES]).with_handler(());
        let mut r = self
            .request(h, &Method::PATCH, "/api/deals", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        if r.sales_rows(Kind::Deal, 0, 1, Some(deal)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        let pin = b["pinned"].as_bool().ok_or("Проверьте закрепление")?;
        let old: i64 =
            query_scalar("SELECT pinned FROM notes WHERE deal_id=$1 AND id=$2 FOR UPDATE")
                .bind(deal)
                .bind(id)
                .fetch_optional(&mut *r.tx)
                .await?
                .ok_or("Запись не найдена")?;
        if old != i64::from(pin) {
            query("UPDATE notes SET pinned=$1 WHERE id=$2")
                .bind(i64::from(pin))
                .bind(id)
                .execute(&mut *r.tx)
                .await?;
            query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                .bind(deal)
                .bind(me)
                .bind(if pin {
                    "Заметка закреплена"
                } else {
                    "Заметка откреплена"
                })
                .execute(&mut *r.tx)
                .await?;
        }
        r.tx.commit().await?;
        Ok(())
    }

    pub async fn mark_reminder(&self, h: &HeaderMap, donate: bool) -> Result<()> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::signed_in().with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/me", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        let field = if donate {
            "donate_seen_at"
        } else {
            "share_seen_at"
        };
        query(&format!("UPDATE users SET {field}=$1 WHERE id=$2"))
            .bind(crm_core::sales_values::now_iso())
            .bind(me)
            .execute(&mut *r.tx)
            .await?;
        r.tx.commit().await?;
        Ok(())
    }

    pub async fn add_entry(&self, h: &HeaderMap, deal: i64, note: bool, b: &Value) -> Result<i64> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route =
            Declaration::need(&[if note { NOTES_CREATE } else { DEALS_EDIT }]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        if r.sales_rows(Kind::Deal, 0, 1, Some(deal)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        let body = b["body"].as_str().unwrap_or("").trim();
        if body.is_empty() || body.encode_utf16().count() > 10000 {
            return Err("Проверьте текст".into());
        }
        let ids = r
            .attachment_ids(Some((Kind::Deal, deal)), &b["attachment_ids"])
            .await?
            .to_string();
        let id = if note {
            query_scalar("INSERT INTO notes(deal_id,user_id,body,attachments_json) VALUES($1,$2,$3,$4::jsonb) RETURNING id")
                .bind(deal)
                .bind(me)
                .bind(body).bind(&ids)
                .fetch_one(&mut *r.tx)
                .await?
        } else {
            let kind = b["kind"].as_str().unwrap_or("");
            let dir = b["direction"].as_str().unwrap_or("");
            let subject = b["subject"].as_str().unwrap_or("").trim();
            if !matches!(kind, "call" | "message" | "email")
                || !matches!(dir, "incoming" | "outgoing")
                || (!subject.is_empty() && kind != "email")
                || subject.encode_utf16().count() > 255
            {
                return Err("Проверьте запись".into());
            }
            query_scalar("INSERT INTO deal_communications(deal_id,user_id,body,kind,direction,subject,important,seen_at,attachments_json)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9::jsonb) RETURNING id")
                .bind(deal).bind(me).bind(body).bind(kind).bind(dir).bind(subject).bind(i64::from(b["important"]==true))
                .bind(crm_core::sales_values::now_iso()).bind(&ids).fetch_one(&mut *r.tx).await?
        };
        r.tx.commit().await?;
        Ok(id)
    }
}
impl Request {
    pub async fn reminder(&mut self, donate: bool) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        let me = u.id;
        let owner = u.role_kind == "owner";
        let (start,seen,share,count):(String,String,bool,i64)=query_as(
            "SELECT to_char(a.start AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US'),u.donate_seen_at,
             u.share_seen_at='' AND a.start<=now()-interval '14 days',a.n
             FROM users u CROSS JOIN (SELECT min(created_at) AS start,count(*) AS n FROM users) a WHERE u.id=$1")
            .bind(me).fetch_one(&mut *self.tx).await?;
        if !donate {
            return Ok(json!({"due":share}));
        }
        if owner && let Some(months) = crm_core::donation_due(&start, &seen) {
            return Ok(json!({"due":true,"months":months,"team":count}));
        }
        Ok(json!({"due":false}))
    }
    pub async fn detail(&mut self, kind: Kind, id: i64) -> Result<Option<Value>> {
        let Some(mut item) = self.sales_card(kind, id).await? else {
            return Ok(None);
        };
        let u = self.user().ok_or("Нет прав")?;
        let notes = can(u, SEE_NOTES);
        let details = can(u, SEE_CONTACT_DETAILS);
        let defs = self
            .directory("custom-fields", None)
            .await?
            .ok_or("Проверьте поля")?;
        let mut fields = Vec::new();
        for mut f in defs
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["entity_type"] == kind.names().1)
            .cloned()
        {
            f["value"] = item["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|v| v["id"] == f["id"])
                .map_or_else(|| json!(""), |v| v["value"].clone());
            fields.push(f);
        }
        item["custom_fields"] = Value::Array(fields);
        item["attachments"] = self.files(kind, id).await?;
        let (events, n) = self.history_entries(kind, id, i64::MAX, 100).await?;
        if kind == Kind::Deal {
            let since:Option<String>=query_scalar("SELECT to_jsonb(created_at)::text FROM activity WHERE deal_id=$1 AND event LIKE 'Этап изменён:%' ORDER BY id DESC LIMIT 1").bind(id).fetch_optional(&mut *self.tx).await?;
            item["stage_since"] = match since {
                Some(s) => serde_json::from_str(&s)?,
                None => item["created_at"].clone(),
            };
        }
        item["activity"] = json!(events);
        item["activity_total"] = json!(n);
        let args =
            std::collections::HashMap::from([(format!("{}_id", kind.names().1), id.to_string())]);
        item["tasks"] = json!(self.task_page(0, 200, &args).await?.0);
        item["company_name"] = Value::Null;
        item["contact_name"] = Value::Null;
        if kind == Kind::Contact
            && let Some(company) = item["company_id"].as_i64()
            && let Some(co) = self
                .sales_rows(Kind::Company, 0, 1, Some(company))
                .await?
                .pop()
        {
            item["company_name"] = co["name"].clone();
        }
        if kind != Kind::Deal {
            let mut entries = Vec::new();
            if notes {
                let rows:Vec<String>=query_scalar("SELECT (to_jsonb(n)||jsonb_build_object('author',u.name))::text FROM entity_notes n LEFT JOIN users u ON u.id=n.user_id WHERE n.entity_type=$1 AND n.entity_id=$2 ORDER BY n.id DESC LIMIT 200").bind(kind.names().1).bind(id).fetch_all(&mut *self.tx).await?;
                for raw in rows {
                    let mut row: Value = serde_json::from_str(&raw)?;
                    if !details {
                        row["body"] = json!(crm_core::sql::mask(
                            row["body"].as_str().unwrap_or_default()
                        ));
                    }
                    entries.push(row);
                }
            }
            item["timeline_notes"] = json!(entries);
            item["notes"] = Value::Array(entries);
            let owners = self.people().await?;
            let u = self.user().ok_or("Нет прав")?;
            let pipelines = u.pipeline_ids.clone();
            let base = can(u, SECTION_BASE);
            let actor = u.id;
            let guest = u.role_kind == "guest";
            let deals:String=query_scalar("SELECT coalesce(jsonb_agg(x ORDER BY x.id DESC),'[]')::text FROM (
                SELECT d.id,d.name,d.price,d.stage_id,s.pipeline_id,s.name stage_name,s.kind stage_kind
                FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.deleted_at IS NULL
                AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
                AND CASE WHEN $3 THEN d.company_id=$4 ELSE d.contact_id=$4 OR EXISTS(SELECT FROM deal_contacts dc WHERE dc.deal_id=d.id AND dc.contact_id=$4) END
                ORDER BY d.id DESC LIMIT 200) x").bind(&owners).bind(&pipelines).bind(kind==Kind::Company).bind(id).fetch_one(&mut *self.tx).await?;
            item["deals"] = serde_json::from_str(&deals)?;
            if kind == Kind::Company {
                let clients:String=query_scalar("SELECT coalesce(jsonb_agg(x ORDER BY x.id DESC),'[]')::text FROM (
                    SELECT c.id,c.name,c.position FROM contacts c WHERE c.company_id=$1 AND c.deleted_at IS NULL
                    AND ($2 OR (NOT $3 AND c.owner_id=$4) OR EXISTS(SELECT FROM deals d JOIN stages s ON s.id=d.stage_id
                    WHERE d.deleted_at IS NULL AND ($5::bigint[] IS NULL OR d.owner_id=ANY($5)) AND ($6::bigint[] IS NULL OR s.pipeline_id=ANY($6))
                    AND (d.contact_id=c.id OR EXISTS(SELECT FROM deal_contacts dc WHERE dc.contact_id=c.id AND dc.deal_id=d.id))))
                    ORDER BY c.id DESC LIMIT 200) x").bind(id).bind(base).bind(guest).bind(actor).bind(owners).bind(pipelines).fetch_one(&mut *self.tx).await?;
                item["contacts"] = serde_json::from_str(&clients)?;
            }
            if !details {
                for key in ["deals", "contacts"] {
                    if let Some(rows) = item.get_mut(key).and_then(Value::as_array_mut) {
                        for row in rows {
                            for col in ["name", "position"] {
                                if let Some(value) = row[col].as_str() {
                                    row[col] = json!(crm_core::sql::mask(value));
                                }
                            }
                        }
                    }
                }
            }

            return Ok(Some(item));
        }
        let stage:String=query_scalar("SELECT jsonb_build_object('pipeline_id',s.pipeline_id,'stage_name',s.name,'stage_color',s.color,'kind',s.kind,'pipeline_name',p.name)::text FROM stages s JOIN pipelines p ON p.id=s.pipeline_id WHERE s.id=$1")
            .bind(item["stage_id"].as_i64()).fetch_one(&mut *self.tx).await?;
        let extra: serde_json::Map<String, Value> = serde_json::from_str(&stage)?;
        item.as_object_mut().ok_or("Карточка")?.extend(extra);
        let mut contacts = Vec::new();
        if let Some(ids) = item["contact_ids"].as_array() {
            for c in ids.iter().filter_map(Value::as_i64) {
                if let Some(row) = self.sales_card(Kind::Contact, c).await? {
                    contacts.push(row)
                }
            }
        }
        if let Some(main) = contacts.iter().find(|c| c["id"] == item["contact_id"]) {
            item["contact_name"] = main["name"].clone();
            item["contact_phone"] = main["phone"].clone();
            item["contact_email"] = main["email"].clone();
        }
        if let Some(company) = item["company_id"].as_i64()
            && let Some(co) = self
                .sales_rows(Kind::Company, 0, 1, Some(company))
                .await?
                .pop()
        {
            item["company_name"] = co["name"].clone();
            item["company_phone"] = co["phone"].clone();
            item["company_email"] = co["email"].clone();
        }
        item["contacts"] = json!(contacts);
        let summary:String=query_scalar("SELECT jsonb_build_object('next_task_at',min(crm67_due(due_at)),'open_tasks_count',count(*),'overdue_tasks_count',count(*) FILTER(WHERE crm67_due(due_at)<now()))::text FROM tasks WHERE deal_id=$1 AND completed_at IS NULL AND deleted_at IS NULL AND ($2 OR owner_id=$3)").bind(id).bind(notes).bind(self.user().ok_or("Нет прав")?.id).fetch_one(&mut *self.tx).await?;
        item.as_object_mut()
            .ok_or("Карточка")?
            .extend(serde_json::from_str::<serde_json::Map<String, Value>>(
                &summary,
            )?);
        let (messages, before) = self
            .message_rows(id, i64::MAX, 50, None, &item["attachments"])
            .await?;
        item["communications"] = json!(messages);
        item["communications_before"] = json!(before);
        let mut entries = Vec::new();
        if notes {
            let raw:Vec<String>=query_scalar("SELECT to_jsonb(x)::text FROM (SELECT n.id,n.attachments_json,n.body,n.pinned,n.created_at,n.user_id,u.name AS author FROM notes n LEFT JOIN users u ON u.id=n.user_id WHERE n.deal_id=$1 ORDER BY n.pinned DESC,n.id DESC LIMIT 200) x ORDER BY x.pinned DESC,x.id DESC").bind(id).fetch_all(&mut *self.tx).await?;
            for s in raw {
                let mut row: Value = serde_json::from_str(&s)?;
                if !details {
                    row["body"] = json!(crm_core::sql::mask(
                        row["body"].as_str().unwrap_or_default()
                    ))
                }
                files::expand(&mut row, &item["attachments"]);
                entries.push(row);
            }
        }
        item["notes"] = json!(entries);
        Ok(Some(item))
    }
}
