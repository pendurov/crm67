// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    pub async fn mailing_contact(
        &self,
        h: &HeaderMap,
        deal: i64,
        key: &str,
        update: Option<&Value>,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if key.len() != 22
            || !key
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
        {
            return Err("Проверьте разговор".into());
        }
        let route = Declaration::need(&[DEALS_EDIT, SEE_NOTES]).with_handler(());
        let method = if update.is_some() {
            Method::PUT
        } else {
            Method::GET
        };
        let mut r = self
            .request(h, &method, "/api/deals", "local", &route)
            .await?;
        let details = can(r.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS);
        r.require_visible(Kind::Deal, deal).await?;
        let found:Option<(i64,String,bool)>=query_as("SELECT c.id,c.name,o.contact_id IS NOT NULL
          FROM comms_chats t JOIN deals d ON d.id=t.place
          JOIN deal_communications last ON last.id=t.last_id
          LEFT JOIN LATERAL (SELECT i.contact_id FROM deal_communications i WHERE i.deal_id=t.place AND i.conv_key=t.conv_key
             AND i.integration_id=t.integration_id AND i.channel=t.channel AND i.kind='message' AND i.source='integration'
             AND i.direction='incoming' AND i.peer<>'' ORDER BY i.id DESC LIMIT 1) m ON true
          JOIN contacts c ON c.id=coalesce(m.contact_id,last.contact_id,d.contact_id) AND c.deleted_at IS NULL
          LEFT JOIN mailing_optouts o ON o.contact_id=c.id WHERE t.place=$1 AND t.conv_key=$2 AND d.deleted_at IS NULL")
          .bind(deal).bind(key).fetch_optional(&mut *r.tx).await?;
        let Some((id, name, mut blocked)) = found else {
            return Ok(json!({"available":false}));
        };
        if r.sales_rows(Kind::Contact, 0, 1, Some(id))
            .await?
            .is_empty()
        {
            return Ok(json!({"available":false}));
        }
        if let Some(b) = update {
            blocked = b["blocked"]
                .as_bool()
                .filter(|_| b["contact_id"] == id)
                .ok_or("Контакт переписки изменился")?;
            query(if blocked {
                "INSERT INTO mailing_optouts(contact_id) VALUES($1) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM mailing_optouts WHERE contact_id=$1"
            })
            .bind(id)
            .execute(&mut *r.tx)
            .await?;
            r.tx.commit().await?;
        }
        Ok(
            json!({"available":true,"contact_id":id,"contact_name":if details{name}else{crm_core::sql::mask(&name)},"blocked":blocked}),
        )
    }
}

const STATE: &str = "Проверьте состояние рассылки";
const BAD: &str = "Проверьте отбор, текст, часы и паузу рассылки";
const MISSING: &str = "Рассылка не найдена";
const OFF: &str = "Аккаунт недоступен";
const RIGHTS: &[Right] = &[SETTINGS_INTEGRATIONS, DEALS_EDIT, SEE_NOTES];
fn enabled() -> bool {
    ["CRM67_MAILINGS", "CRM67_WEBHOOKS"]
        .iter()
        .all(|key| std::env::var(key).as_deref() == Ok("1"))
}

