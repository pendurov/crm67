// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
const BAD: &str = "Проверьте получателя сообщения";
const OFF: &str = "Отправка через подключение недоступна";

impl Accounts {
    pub async fn outbound(
        &self,
        h: &HeaderMap,
        deal: Option<i64>,
        target: &str,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if std::env::var("CRM67_WEBHOOKS").as_deref() != Ok("1") {
            return Err(OFF.into());
        }
        let call = deal.is_some() && target == "call";
        let route = if deal.is_none() {
            Declaration::need(&[SECTION_INBOX, DEALS_EDIT, SEE_NOTES])
        } else {
            Declaration::need(&[DEALS_EDIT])
        }
        .with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        let user = r.user().ok_or("Нет прав")?;
        let actor = user.id;
        let manager = json!({"id":actor,"name":user.name,"email":user.email});
        let details = can(user, SEE_CONTACT_DETAILS);
        if !call && !can(user, SEE_NOTES) {
            return Err("Нет прав".into());
        }
        let mut lead = None;
        let mut chat = None;
        let mut channel = b["channel"].as_str().unwrap_or_default().to_string();
        let mut peer = b["to"].as_str().unwrap_or_default().trim().to_owned();
        let mut contact = b["contact_id"].as_i64();
        let mut link = None;
        let mut reply = None;
        let mut reply_ext = None;
        let ids = r
            .attachment_ids(
                deal.filter(|_| !call).map(|d| (Kind::Deal, d)),
                &b["attachment_ids"],
            )
            .await?;
        if let Some(deal) = deal {
            r.require_visible(Kind::Deal, deal).await?;
            if !call && channel == "email" {
                let result = r.send_letter(deal, b, &ids, &manager, details).await?;
                r.tx.commit().await?;
                return Ok(result);
            }
            if !details && !peer.is_empty() {
                return Err("Нет прав".into());
            }
            if !call && let Some(id) = b["reply_to_id"].as_i64() {
                let (to,k,ext):(String,i64,Option<String>)=query_as("SELECT peer,integration_id,external_id FROM deal_communications WHERE deal_id=$1 AND id=$2 AND kind='message' AND source='integration' AND channel=$3 AND peer<>'' AND integration_id IS NOT NULL")
                    .bind(deal).bind(id).bind(&channel).fetch_optional(&mut *r.tx).await?.ok_or(BAD)?;
                if !peer.is_empty() && peer != to {
                    return Err(BAD.into());
                }
                peer = to;
                link = Some(k);
                reply = Some(id);
                reply_ext = ext;
            }
            if peer.is_empty() || contact.is_some() {
                let (cid,number):(i64,String)=query_as("SELECT c.id,coalesce(nullif(c.phone,''),c.work_phone) FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id AND c.deleted_at IS NULL JOIN deals d ON d.id=dc.deal_id WHERE dc.deal_id=$1 AND ($2::bigint IS NULL OR dc.contact_id=$2) ORDER BY (c.id=d.contact_id) DESC,c.id LIMIT 1")
                    .bind(deal).bind(contact).fetch_optional(&mut *r.tx).await?.ok_or(BAD)?;
                contact = Some(cid);
                if peer.is_empty() {
                    peer = number
                }
            }
        } else {
            lead = b["lead_id"].as_i64();
            chat = b["chat_id"].as_i64();
            let (area, id) = match (lead, chat) {
                (Some(n), None) => ("inbox", n),
                (None, Some(n)) => ("chats", n),
                _ => return Err(BAD.into()),
            };
            let col = r.dialog_scope(area, id).await?;
            let item:(String,String,i64,Option<i64>)=query_as(&format!("SELECT channel,peer,integration_id,contact_id FROM deal_communications WHERE {col}=$1 AND id=$2 AND conv_key=$3 AND kind='message' AND integration_id IS NOT NULL AND peer<>'' AND channel IS NOT NULL"))
                .bind(id).bind(b["message_id"].as_i64().ok_or(BAD)?).bind(target).fetch_optional(&mut *r.tx).await?.ok_or(BAD)?;
            (channel, peer, link, contact) = (item.0, item.1, Some(item.2), item.3);
        }
        let (link, hook) = r.sender_link(link, &channel, actor, call).await?;
        if !call && let Some(cid)=contact && b["to"].is_null() && reply.is_none() && deal.is_some() &&
            let Some(mapped)=query_scalar::<_,String>("SELECT peer FROM channel_peers WHERE integration_id=$1 AND channel=$2 AND contact_id=$3 ORDER BY peer LIMIT 1").bind(link).bind(&channel).bind(cid).fetch_optional(&mut *r.tx).await?{peer=mapped}
        if peer.is_empty() || peer.encode_utf16().count() > 255 {
            return Err(BAD.into());
        }
        let result = if call {
            let request = auth::url_token()?;
            let (at,expires):(String,String)=query_as("SELECT to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'),to_char((now()+interval '60 seconds') AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')").fetch_one(&mut *r.tx).await?;
            r.enqueue(hook,"call.requested",json!({"request_id":request,"manager":manager,"to":peer,"contact_id":contact,"deal_id":deal,"requested_at":at,"expires_at":expires})).await?;
            json!({"request_id":request})
        } else {
            let text = b["text"]
                .as_str()
                .or_else(|| b["text"].is_null().then_some(""))
                .map(str::trim)
                .filter(|s| {
                    (!s.is_empty() || ids != json!([])) && s.encode_utf16().count() <= 10000
                })
                .ok_or("Проверьте текст")?;
            if query_scalar::<_, bool>(
                "SELECT hosted_id IS NOT NULL FROM integration_links WHERE id=$1",
            )
            .bind(link)
            .fetch_one(&mut *r.tx)
            .await?
            {
                if text.len() > 16384 || (channel == "avito" && ids != json!([])) {
                    return Err("Проверьте размер сообщения и вложения канала".into());
                }
                if let Some(d)=deal && !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM deal_communications WHERE deal_id=$1 AND integration_id=$2 AND channel=$3 AND peer=$4 AND external_id IS NOT NULL)").bind(d).bind(link).bind(&channel).bind(&peer).fetch_one(&mut *r.tx).await?{
                  return Err("Проверьте диалог клиента в Helpteo".into())
               }
            }
            r.reserve_message(link).await?;
            let thread = r.conversation_key(link, &channel, &peer).await?;
            let raw:String=query_scalar("INSERT INTO deal_communications AS c (deal_id,inbox_lead_id,chat_id,user_id,kind,direction,body,source,integration_id,channel,peer,conv_key,contact_id,status,reply_to_id,seen_at,attachments_json)
                VALUES($1,$2,$3,$4,'message','outgoing',$5,'integration',$6,$7,$8,$9,$10,'pending',$11,$12,$13::jsonb)
                RETURNING (to_jsonb(c)-ARRAY['conv_key','peer','meta_json','thread_key','external_files_json','external_id','attachments_json','recording_url']||jsonb_build_object('thread',conv_key,'attachments','[]'::jsonb))::text")
                .bind(deal).bind(lead).bind(chat).bind(actor).bind(text).bind(link).bind(&channel).bind(&peer).bind(&thread).bind(contact).bind(reply).bind(crm_core::sales_values::now_iso()).bind(ids.to_string()).fetch_one(&mut *r.tx).await?;
            let mut result: Value = serde_json::from_str(&raw)?;
            result["author"] = manager["name"].clone();
            if details {
                result["peer"] = json!(peer)
            }
            let links = r.signed_files(deal, &mut result, &ids).await?;
            r.enqueue(hook,"message.send",json!({"id":result["id"],"channel":channel,"to":peer,"text":text,"manager":manager,"deal_id":deal,"reply_to":reply_ext,"attachments":links})).await?;
            query("UPDATE deal_communications SET seen_at=$1 WHERE conv_key=$2 AND direction='incoming' AND seen_at IS NULL AND (deal_id=$3 OR inbox_lead_id=$4 OR chat_id=$5)")
                .bind(crm_core::sales_values::now_iso()).bind(thread).bind(deal).bind(lead).bind(chat).execute(&mut *r.tx).await?;
            result
        };
        r.tx.commit().await?;
        Ok(result)
    }
}
impl Request {
    pub(super) async fn enqueue(&mut self, hook: i64, event: &str, payload: Value) -> Result<i64> {
        Ok(query_scalar("WITH ev AS (INSERT INTO webhook_events(event_type,payload_json) VALUES($1,$2::jsonb) RETURNING id)
            INSERT INTO webhook_deliveries(endpoint_id,event_id,crm67_managed) SELECT $3,id,true FROM ev RETURNING event_id")
            .bind(event).bind(payload.to_string()).bind(hook).fetch_one(&mut *self.tx).await?)
    }
    pub(super) async fn reserve_message(&mut self, link: i64) -> Result<()> {
        query("INSERT INTO messenger_daily(integration_id,day,sent) VALUES($1,to_char(now() AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD'),1)
            ON CONFLICT(integration_id,day) DO UPDATE SET sent=messenger_daily.sent+1 WHERE NOT EXISTS(SELECT FROM integration_links WHERE id=$1 AND daily_limit<=messenger_daily.sent) RETURNING sent").bind(link).fetch_optional(&mut *self.tx).await?.ok_or("Слишком много отправок")?;
        Ok(())
    }
}

impl Request {
    pub(super) async fn sender_link(
        &mut self,
        link: Option<i64>,
        channel: &str,
        actor: i64,
        call: bool,
    ) -> Result<(i64, i64)> {
        Ok(query_as("SELECT l.id,w.id FROM integration_links l JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id
            WHERE l.active=1 AND w.active=1 AND l.kind=$1 AND ($2::bigint IS NULL OR l.id=$2)
            AND w.events_json ? $3 AND ($1='telephony' OR EXISTS(SELECT FROM jsonb_array_elements(l.channels_json) t WHERE (t->>'code'=$4 OR t=to_jsonb($4::text)) AND coalesce(t->>'status','online')='online'))
            AND (NOT EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id) OR EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id AND user_id=$5))
            ORDER BY l.id LIMIT 1 FOR SHARE OF l,w")
            .bind(if call{"telephony"}else{"messaging"}).bind(link).bind(if call{"call.requested"}else{"message.send"}).bind(channel).bind(actor).fetch_optional(&mut *self.tx).await?.ok_or(OFF)?)
    }
}

impl Accounts {
    pub async fn retry_message(&self, h: &HeaderMap, deal: i64, id: i64) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if std::env::var("CRM67_WEBHOOKS").as_deref() != Ok("1") {
            return Err(OFF.into());
        }
        let route = Declaration::need(&[DEALS_EDIT, SEE_NOTES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        r.require_visible(Kind::Deal, deal).await?;
        let user = r.user().ok_or("Нет прав")?;
        let actor = user.id;
        let manager = json!({"id":actor,"name":user.name,"email":user.email});
        let raw:String=query_scalar("SELECT jsonb_build_object('link',c.integration_id,'channel',c.channel,'to',c.peer,'text',c.body,
          'reply_to',orig.external_id,'status',c.status,'files',c.attachments_json)::text
          FROM deal_communications c LEFT JOIN deal_communications orig ON orig.id=c.reply_to_id AND orig.integration_id=c.integration_id
          WHERE c.id=$1 AND c.deal_id=$2 AND c.kind IN ('message','email') AND c.direction='outgoing' AND c.source='integration' AND c.peer<>'' FOR UPDATE OF c")
          .bind(id).bind(deal).fetch_optional(&mut *r.tx).await?.ok_or("Сообщение не найдено")?;
        let item: Value = serde_json::from_str(&raw)?;
        if item["status"] != "failed" {
            return Err("Повторить можно только неотправленное сообщение".into());
        }
        let ids = r
            .attachment_ids(Some((Kind::Deal, deal)), &item["files"])
            .await?;
        let link = item["link"].as_i64().ok_or(OFF)?;
        let channel = item["channel"].as_str().ok_or(OFF)?;
        if channel == "email" {
            let details = can(r.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS);
            let (_, hook, own) = r.mailbox(actor, Some(link)).await?;
            query("UPDATE deal_communications SET status='pending',error_text=NULL WHERE id=$1 AND meta_json->'from'->>'address'=$2 RETURNING id").bind(id).bind(own).fetch_optional(&mut *r.tx).await?.ok_or(OFF)?;
            let result = r.queue_letter(id, hook, &manager, &ids, details).await?;
            r.tx.commit().await?;
            return Ok(result);
        }
        let (_, hook) = r.sender_link(Some(link), channel, actor, false).await?;
        r.reserve_message(link).await?;
        let raw:String=query_scalar("UPDATE deal_communications AS c SET status='pending',error_text=NULL WHERE id=$1
          RETURNING (to_jsonb(c)-ARRAY['conv_key','peer','meta_json','thread_key','external_files_json','external_id','attachments_json','recording_url']||jsonb_build_object('thread',conv_key,'attachments','[]'::jsonb))::text")
          .bind(id).fetch_one(&mut *r.tx).await?;
        let mut result = serde_json::from_str(&raw)?;
        let links = r.signed_files(Some(deal), &mut result, &ids).await?;
        r.enqueue(hook,"message.send",json!({"id":id,"channel":channel,"to":item["to"],"text":item["text"],"manager":manager,"deal_id":deal,"reply_to":item["reply_to"],"attachments":links})).await?;
        r.tx.commit().await?;
        Ok(result)
    }
}
