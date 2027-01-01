// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::letters::{self, MAX_ADDRESSES, Person};
const BAD: &str = "Проверьте получателей письма";
const OFF: &str = "Ящик недоступен";

fn identifier(v: &Value) -> Result<Option<i64>> {
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some(v.as_i64().filter(|x| *x > 0).ok_or(BAD)?))
}

fn recipients(
    b: &Value,
    reply: &Value,
    known: &[(Option<i64>, String)],
    own: &str,
    details: bool,
) -> Result<(Vec<Person>, Vec<Person>, Option<i64>)> {
    let meta = &reply["meta_json"];
    let mut contact = reply["contact_id"].as_i64();
    let list = |v: &Value| letters::address_list(v, "email", MAX_ADDRESSES).map_err(|_| BAD);
    let (mut to, mut cc) = if !b["to"].is_null() || !b["cc"].is_null() {
        if !details {
            return Err("Нет прав".into());
        }
        let to = list(&b["to"])?;
        let cc = list(&b["cc"])?;
        let mut allowed: Vec<_> = known.iter().map(|(_, a)| a.clone()).collect();
        if !meta.is_null() {
            for k in ["to", "cc"] {
                allowed.extend(list(&meta[k])?.into_iter().map(|p| p.address));
            }
            if let Some(addr) = meta["from"]["address"].as_str() {
                allowed.push(addr.into())
            }
        }
        if to.iter().chain(&cc).any(|p| !allowed.contains(&p.address)) {
            return Err("Добавьте адрес контакту или компании сделки".into());
        }
        contact = None;
        (to, cc)
    } else if reply.is_object() {
        let incoming = reply["direction"] == "incoming";
        let to = if incoming {
            list(&json!([meta["from"]]))?
        } else {
            list(&meta["to"])?
        };
        let mut cc = vec![];
        if b["reply_all"] == true {
            if incoming {
                cc = list(&meta["to"])?
            }
            cc.extend(list(&meta["cc"])?)
        }
        (to, cc)
    } else {
        let cid = identifier(&b["contact_id"])?.ok_or(BAD)?;
        let addr = &known.iter().find(|(id, _)| *id == Some(cid)).ok_or(BAD)?.1;
        contact = Some(cid);
        (list(&json!([addr]))?, vec![])
    };
    let mut taken = std::collections::HashSet::from([own.to_lowercase()]);
    to.retain(|p| taken.insert(p.address.clone()));
    cc.retain(|p| taken.insert(p.address.clone()));
    if to.is_empty() || to.len() + cc.len() > MAX_ADDRESSES {
        return Err(BAD.into());
    }
    if contact.is_none() {
        contact = known
            .iter()
            .find(|(_, a)| a == &to[0].address)
            .and_then(|v| v.0)
    }
    Ok((to, cc, contact))
}