impl Request {
    async fn mailing_audience(&mut self, row: &Value) -> Result<Vec<Value>> {
        let people = self.people().await?;
        let pipes = self.user().ok_or("Нет прав")?.pipeline_ids.clone();
        let filters = row["filters"].as_str().ok_or(BAD)?;
        let mut before = i64::MAX;
        let mut result = Vec::new();
        let mut chats = std::collections::HashSet::new();
        let mut contacts = std::collections::HashSet::new();
        loop {
            let rows:Vec<(i64,String,i64,Option<i64>)>=query_as("SELECT deal_id,conv_key,last_id,contact_id
             FROM crm67_mailing_dialogs, (SELECT $5::jsonb f) filter
             WHERE integration_id=$1 AND channel=$2 AND last_id<$6
             AND ($3::bigint[] IS NULL OR owner_id=ANY($3)) AND ($4::bigint[] IS NULL OR pipeline_id=ANY($4))
             AND (NOT f?'owner_id' OR owner_id=(f->>'owner_id')::numeric)
             AND (NOT f?'pipeline_id' OR pipeline_id=(f->>'pipeline_id')::numeric)
             AND (NOT f?'stage_id' OR stage_id=(f->>'stage_id')::numeric)
             AND (NOT f?'tag' OR EXISTS(SELECT FROM unnest(string_to_array(tags,',')) t WHERE crm67_lower(trim(t))=crm67_lower(trim(f->>'tag'))))
             AND (NOT f?'min_days' OR crm67_due(created_at)<=now()-(f->>'min_days')::numeric*interval '1 day')
             AND (NOT f?'max_days' OR crm67_due(created_at)>=now()-(f->>'max_days')::numeric*interval '1 day')
             ORDER BY last_id DESC LIMIT 2000").bind(row["integration_id"].as_i64()).bind(row["channel"].as_str())
             .bind(&people).bind(&pipes).bind(filters).bind(before).fetch_all(&mut *self.tx).await?;
            let done = rows.len() < 2000;
            for (deal, key, last, cid) in rows {
                before = last;
                if chats.contains(&key) || cid.is_some_and(|id| contacts.contains(&id)) {
                    continue;
                }
                result.push(json!({"deal_id":deal,"contact_id":cid,"conv_key":key}));
                chats.insert(key);
                contacts.extend(cid);
                if result.len() == 2000 {
                    return Ok(result);
                }
            }
            if done {
                return Ok(result);
            }
        }
    }
    async fn describe_recipients(&mut self, rows: &[Value]) -> Result<Vec<Value>> {
        let mut out = vec![];
        for row in rows {
            let mut item = json!({"deal_id":null,"deal_name":null,"contact_name":null});
            if let Some(id) = row["deal_id"].as_i64()
                && let Some(d) = self.sales_rows(Kind::Deal, 0, 1, Some(id)).await?.pop()
            {
                item["deal_id"] = json!(id);
                item["deal_name"] = d["name"].clone();
                if let Some(cid) = row["contact_id"].as_i64()
                    && let Some(c) = self.sales_rows(Kind::Contact, 0, 1, Some(cid)).await?.pop()
                {
                    item["contact_name"] = c["name"].clone();
                }
            }
            if !row["status"].is_null() {
                item["status"] = row["status"].clone()
            }
            out.push(item)
        }
        Ok(out)
    }

    pub async fn mailing_list(
        &mut self,
        id: Option<i64>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<Value>, i64)> {
        let u = self.user().ok_or("Нет прав")?;
        if self.personal_key() || !RIGHTS.iter().all(|r| can(u, *r)) {
            return Err("Нет прав".into());
        }
        let actor = u.id;
        let total:i64=query_scalar("SELECT coalesce(sum(CASE WHEN $2::bigint IS NULL THEN 1 ELSE total END),0)::bigint FROM mailings WHERE creator_id=$1 AND ($2 IS NULL OR id=$2)")
            .bind(actor).bind(id).fetch_one(&mut *self.tx).await?;
        let raw: Vec<String> = if let Some(id) = id {
            if !query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM mailings WHERE id=$1 AND creator_id=$2)",
            )
            .bind(id)
            .bind(actor)
            .fetch_one(&mut *self.tx)
            .await?
            {
                return Err(MISSING.into());
            }
            query_scalar("SELECT jsonb_build_object('deal_id',deal_id,'contact_id',contact_id,'status',status)::text FROM mailing_recipients WHERE mailing_id=$1 ORDER BY seq OFFSET $2 LIMIT $3")
             .bind(id).bind(offset).bind(limit).fetch_all(&mut *self.tx).await?
        } else {
            query_scalar("SELECT to_jsonb(m)::text FROM mailings m WHERE creator_id=$1 ORDER BY id DESC OFFSET $2 LIMIT $3")
             .bind(actor).bind(offset).bind(limit).fetch_all(&mut *self.tx).await?
        };
        let items = raw
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<serde_json::Result<Vec<Value>>>()?;
        Ok((
            if id.is_some() {
                self.describe_recipients(&items).await?
            } else {
                items
            },
            total,
        ))
    }
    pub async fn mailing_accounts(&mut self) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        if self.personal_key() || !RIGHTS.iter().all(|r| can(u, *r)) {
            return Err("Нет прав".into());
        }
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg((CASE WHEN jsonb_typeof(ch)='string' THEN jsonb_build_object('code',ch,'title',ch) ELSE ch END)
            || jsonb_build_object('integration_id',l.id,'name',l.name,'daily_limit',l.daily_limit) ORDER BY l.id),'[]')::text
            FROM integration_links l JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id CROSS JOIN LATERAL jsonb_array_elements(l.channels_json) ch
            WHERE l.kind='messaging' AND l.active=1 AND w.active=1 AND w.events_json?'message.send'
            AND (NOT EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id) OR EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id AND user_id=$1))")
            .bind(u.id).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}

