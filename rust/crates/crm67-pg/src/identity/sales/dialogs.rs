// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
impl Request {
    pub async fn dialogs(&mut self, q: &filters::Params) -> Result<(Vec<Value>, Option<i64>)> {
        let arg = |k: &str| q.get(k).map_or("", String::as_str);
        let tab = q.get("tab").map_or("all", String::as_str);
        let channel = arg("channel");
        let term = arg("q").trim();
        if !matches!(tab, "mine" | "waiting" | "all")
            || channel.len() > 32
            || !channel
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
            || term.encode_utf16().count() > 120
        {
            return Err("Проверьте фильтр диалогов".into());
        }
        let before = q
            .get("before")
            .map(|s| {
                s.parse::<i64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Проверьте курсор")
            })
            .transpose()?
            .unwrap_or(i64::MAX);
        let limit = arg("limit").parse::<i64>().unwrap_or(50).clamp(1, 50);
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        if !can(u, SEE_NOTES) || (!details && !term.is_empty()) {
            return Ok((vec![], None));
        }
        let mut rows: Vec<String> = query_scalar(include_str!("dialogs.sql"))
            .bind(before)
            .bind(channel)
            .bind(tab)
            .bind(u.pipeline_ids.clone())
            .bind(people)
            .bind(u.id)
            .bind(can(u, SECTION_INBOX))
            .bind(term)
            .bind(limit + 1)
            .fetch_all(&mut *self.tx)
            .await?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let mut out = Vec::new();
        for text in rows {
            let mut v: Value = serde_json::from_str(&text)?;
            if !details {
                for key in [
                    "name",
                    "deal_name",
                    "lead_title",
                    "last_text",
                    "channel_title",
                ] {
                    if let Some(s) = v[key].as_str() {
                        v[key] = json!(crm_core::sql::mask(s))
                    }
                }
            }
            out.push(v)
        }
        let next = out
            .last()
            .filter(|_| more)
            .and_then(|v| v["last_id"].as_i64());
        Ok((out, next))
    }

    pub(super) async fn dialog_scope(&mut self, area: &str, id: i64) -> Result<&'static str> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_NOTES) {
            return Err("Нет прав".into());
        }
        self.visible_dialog(area, id).await
    }
    async fn visible_dialog(&mut self, area: &str, id: i64) -> Result<&'static str> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SECTION_INBOX) {
            return Err("Нет прав".into());
        }
        let (table, col) = match area {
            "chats" => ("chat_rooms", "chat_id"),
            "inbox" => ("inbox_leads", "inbox_lead_id"),
            _ => return Err("Запись не найдена".into()),
        };
        let pipes = u.pipeline_ids.clone();
        let mut sql = format!(
            "SELECT EXISTS(SELECT FROM {table} t JOIN pipelines p ON p.id=t.pipeline_id WHERE t.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR p.id=ANY($2))"
        );
        let owners = if area == "inbox" {
            self.people().await?
        } else {
            None
        };
        if owners.is_some() {
            sql.push_str(" AND (t.status='pending' OR t.resolved_by=ANY($3))");
        }
        sql.push(')');
        let mut check = query_scalar::<_, bool>(&sql).bind(id).bind(pipes);
        if let Some(ids) = owners {
            check = check.bind(ids);
        }
        if !check.fetch_one(&mut *self.tx).await? {
            return Err("Запись не найдена".into());
        }
        Ok(col)
    }
    pub async fn dialog_page(
        &mut self,
        area: &str,
        id: i64,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<Value>, i64)> {
        let col = self.visible_dialog(area, id).await?;
        let details = can(self.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS);
        let total = query_scalar(&format!(
            "SELECT count(*) FROM deal_communications WHERE {col}=$1"
        ))
        .bind(id)
        .fetch_one(&mut *self.tx)
        .await?;
        if !self.user().is_some_and(|u| can(u, SEE_NOTES)) {
            return Ok((Vec::new(), total));
        }
        let external = details && self.user().is_some_and(|u| can(u, SEE_FILES));
        let raw:Vec<String>=query_scalar(&format!("SELECT to_jsonb(x)::text FROM (SELECT c.id,c.deal_id,c.chat_id,c.inbox_lead_id,c.user_id,c.kind,c.direction,c.subject,c.meta_json,c.body,c.created_at,c.important,c.source,c.integration_id,c.channel,c.contact_id,c.status,c.error_text,c.duration_sec,c.external_files_json,coalesce(c.recording_url,'')<>'' AS has_recording,c.reply_to_id,c.seen_at,c.conv_key AS thread,c.peer,u.name AS author,l.name AS link_name,c.peer ~ '^tg@.*[.][gs][0-9]' telegram_group
        FROM deal_communications c LEFT JOIN users u ON u.id=c.user_id LEFT JOIN integration_links l ON l.id=c.integration_id WHERE c.{col}=$1 ORDER BY c.id LIMIT $2 OFFSET $3) x ORDER BY x.id"))
        .bind(id).bind(limit.clamp(1,500)).bind(offset.max(0)).fetch_all(&mut *self.tx).await?;
        let mut out = Vec::new();
        for text in raw {
            let mut v: Value = serde_json::from_str(&text)?;
            v["attachments"] = json!([]);
            mail::present(&mut v, details);
            files::external_view(&mut v, external);
            if !details {
                v["has_recording"] = json!(false);
            }
            if !details {
                v["peer"] = Value::Null;
                v["error_text"] = Value::Null;
                for key in ["body", "subject", "link_name"] {
                    if let Some(s) = v[key].as_str() {
                        v[key] = json!(crm_core::sql::mask(s))
                    }
                }
            }
            out.push(v)
        }
        Ok((out, total))
    }
}

