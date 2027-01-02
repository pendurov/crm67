// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub async fn activity_page(
        &mut self,
        kind: Kind,
        id: i64,
        before: i64,
        limit: i64,
    ) -> Result<(Vec<Value>, i64)> {
        self.require_visible(kind, id).await?;
        self.history_entries(kind, id, before, limit).await
    }
    pub(super) async fn history_entries(
        &mut self,
        kind: Kind,
        id: i64,
        before: i64,
        limit: i64,
    ) -> Result<(Vec<Value>, i64)> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_NOTES) {
            return Ok((vec![], 0));
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        let (table, filter) = if kind == Kind::Deal {
            ("activity", "a.deal_id=$1 AND $2::text='deal'")
        } else {
            ("entity_activity", "a.entity_id=$1 AND a.entity_type=$2")
        };
        let (n,raw):(i64,String)=query_as(&format!(
 "SELECT (SELECT count(*) FROM {table} a WHERE {filter}),coalesce(jsonb_agg(to_jsonb(x) ORDER BY id DESC),'[]')::text
 FROM (SELECT a.id,a.event,a.created_at,a.user_id,a.via,u.name author FROM {table} a LEFT JOIN users u ON u.id=a.user_id
 WHERE {filter} AND a.id<$3 ORDER BY a.id DESC LIMIT $4) x")).bind(id).bind(kind.names().1).bind(before).bind(limit.clamp(1,200)).fetch_one(&mut *self.tx).await?;
        let mut rows: Vec<Value> = serde_json::from_str(&raw)?;
        if !details {
            for v in &mut rows {
                v["event"] = json!(crm_core::access::mask_event(
                    v["event"].as_str().unwrap_or_default()
                ));
            }
        }
        Ok((rows, n))
    }

    pub async fn communication_page(
        &mut self,
        id: i64,
        before: i64,
        limit: i64,
        thread: Option<&str>,
    ) -> Result<(Vec<Value>, Option<i64>)> {
        self.require_visible(Kind::Deal, id).await?;
        let files = self.files(Kind::Deal, id).await?;
        self.message_rows(id, before, limit, thread, &files).await
    }
    pub(super) async fn message_rows(
        &mut self,
        id: i64,
        before: i64,
        limit: i64,
        thread: Option<&str>,
        files: &Value,
    ) -> Result<(Vec<Value>, Option<i64>)> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_NOTES) {
            return Ok((vec![], None));
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        let limit = limit.clamp(1, 50);
        if let Some(key) = thread {
            if key.len() != 22
                || !key
                    .bytes()
                    .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
            {
                return Err("Проверьте ключ переписки".into());
            }
            if !details||!query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM deal_communications WHERE deal_id=$1 AND conv_key=$2 AND kind IN ('message','email') AND source='integration' AND integration_id IS NOT NULL AND channel IS NOT NULL AND peer<>'')").bind(id).bind(key).fetch_one(&mut *self.tx).await?{return Err("Запись не найдена".into())}
        }
        let external = details && self.user().is_some_and(|u| can(u, SEE_FILES));
        let raw:Vec<String>=query_scalar(
 "SELECT to_jsonb(x)::text FROM (SELECT c.id,c.deal_id,c.user_id,c.kind,c.direction,c.subject,c.meta_json,c.body,c.created_at,c.attachments_json,c.important,c.source,c.integration_id,c.channel,c.contact_id,c.status,c.error_text,c.duration_sec,c.external_files_json,coalesce(c.recording_url,'')<>'' AS has_recording,c.reply_to_id,c.seen_at,c.conv_key AS thread,c.peer,u.name AS author,l.name AS link_name
 FROM deal_communications c LEFT JOIN users u ON u.id=c.user_id LEFT JOIN integration_links l ON l.id=c.integration_id
 WHERE c.deal_id=$1 AND c.id<$2 AND ($3::text IS NULL OR (c.conv_key=$3 AND c.kind IN ('message','email') AND c.integration_id IS NOT NULL AND c.source='integration'))
 AND ($5 OR c.source='manual') ORDER BY c.id DESC LIMIT $4) x ORDER BY x.id DESC")
 .bind(id).bind(before).bind(thread).bind(limit+1).bind(details).fetch_all(&mut *self.tx).await?;
        let more = raw.len() > limit as usize;
        let mut rows = Vec::new();
        for s in raw.into_iter().take(limit as usize) {
            let mut v: Value = serde_json::from_str(&s)?;
            mail::present(&mut v, details);
            files::external_view(&mut v, external);
            if !details {
                v["has_recording"] = json!(false);
            }
            if !details {
                for k in ["subject", "body"] {
                    v[k] = json!(crm_core::sql::mask(v[k].as_str().unwrap_or_default()))
                }
                v["peer"] = Value::Null;
                v["error_text"] = Value::Null;
                v["thread"] = Value::Null;
            }
            files::expand(&mut v, files);
            rows.push(v);
        }
        let cursor = if more {
            rows.last().and_then(|v| v["id"].as_i64())
        } else {
            None
        };
        Ok((rows, cursor))
    }

    pub async fn conversations(&mut self, id: i64) -> Result<Value> {
        self.require_visible(Kind::Deal, id).await?;
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let visible = details && can(u, SEE_NOTES);
        let raw:String=query_scalar("SELECT jsonb_build_object('id',d.id,'name',d.name,'owner_id',d.owner_id,'owner_name',u.name,'stage_name',s.name,'pipeline_name',p.name)::text FROM deals d JOIN stages s ON s.id=d.stage_id JOIN pipelines p ON p.id=s.pipeline_id LEFT JOIN users u ON u.id=d.owner_id WHERE d.id=$1").bind(id).fetch_one(&mut *self.tx).await?;
        let mut deal: Value = serde_json::from_str(&raw)?;
        if !details {
            deal["name"] = json!(crm_core::sql::mask(
                deal["name"].as_str().unwrap_or_default()
            ))
        }
        let contacts:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(x)),'[]')::text FROM
 (SELECT c.id,c.name,c.phone,c.work_phone,c.email,c.email2,c.email3 FROM deal_contacts l JOIN contacts c ON c.id=l.contact_id JOIN deals d ON d.id=l.deal_id WHERE d.id=$1 AND c.deleted_at IS NULL AND $2 ORDER BY (c.id=d.contact_id) DESC,l.created_at,c.id) x").bind(id).bind(visible).fetch_one(&mut *self.tx).await?;
        let threads:String=query_scalar(
 "WITH threads AS (SELECT conv_key,max(id) last_id,count(*) FILTER(WHERE direction='incoming' AND seen_at IS NULL) unseen,min(created_at) FILTER(WHERE direction='incoming' AND seen_at IS NULL) oldest
 FROM deal_communications WHERE deal_id=$1 AND $2 AND conv_key IS NOT NULL AND kind IN ('message','email') AND source='integration' AND integration_id IS NOT NULL AND channel IS NOT NULL AND peer<>'' GROUP BY conv_key)
 SELECT coalesce(jsonb_agg(jsonb_build_object('thread',t.conv_key,'link_id',c.integration_id,'link_name',l.name,'channel',c.channel,'contact_id',ct.id,'contact_name',coalesce(ct.name,''),'peer',c.peer,'unseen',t.unseen,'oldest_unseen_at',t.oldest,'last_id',c.id,'last_at',c.created_at,'last_direction',c.direction,'last_text',left(c.body,200),'last_files',jsonb_array_length(c.attachments_json)) ORDER BY c.id DESC),'[]')::text
 FROM threads t JOIN deal_communications c ON c.id=t.last_id LEFT JOIN integration_links l ON l.id=c.integration_id LEFT JOIN deal_contacts dc ON dc.contact_id=c.contact_id AND dc.deal_id=c.deal_id LEFT JOIN contacts ct ON ct.id=dc.contact_id AND ct.deleted_at IS NULL")
 .bind(id).bind(visible).fetch_one(&mut *self.tx).await?;
        Ok(
            json!({"deal":deal,"contacts":serde_json::from_str::<Value>(&contacts)?,"conversations":serde_json::from_str::<Value>(&threads)?,"senders":{}}),
        )
    }
}