impl Request {
    pub(super) async fn mailbox(
        &mut self,
        actor: i64,
        link: Option<i64>,
    ) -> Result<(i64, i64, String)> {
        Ok(query_as("SELECT l.id,w.id,l.mailbox FROM integration_links l JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id WHERE l.kind='mail' AND l.active=1 AND w.active=1 AND w.events_json ? 'message.send' AND (l.mail_personal=0 OR l.mail_owner_id=$1) AND ($2::bigint IS NULL OR l.id=$2) ORDER BY l.id LIMIT 1 FOR SHARE OF l,w").bind(actor).bind(link).fetch_optional(&mut *self.tx).await?.ok_or(OFF)?)
    }
    pub(super) async fn send_letter(
        &mut self,
        deal: i64,
        b: &Value,
        ids: &Value,
        manager: &Value,
        details: bool,
    ) -> Result<Value> {
        let actor = manager["id"].as_i64().ok_or(OFF)?;
        let text = letters::unix_lines(b["text"].as_str().unwrap_or_default().trim());
        if (text.is_empty() && ids == &json!([])) || text.encode_utf16().count() > letters::MAX_TEXT
        {
            return Err("Проверьте текст письма".into());
        }
        let rid = identifier(&b["reply_to_id"])?;
        let mut link = identifier(&b["link_id"])?;
        let mut reply = Value::Null;
        if let Some(id) = rid {
            let raw:String=query_scalar("SELECT to_jsonb(c)::text FROM deal_communications c WHERE id=$1 AND deal_id=$2 AND kind='email' AND source='integration' AND meta_json IS NOT NULL").bind(id).bind(deal).fetch_optional(&mut *self.tx).await?.ok_or(BAD)?;
            reply = serde_json::from_str(&raw)?;
            let original = reply["integration_id"].as_i64().ok_or(OFF)?;
            if link.is_some_and(|l| l != original) {
                return Err(OFF.into());
            }
            link = Some(original)
        }
        let (link, hook, own) = self.mailbox(actor, link).await?;
        let known:Vec<(Option<i64>,String)>=query_as("SELECT CASE WHEN k.kind='contact' THEN k.entity_id END,substr(k.key,7) FROM entity_keys k JOIN deals d ON d.id=$1 WHERE k.key LIKE 'email:%' AND
((k.kind='contact' AND (k.entity_id=d.contact_id OR EXISTS(SELECT FROM deal_contacts WHERE deal_id=d.id AND contact_id=k.entity_id)) AND EXISTS(SELECT FROM contacts WHERE id=k.entity_id AND deleted_at IS NULL))
OR (k.kind='company' AND k.entity_id=d.company_id AND EXISTS(SELECT FROM companies WHERE id=k.entity_id AND deleted_at IS NULL))) ORDER BY k.key").bind(deal).fetch_all(&mut *self.tx).await?;
        let (to, cc, contact) = recipients(b, &reply, &known, &own, details)?;
        let subject = b["subject"].as_str().map_or_else(
            || letters::reply_subject(reply["subject"].as_str().unwrap_or_default()),
            |s| letters::cut(&letters::one_line(s.trim()), letters::MAX_SUBJECT).to_owned(),
        );
        let message = format!(
            "{}@{}",
            auth::url_token()?,
            own.rsplit_once('@').ok_or(OFF)?.1
        );
        let mut refs = letters::id_list(&reply["meta_json"]["references"]);
        if let Some(ext) = reply["external_id"].as_str() {
            refs.push(ext.to_owned())
        }
        let meta = json!({"from":{"address":own,"name":manager["name"]},"to":to,"cc":cc,"message_id":message,"references":letters::id_list(&json!(refs)),"in_reply_to":reply["external_id"]});
        let conv = self.conversation_key(link, "email", &own).await?;
        let seen = crm_core::sales_values::now_iso();
        let id=query_scalar("INSERT INTO deal_communications(deal_id,user_id,kind,direction,subject,body,source,integration_id,external_id,channel,peer,conv_key,contact_id,status,thread_key,meta_json,reply_to_id,seen_at,attachments_json)
 VALUES($1,$2,'email','outgoing',$3,$4,'integration',$5,$6,'email',$7,$8,$9,'pending',$10,$11::jsonb,$12,$13,$14::jsonb) RETURNING id")
.bind(deal).bind(actor).bind(subject).bind(text).bind(link).bind(&message).bind(&to[0].address).bind(&conv).bind(contact).bind(reply["thread_key"].as_str().unwrap_or(&message)).bind(meta.to_string()).bind(rid).bind(&seen).bind(ids.to_string()).fetch_one(&mut *self.tx).await?;
        query("UPDATE deal_communications SET seen_at=$1 WHERE deal_id=$2 AND conv_key=$3 AND direction='incoming' AND seen_at IS NULL").bind(seen).bind(deal).bind(conv).execute(&mut *self.tx).await?;
        self.queue_letter(id, hook, manager, ids, details).await
    }

    pub(super) async fn queue_letter(
        &mut self,
        id: i64,
        hook: i64,
        manager: &Value,
        ids: &Value,
        details: bool,
    ) -> Result<Value> {
        let raw:String=query_scalar("SELECT (to_jsonb(c)-ARRAY['conv_key','thread_key','external_files_json','external_id','attachments_json','recording_url']||jsonb_build_object('thread',conv_key,'attachments','[]'::jsonb))::text FROM deal_communications c WHERE id=$1").bind(id).fetch_one(&mut *self.tx).await?;
        let mut row: Value = serde_json::from_str(&raw)?;
        let links = self
            .signed_files(row["deal_id"].as_i64(), &mut row, ids)
            .await?;
        let meta = &row["meta_json"];
        let addresses = |k: &str| {
            meta[k]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["address"].as_str())
                .collect::<Vec<_>>()
        };
        let payload = json!({"id":id,"channel":"email","from":meta["from"]["address"],"from_name":meta["from"]["name"],"to":addresses("to"),"cc":addresses("cc"),"text":row["body"],"subject":row["subject"],"message_id":meta["message_id"],"in_reply_to":meta["in_reply_to"],"references":meta["references"],"manager":manager,"deal_id":row["deal_id"],"attachments":links});
        self.enqueue(hook, "message.send", payload).await?;
        mail::present(&mut row, details);
        if !details {
            row["peer"] = Value::Null;
        }
        Ok(row)
    }
}
