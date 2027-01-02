// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::peers;
const BAD: &str = "Проверьте событие подключения";
const MISSING: &str = "Запись не найдена";
fn text<'a>(b: &'a Value, k: &str, max: usize) -> Result<&'a str> {
    let s = match b.get(k) {
        None | Some(Value::Null) => "",
        Some(v) => v.as_str().ok_or(BAD)?.trim(),
    };
    if s.encode_utf16().count() > max {
        return Err(BAD.into());
    }
    Ok(s)
}
fn external(b: &Value) -> Result<String> {
    let id = &b["external_id"];
    let s = if id.is_i64() {
        id.to_string()
    } else {
        text(b, "external_id", 255)?.to_owned()
    };
    if s.is_empty() {
        return Err(BAD.into());
    }
    Ok(s)
}
fn location(v: &Value) -> Value {
    for k in ["deal_id", "inbox_lead_id", "chat_id"] {
        if !v[k].is_null() {
            return json!({"id":v["id"],(k):v[k]});
        }
    }
    Value::Null
}

impl Request {
    pub(super) async fn receive(
        &mut self,
        key: i64,
        path: &[&str],
        b: &Value,
    ) -> Result<(u16, Value)> {
        if self.user().is_some() {
            return Err("Нет прав".into());
        }
        let raw:String=query_scalar("SELECT jsonb_build_object('id',l.id,'name',l.name,'pipe',p.id,'kind',l.kind,'channels',l.channels_json,'task',l.missed_task,'hosted',l.hosted_id,'box',l.mailbox,'personal',l.mail_personal,'assigned',crm67_helpteo_owner(l.helpteo_owner_id,p.id),'owner',l.mail_owner_id,'inbox',l.mail_inbox)::text FROM integration_links l JOIN pipelines p ON p.id=l.pipeline_id WHERE api_key_id=$1 AND l.active=1 AND p.archived_at IS NULL FOR UPDATE OF l")
            .bind(key).fetch_optional(&mut *self.tx).await?.ok_or("Нет прав")?;
        let link: Value = serde_json::from_str(&raw)?;
        let id = link["id"].as_i64().ok_or(BAD)?;
        let pipe = link["pipe"].as_i64().ok_or(BAD)?;
        let call = path == ["calls"];
        if link["kind"] == "mail" {
            if let ["messages", raw] = path {
                if !matches!(b["status"].as_str(), Some("sent" | "failed")) {
                    return Err(BAD.into());
                }
                return self
                    .bridge_status(id, raw.parse().map_err(|_| BAD)?, b)
                    .await;
            }
            if path != ["messages"] || b["channel"] != "email" {
                return Err(BAD.into());
            }
            return self.receive_mail(id, pipe, &link, b).await;
        }
        if link["kind"] != if call { "telephony" } else { "messaging" } {
            return Err("Нет прав".into());
        }
        if let ["messages", raw] = path {
            let mid = raw.parse().map_err(|_| BAD)?;
            return self.bridge_status(id, mid, b).await;
        }
        let channel = text(b, "channel", 32)?;
        if !call {
            let mut channels = link["channels"].as_array().ok_or(BAD)?.clone();
            let item = channels
                .iter_mut()
                .find(|v| v["code"] == channel || v.as_str() == Some(channel))
                .ok_or(BAD)?;
            if path == ["channel-status"] {
                let status = text(b, "status", 12)?;
                if !matches!(status, "online" | "offline" | "reauth") {
                    return Err(BAD.into());
                }
                if item.is_string() {
                    *item = json!({"code":channel,"title":channel})
                }
                item["status"] = json!(status);
                item["status_at"] = json!(crm_core::sales_values::now_iso());
                query("UPDATE integration_links SET channels_json=$2::jsonb WHERE id=$1")
                    .bind(id)
                    .bind(serde_json::to_string(&channels)?)
                    .execute(&mut *self.tx)
                    .await?;
                return Ok((200, json!({"ok":true,"channel":channel,"status":status})));
            }
        }
        let ext = external(b)?;
        let dir = text(b, "direction", 10)?;
        if !matches!(dir, "incoming" | "outgoing") {
            return Err(BAD.into());
        }
        let peer = text(
            b,
            if !call {
                "peer"
            } else if dir == "incoming" {
                "from"
            } else {
                "to"
            },
            255,
        )?;
        if !link["hosted"].is_null()
            && (!peer.starts_with("ht:")
                || peer.len() <= 3
                || !b["deal_id"].is_null()
                || !b["contact_id"].is_null())
        {
            return Err(BAD.into());
        }
        let body = text(b, if call { "comment" } else { "text" }, 10000)?;
        let files = attachments(b, call, !link["hosted"].is_null())?;
        let recording = match text(b, "recording_url", 4096)? {
            "" => None,
            url if call && crm_core::egress::media_url(url) => Some(url),
            _ => return Err(BAD.into()),
        };
        if peer.is_empty() || (!call && body.is_empty() && files.is_empty()) {
            return Err(BAD.into());
        }
        let creation = text(b, if call { "started_at" } else { "sent_at" }, 64)?;
        let at = if creation.is_empty() {
            None
        } else {
            Some(peers::sql_time(creation).ok_or(BAD)?)
        };
        let kind = if call { "call" } else { "message" };
        let status = match text(b, "status", 16)? {
            "" if !call && dir == "outgoing" => Some("sent"),
            "" => None,
            s @ ("answered" | "missed" | "busy" | "failed") if call => Some(s),
            s @ ("pending" | "sent" | "delivered" | "read" | "failed")
                if !call && dir == "outgoing" =>
            {
                Some(s)
            }
            _ => return Err(BAD.into()),
        };
        let duration = if call && !b["duration_sec"].is_null() {
            Some(b["duration_sec"].as_i64().filter(|v| *v >= 0).ok_or(BAD)?)
        } else {
            None
        };
        if let Some(raw)=query_scalar::<_,String>("SELECT to_jsonb(c)::text FROM deal_communications c WHERE integration_id=$1 AND external_id=$2").bind(id).bind(&ext).fetch_optional(&mut *self.tx).await?{
            let old:Value=serde_json::from_str(&raw)?;
            if old["kind"]!=kind || old["direction"]!=dir || old["peer"]!=peer || (!call && old["channel"]!=channel){return Err(BAD.into())}
            let mid=old["id"].as_i64().ok_or(BAD)?;
            if call{
                query("UPDATE deal_communications SET status=coalesce($2,status),duration_sec=coalesce($3,duration_sec),recording_url=coalesce($4,recording_url) WHERE id=$1").bind(mid).bind(status).bind(duration).bind(recording).execute(&mut *self.tx).await?;
            }else if dir=="outgoing" && !b["status"].is_null(){self.bridge_status(id,mid,b).await?;}
            return Ok((200,location(&old)))
        }
        let channel = (!call).then_some(channel);
        let peer_key = peers::peer_key(id, channel, peer, None);
        let conv = if let Some(ch) = channel {
            Some(self.conversation_key(id, ch, peer).await?)
        } else {
            None
        };
        let mut contact = b["contact_id"].as_i64();
        if contact.is_none() {
            contact=query_scalar("SELECT cp.contact_id FROM channel_peers cp JOIN contacts c ON cp.contact_id=c.id AND c.deleted_at IS NULL WHERE integration_id=$1 AND channel=$2 AND peer=$3").bind(id).bind(channel).bind(peer).fetch_optional(&mut *self.tx).await?;
        }
        if contact.is_none() {
            let ids:Vec<i64>=query_scalar("SELECT DISTINCT k.entity_id FROM entity_keys k JOIN contacts c ON c.id=k.entity_id AND c.deleted_at IS NULL WHERE k.kind='contact' AND k.key=$1 LIMIT 2").bind(&peer_key).fetch_all(&mut *self.tx).await?;
            if ids.len() == 1 {
                contact = Some(ids[0])
            }
        }
        let mut deal = b["deal_id"].as_i64();
        if deal.is_none() {
            deal=query_scalar("SELECT d.id FROM deals d JOIN stages s ON d.stage_id=s.id WHERE d.deleted_at IS NULL AND s.pipeline_id=$1 AND s.kind='active' AND (d.contact_id=$2 OR EXISTS(SELECT FROM deal_contacts WHERE deal_id=d.id AND contact_id=$2) OR EXISTS(SELECT FROM deal_communications WHERE deal_id=d.id AND conv_key=$3)) ORDER BY d.updated_at DESC,d.id DESC LIMIT 1")
                .bind(pipe).bind(contact).bind(&conv).fetch_optional(&mut *self.tx).await?;
        }
        if let Some(n) = deal {
            let primary:Option<i64>=query_scalar("SELECT d.contact_id FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=$1 AND s.pipeline_id=$2 AND d.deleted_at IS NULL").bind(n).bind(pipe).fetch_optional(&mut *self.tx).await?.ok_or(MISSING)?;
            contact = contact.or(primary);
        }
        let mut lead: Option<i64> = None;
        let mut chat: Option<i64> = None;
        if deal.is_none() {
            lead=query_scalar("SELECT id FROM inbox_leads WHERE peer_key=$1 AND status='pending' AND pipeline_id=$2 ORDER BY id DESC LIMIT 1").bind(&peer_key).bind(pipe).fetch_optional(&mut *self.tx).await?;
            if lead.is_none() {
                let name = text(b, "peer_name", 120)?;
                let title = if name.is_empty() { peer } else { name };
                let source = link["name"].as_str().ok_or(BAD)?;
                if channel.is_some_and(|ch| peers::standalone(ch, peer)) {
                    chat=Some(query_scalar("INSERT INTO chat_rooms(conv_key,peer_key,pipeline_id,title,contact_name,source,contact_id,assigned_to) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(conv_key) DO UPDATE SET title=chat_rooms.title RETURNING id")
                    .bind(&conv).bind(&peer_key).bind(pipe).bind(title).bind(name).bind(source).bind(contact).bind(link["assigned"].as_i64()).fetch_one(&mut *self.tx).await?);
                } else {
                    lead=Some(query_scalar("INSERT INTO inbox_leads(pipeline_id,title,contact_name,phone,source,message,peer_key,contact_id,assigned_to) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id")
                        .bind(pipe).bind(title).bind(name).bind(if peer_key.starts_with("phone:"){peer}else{""}).bind(source).bind(body).bind(&peer_key).bind(contact).bind(link["assigned"].as_i64()).fetch_one(&mut *self.tx).await?);
                }
            }
        }
        let seen = if dir == "outgoing" || call || b["history"] == true {
            Some(crm_core::sales_values::now_iso())
        } else {
            None
        };
        let mid:i64=query_scalar("INSERT INTO deal_communications(deal_id,inbox_lead_id,chat_id,kind,direction,body,source,integration_id,external_id,channel,peer,contact_id,status,duration_sec,seen_at,conv_key,recording_url,external_files_json,created_at)
           VALUES($1,$2,$3,$4,$5,$6,'integration',$7,$8,$9,$10,$11,$12,$13,$14,$15,$17,$18::jsonb,coalesce($16,to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'))) RETURNING id")
           .bind(deal).bind(lead).bind(chat).bind(kind).bind(dir).bind(body).bind(id).bind(ext).bind(channel).bind(peer).bind(contact).bind(status).bind(duration).bind(seen).bind(conv).bind(at).bind(recording).bind(json!(files).to_string()).fetch_one(&mut *self.tx).await?;
        if !call
            && dir == "incoming"
            && b["history"] != true
            && std::env::var("CRM67_WEBHOOKS").as_deref() == Ok("1")
            && std::env::var("CRM67_AUTOREPLY").as_deref() == Ok("1")
        {
            self.auto_reply(mid, text(b, "peer_name", 120)?).await?;
        }
        if dir == "incoming"
            && status == Some("missed")
            && link["task"] == 1
            && let Some(n) = deal
        {
            query("INSERT INTO tasks(title,deal_id,owner_id,due_at) SELECT 'Перезвонить',id,owner_id,to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') FROM deals WHERE id=$1").bind(n).execute(&mut *self.tx).await?;
        }
        Ok((
            201,
            location(&json!({"id":mid,"deal_id":deal,"inbox_lead_id":lead,"chat_id":chat})),
        ))
    }
    pub(super) async fn conversation_key(
        &mut self,
        link: i64,
        channel: &str,
        peer: &str,
    ) -> Result<String> {
        let secret: Option<String> = query_scalar(
            "SELECT value FROM app_settings WHERE key='comms_thread_secret' AND value<>''",
        )
        .fetch_optional(&mut *self.tx)
        .await?;
        let secret=match secret{Some(v)=>v,None=>query_scalar("INSERT INTO app_settings(key,value) VALUES('comms_thread_secret',$1) ON CONFLICT(key) DO UPDATE SET value=CASE WHEN app_settings.value='' THEN excluded.value ELSE app_settings.value END RETURNING value").bind(auth::session_token()?).fetch_one(&mut *self.tx).await?};
        Ok(peers::thread(&secret, link, channel, peer))
    }
    pub(super) async fn bridge_status(
        &mut self,
        link: i64,
        id: i64,
        b: &Value,
    ) -> Result<(u16, Value)> {
        let status = text(b, "status", 16)?;
        if !matches!(status, "sent" | "delivered" | "read" | "failed" | "pending") {
            return Err(BAD.into());
        }
        let ext = if b["external_id"].is_null() {
            None
        } else {
            Some(external(b)?)
        };
        let old:Option<String>=query_scalar("SELECT status FROM deal_communications WHERE id=$1 AND integration_id=$2 AND direction='outgoing' AND kind IN ('message','email') AND (external_id IS NULL OR $3::text IS NULL OR external_id=$3) FOR UPDATE")
        .bind(id).bind(link).bind(&ext).fetch_optional(&mut *self.tx).await?.ok_or(MISSING)?;
        let next = if peers::raises(old.as_deref(), status) {
            Some(status)
        } else {
            old.as_deref()
        };
        let error = if next == Some("failed") {
            Some(text(b, "error", 1000)?)
        } else {
            None
        };
        query("UPDATE deal_communications SET external_id=coalesce(external_id,$2),status=$3,error_text=$4 WHERE id=$1").bind(id).bind(ext).bind(next).bind(error).execute(&mut *self.tx).await?;
        Ok((200, json!({"id":id,"status":next})))
    }
}

impl Request {
    async fn auto_reply(&mut self, mid: i64, peer_name: &str) -> Result<()> {
        // receive holds the integration lock until both the message and its reply commit.
        let Some(raw)=query_scalar::<_,String>("SELECT jsonb_build_object(
         'link',l.id,'hook',w.id,'channel',c.channel,'peer',c.peer,'body',c.body,'thread',c.conv_key,
         'contact',ct.name,'owner',u.name,'deal',d.name,'deal_id',c.deal_id,'lead_id',c.inbox_lead_id,
         'first',NOT EXISTS(SELECT FROM deal_communications prior WHERE prior.kind='message' AND prior.conv_key=c.conv_key AND prior.id<>c.id))::text
         FROM deal_communications c JOIN integration_links l ON l.id=c.integration_id JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id
         LEFT JOIN contacts ct ON ct.id=c.contact_id AND ct.deleted_at IS NULL
         LEFT JOIN deals d ON d.id=c.deal_id LEFT JOIN users u ON u.id=d.owner_id
         WHERE c.id=$1 AND w.active=1 AND w.events_json ? 'message.send'
         AND c.created_at::timestamp AT TIME ZONE 'UTC' BETWEEN now()-interval '10 minutes' AND now()+interval '1 minute'
         AND c.peer !~ '^tg@[0-9]+[.][gs][0-9]+$'
         AND NOT EXISTS(SELECT FROM jsonb_array_elements(l.channels_json) ch WHERE ch->>'code'=c.channel AND ch->>'status' IN ('offline','reauth'))
         AND EXISTS(SELECT FROM autoreply_rules ar WHERE ar.enabled=1 AND (ar.integration_id IS NULL OR ar.integration_id=l.id))")
         .bind(mid).fetch_optional(&mut *self.tx).await? else{return Ok(())};
        let row: Value = serde_json::from_str(&raw)?;
        let get = |k: &str| row[k].as_str().unwrap_or_default();
        let link = row["link"].as_i64().ok_or(BAD)?;
        let peer = get("peer");
        let channel = get("channel");
        let key = peers::peer_phones(Some(channel), peer)
            .first()
            .map_or_else(|| peer.to_owned(), |p| format!("phone:{p}"));
        let ms = now();
        if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM autoreply_state WHERE integration_id=$1 AND peer=$2 AND sent_ms>$3-3600000::bigint)
            OR (SELECT count(*) FROM autoreply_state WHERE integration_id=$1 AND sent_ms>$3-60000::bigint)>=30")
            .bind(link).bind(&key).bind(ms).fetch_one(&mut *self.tx).await?{return Ok(())}
        let rules:Vec<(String,String,String)>=query_as("SELECT kind,keywords_json::text,text FROM autoreply_rules WHERE enabled=1 AND (integration_id IS NULL OR integration_id=$1) ORDER BY sort_order,id")
            .bind(link).fetch_all(&mut *self.tx).await?;
        let words = format!(" {} ", peers::words(get("body")));
        for (kind, keywords, template) in rules {
            let matched = if kind == "first" {
                row["first"] == true
            } else {
                serde_json::from_str::<Vec<String>>(&keywords)?
                    .iter()
                    .any(|k| words.contains(&format!(" {} ", peers::words(k))))
            };
            if !matched {
                continue;
            }
            let name = if get("contact").is_empty() {
                peer_name
            } else {
                get("contact")
            };
            let body = peers::fill(&template, [name, get("owner"), get("deal")]);
            if body.is_empty() || body.encode_utf16().count() > 4096 {
                break;
            }
            if let Err(e) = self.reserve_message(link).await {
                if e.to_string() == "Слишком много отправок" {
                    break;
                }
                return Err(e);
            }
            let id:i64=query_scalar("INSERT INTO deal_communications(deal_id,inbox_lead_id,chat_id,kind,direction,body,source,integration_id,channel,peer,conv_key,contact_id,status,seen_at)
                SELECT deal_id,inbox_lead_id,chat_id,'message','outgoing',$2,'integration',integration_id,channel,peer,conv_key,contact_id,'pending',$3 FROM deal_communications WHERE id=$1 RETURNING id")
                .bind(mid).bind(&body).bind(crm_core::sales_values::now_iso()).fetch_one(&mut *self.tx).await?;
            query("INSERT INTO autoreply_state(integration_id,peer,sent_ms) VALUES($1,$2,$3) ON CONFLICT(integration_id,peer) DO UPDATE SET sent_ms=excluded.sent_ms,fast=0")
                .bind(link).bind(&key).bind(ms).execute(&mut *self.tx).await?;
            self.enqueue(row["hook"].as_i64().ok_or(BAD)?,"message.send",json!({"id":id,"channel":channel,"to":peer,"text":body,"manager":null,"deal_id":row["deal_id"],"inbox_lead_id":row["lead_id"],"reply_to":null,"attachments":[]})).await?;
            break;
        }
        Ok(())
    }
}

pub(super) fn file_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
pub(super) fn attachments(b: &Value, call: bool, hosted: bool) -> Result<Vec<Value>> {
    let mut files = vec![];
    if !b["attachments"].is_null() {
        for item in b["attachments"]
            .as_array()
            .filter(|v| v.len() <= 20)
            .ok_or(BAD)?
        {
            let url = text(item, "url", 4096)?;
            let key = if hosted && !item["id"].is_null() {
                let id = text(item, "id", 128)?;
                if !file_id(id) {
                    return Err(BAD.into());
                }
                Some(id)
            } else {
                None
            };
            if call || (key.is_none() && !crm_core::egress::media_url(url)) {
                return Err(BAD.into());
            }
            let size = &item["size"];
            if !size.is_null()
                && !size
                    .as_i64()
                    .is_some_and(|v| (0..=9_007_199_254_740_991).contains(&v))
            {
                return Err(BAD.into());
            }
            files.push(json!({"url":key.is_none().then_some(url),"hosted_file":key,"name":text(item,"name",255)?,"mime":text(item,"mime",127)?,"size":size}));
        }
    }
    Ok(files)
}