impl Accounts {
    pub async fn edit_communication(
        &self,
        h: &HeaderMap,
        deal: i64,
        id: i64,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[DEALS_EDIT, SEE_NOTES]).with_handler(());
        let mut r = self
            .request(h, &Method::PATCH, "/api/deals", "local", &route)
            .await?;
        r.require_visible(Kind::Deal, deal).await?;
        let u = r.user().ok_or("Нет прав")?;
        let actor = u.id;
        let details = can(u, SEE_CONTACT_DETAILS);
        let upload = can(u, FILES_UPLOAD);
        let kind:String=query_scalar("SELECT kind FROM deal_communications WHERE deal_id=$1 AND id=$2 AND ($3 OR source='manual') FOR UPDATE")
        .bind(deal).bind(id).bind(details).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
        let important = b
            .get("important")
            .map(|v| v.as_bool().map(i64::from).ok_or("Проверьте отметку"))
            .transpose()?;
        let summary = b.get("body").is_some() || b.get("attachment_ids").is_some();
        if (summary && kind != "call") || (!summary && important.is_none()) {
            return Err("Проверьте запись".into());
        }
        // Avoid replacing a number with its redacted representation.
        if summary && !details {
            return Err("Нет прав".into());
        }
        let body = b
            .get("body")
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| s.encode_utf16().count() <= 10000)
                    .ok_or("Проверьте текст")
            })
            .transpose()?;
        let attachments = if let Some(list) = b.get("attachment_ids") {
            if !list.is_array() {
                return Err("Проверьте вложения".into());
            }
            let ids = r.attachment_ids(Some((Kind::Deal, deal)), list).await?;
            if !upload && ids != json!([]) {
                return Err("Нет прав".into());
            }
            Some(ids.to_string())
        } else {
            None
        };
        query("UPDATE deal_communications SET important=coalesce($3,important),body=coalesce($4,body),attachments_json=coalesce($5::jsonb,attachments_json) WHERE deal_id=$1 AND id=$2")
        .bind(deal).bind(id).bind(important).bind(body).bind(attachments).execute(&mut *r.tx).await?;
        if summary {
            query(
                "INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,'Итог звонка записан')",
            )
            .bind(deal)
            .bind(actor)
            .execute(&mut *r.tx)
            .await?;
        }
        r.tx.commit().await?;
        let mut result = json!({"ok":true});
        if let Some(i) = important {
            result["important"] = json!(i == 1)
        }
        Ok(result)
    }

    pub async fn mark_seen(
        &self,
        h: &HeaderMap,
        area: &str,
        deal: i64,
        key: &str,
        through: i64,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SEE_NOTES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        let column = if area == "deals" {
            r.require_visible(Kind::Deal, deal).await?;
            "deal_id"
        } else {
            r.dialog_scope(area, deal).await?
        };
        if key.len() != 22
            || !key
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
        {
            return Err("Проверьте ключ переписки".into());
        }
        let count:Option<i64>=query_scalar(&format!("WITH messages AS (
          SELECT id FROM deal_communications WHERE {column}=$1 AND conv_key=$2 AND (kind='message' OR ('{column}'='deal_id' AND kind='email'))
            AND source='integration' AND integration_id IS NOT NULL AND id<=$3
        ), marked AS (
          UPDATE deal_communications SET seen_at=$4 WHERE direction='incoming' AND seen_at IS NULL
            AND id IN (SELECT id FROM messages) AND EXISTS(SELECT FROM messages WHERE id=$3) RETURNING id
        ) SELECT (SELECT count(*) FROM marked) WHERE EXISTS(SELECT FROM messages WHERE id=$3)"))
        .bind(deal).bind(key).bind(through).bind(crm_core::sales_values::now_iso()).fetch_optional(&mut *r.tx).await?;
        let seen = count.ok_or("Запись не найдена")?;
        r.tx.commit().await?;
        Ok(json!({"ok":true,"seen":seen}))
    }
}