impl Accounts {
    pub async fn chat_lead(&self, h: &HeaderMap, id: i64, key: &str) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SECTION_INBOX, DEALS_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/chats", "local", &route)
            .await?;
        let u = r.user().ok_or("Нет прав")?;
        let lead:i64=query_scalar("INSERT INTO inbox_leads(pipeline_id,title,contact_name,source,peer_key,contact_id,created_by,assigned_to)
            SELECT r.pipeline_id,r.title,r.contact_name,r.source,r.peer_key,r.contact_id,$3,r.assigned_to
            FROM chat_rooms r JOIN pipelines p ON p.id=r.pipeline_id WHERE r.id=$1 AND r.conv_key=$2
            AND p.archived_at IS NULL AND ($4::bigint[] IS NULL OR p.id=ANY($4)) FOR UPDATE OF r RETURNING id")
            .bind(id).bind(key).bind(u.id).bind(u.pipeline_ids.clone()).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
        query("UPDATE deal_communications SET chat_id=NULL,inbox_lead_id=$1 WHERE chat_id=$2")
            .bind(lead)
            .bind(id)
            .execute(&mut *r.tx)
            .await?;
        query("DELETE FROM chat_rooms WHERE id=$1")
            .bind(id)
            .execute(&mut *r.tx)
            .await?;
        r.tx.commit().await?;
        Ok(json!({"id":lead}))
    }
}