impl Accounts {
    pub async fn change_mailing(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        action: &str,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(RIGHTS).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/mailings", "local", &route)
            .await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let mut row = if let Some(id) = id {
            let raw: String = query_scalar(
                "SELECT to_jsonb(m)::text FROM mailings m WHERE id=$1 AND creator_id=$2 FOR UPDATE",
            )
            .bind(id)
            .bind(actor)
            .fetch_optional(&mut *r.tx)
            .await?
            .ok_or(MISSING)?;
            serde_json::from_str(&raw)?
        } else {
            Value::Null
        };
        if action == "save" {
            if id.is_some() && row["state"] != "draft" {
                return Err(STATE.into());
            }
            let d = crm_core::mailing::draft(b).ok_or(BAD)?;
            let channel = d.channel.as_str().ok_or(BAD)?;
            r.sender_link(Some(d.integration_id), channel, actor, false)
                .await?;
            let sql = if id.is_some() {
                "UPDATE mailings m SET integration_id=$1,channel=$2,name=$3,text=$4,filters=$5,pause_sec=$6,start_time=$7,end_time=$8 WHERE id=$9 RETURNING to_jsonb(m)::text"
            } else {
                "INSERT INTO mailings AS m(integration_id,channel,name,text,filters,pause_sec,start_time,end_time,creator_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING to_jsonb(m)::text"
            };
            let raw: String = query_scalar(sql)
                .bind(d.integration_id)
                .bind(channel)
                .bind(d.name)
                .bind(d.text)
                .bind(d.filters)
                .bind(d.pause_sec)
                .bind(d.start_time.as_str())
                .bind(d.end_time.as_str())
                .bind(id.unwrap_or(actor))
                .fetch_one(&mut *r.tx)
                .await?;
            row = serde_json::from_str(&raw)?;
        }
        let id = row["id"].as_i64().ok_or(MISSING)?;
        let state = row["state"].as_str().ok_or(STATE)?;
        let result = match (action, state) {
            ("save" | "preview", "draft") => {
                let rows = r.mailing_audience(&row).await?;
                let items = r.describe_recipients(&rows[..rows.len().min(20)]).await?;
                json!({"mailing":row,"count":rows.len(),"items":items})
            }
            ("start", "draft")
            | ("resume", "paused")
            | ("stop", "draft" | "running" | "paused")
            | ("pause", "running") => {
                let next = match action {
                    "stop" => "stopped",
                    "pause" => "paused",
                    _ => "running",
                };
                if next == "running" {
                    if !enabled() {
                        return Err(OFF.into());
                    }
                    let link = row["integration_id"].as_i64().ok_or(OFF)?;
                    let channel = row["channel"].as_str().ok_or(OFF)?;
                    r.sender_link(Some(link), channel, actor, false).await?;
                    if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM mailings WHERE integration_id=$1 AND channel=$2 AND state='running')").bind(link).bind(channel).fetch_one(&mut *r.tx).await?{return Err(STATE.into())}
                    if state == "draft" {
                        let rows = r.mailing_audience(&row).await?;
                        if rows.is_empty() {
                            return Err("Нет получателей".into());
                        }
                        query("INSERT INTO mailing_recipients(mailing_id,seq,deal_id,conv_key,contact_id)
                            SELECT $1,n,(e->>'deal_id')::bigint,e->>'conv_key',(e->>'contact_id')::bigint FROM jsonb_array_elements($2::jsonb) WITH ORDINALITY a(e,n)")
                          .bind(id).bind(json!(rows).to_string()).execute(&mut *r.tx).await?;
                    }
                    query("INSERT INTO crm67_mailing_runs VALUES($1) ON CONFLICT DO NOTHING")
                        .bind(id)
                        .execute(&mut *r.tx)
                        .await?;
                }
                let raw:String=query_scalar("UPDATE mailings m SET state=$2,reason=NULL,streak=CASE WHEN streak>=5 THEN 0 ELSE streak END,total=(SELECT count(*) FROM mailing_recipients WHERE mailing_id=$1) WHERE id=$1 RETURNING to_jsonb(m)::text")
                  .bind(id).bind(next).fetch_one(&mut *r.tx).await?;
                serde_json::from_str(&raw)?
            }
            _ => return Err(STATE.into()),
        };
        r.tx.commit().await?;
        Ok(result)
    }
}