impl Request {
    pub async fn visible_events(&mut self, events: &[Value]) -> Result<Vec<Value>> {
        if events.is_empty() {
            return Ok(vec![]);
        }
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_NOTES) {
            return Ok(vec![]);
        }
        let rows: Vec<String> = query_scalar(
            "SELECT (e || jsonb_build_object('deal_id',d.id,'inbox_lead_id',l.id)
            || jsonb_strip_nulls(jsonb_build_object('chat_id',r.id)))::text
            FROM jsonb_array_elements($1::jsonb) WITH ORDINALITY a(e,pos)
            JOIN deal_communications c ON c.id=(e->>'communication_id')::bigint
            LEFT JOIN deals d ON d.id=c.deal_id AND d.deleted_at IS NULL
            LEFT JOIN stages s ON s.id=d.stage_id
            LEFT JOIN inbox_leads l ON l.id=c.inbox_lead_id AND l.status='pending'
            LEFT JOIN chat_rooms r ON r.id=c.chat_id AND r.conv_key=c.conv_key
            JOIN pipelines p ON p.id=coalesce(s.pipeline_id,l.pipeline_id,r.pipeline_id)
            WHERE ($2::bigint[] IS NULL OR p.id=ANY($2))
            AND ((d.id IS NOT NULL AND ($3::bigint[] IS NULL OR d.owner_id=ANY($3)))
              OR ($4 AND p.archived_at IS NULL AND (l.id IS NOT NULL OR r.id IS NOT NULL)))
            ORDER BY pos",
        )
        .bind(serde_json::to_string(events)?)
        .bind(u.pipeline_ids.clone())
        .bind(people)
        .bind(can(u, SECTION_INBOX))
        .fetch_all(&mut *self.tx)
        .await?;
        Ok(rows
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<serde_json::Result<_>>()?)
    }
}

impl Accounts {
    pub async fn link_conversation(
        &self,
        h: &HeaderMap,
        deal: i64,
        thread: &str,
        contact: i64,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route =
            Declaration::need(&[DEALS_EDIT, SEE_NOTES, SEE_CONTACT_DETAILS]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        r.require_visible(Kind::Deal, deal).await?;
        r.require_visible(Kind::Contact, contact).await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let name: String = query_scalar(
            "SELECT c.name FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id
            WHERE dc.deal_id=$1 AND dc.contact_id=$2 AND c.deleted_at IS NULL FOR SHARE OF dc,c",
        )
        .bind(deal)
        .bind(contact)
        .fetch_optional(&mut *r.tx)
        .await?
        .ok_or("Проверьте контакт сделки")?;
        let (last,title):(i64,String)=query_as("SELECT c.id,coalesce((SELECT ch->>'title' FROM jsonb_array_elements(l.channels_json) ch WHERE ch->>'code'=c.channel LIMIT 1),c.channel)
            FROM deal_communications c JOIN integration_links l ON l.id=c.integration_id
            WHERE c.deal_id=$1 AND c.conv_key=$2 AND c.kind='message' AND c.source='integration' AND c.channel IS NOT NULL AND c.peer<>''
            ORDER BY c.id DESC LIMIT 1 FOR UPDATE OF c")
            .bind(deal).bind(thread).fetch_optional(&mut *r.tx).await?.ok_or("Переписка не найдена")?;
        query("INSERT INTO channel_peers(integration_id,channel,peer,contact_id)
            SELECT DISTINCT integration_id,channel,peer,$3::bigint FROM deal_communications
            WHERE deal_id=$1 AND conv_key=$2 AND kind='message' AND source='integration' AND integration_id IS NOT NULL AND channel IS NOT NULL AND peer<>''
            ON CONFLICT(integration_id,channel,peer) DO UPDATE SET contact_id=excluded.contact_id")
            .bind(deal).bind(thread).bind(contact).execute(&mut *r.tx).await?;
        let changed=query("UPDATE deal_communications SET contact_id=$3 WHERE deal_id=$1 AND conv_key=$2 AND integration_id IS NOT NULL")
            .bind(deal).bind(thread).bind(contact).execute(&mut *r.tx).await?.rows_affected();
        query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
            .bind(deal)
            .bind(actor)
            .bind(format!("Переписка {title} привязана к контакту: {name}"))
            .execute(&mut *r.tx)
            .await?;
        query("SELECT pg_notify('crm67_communications',$1)")
            .bind(json!({"what":"status","communication_id":last}).to_string())
            .execute(&mut *r.tx)
            .await?;
        r.tx.commit().await?;
        Ok(json!({"ok":true,"changed":changed}))
    }
}
