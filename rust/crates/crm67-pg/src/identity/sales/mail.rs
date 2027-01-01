// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::{letters, peers};
type ParentLetter = (i64, Option<i64>, Option<i64>, Option<i64>, Option<String>);
const BAD: &str = "Проверьте письмо";
const OFF: &str = "Ящик недоступен";
pub(super) fn present(v: &mut Value, details: bool) {
    let meta = v["meta_json"].take();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("meta_json");
    }
    if !meta.is_object() {
        return;
    }
    let person = |p: &Value| json!({"name":p["name"],"address":if details{p["address"].clone()}else{json!("•••")}});
    let many = |k: &str| {
        meta[k]
            .as_array()
            .into_iter()
            .flatten()
            .map(person)
            .collect::<Vec<_>>()
    };
    v["mail"] = json!({"from":person(&meta["from"]),"to":many("to"),"cc":many("cc")});
}
fn receipt(id: i64, deal: Option<i64>, lead: Option<i64>) -> Value {
    if let Some(n) = deal {
        json!({"id":id,"deal_id":n})
    } else {
        json!({"id":id,"inbox_lead_id":lead})
    }
}
impl Request {
    pub(super) async fn receive_mail(
        &mut self,
        link: i64,
        pipe: i64,
        l: &Value,
        b: &Value,
    ) -> Result<(u16, Value)> {
        let mailbox = l["box"].as_str().ok_or(OFF)?;
        let dir = match b["direction"].as_str() {
            Some("incoming") => "incoming",
            Some("outgoing") => "outgoing",
            _ => return Err(BAD.into()),
        };
        let time = if b["sent_at"].is_null() {
            None
        } else {
            Some(peers::sql_time(b["sent_at"].as_str().ok_or(BAD)?).ok_or(BAD)?)
        };
        let msg = letters::input(mailbox, dir, time, b).map_err(|_| BAD)?;
        if let Some(reason) = letters::ignore_reason(dir, &msg.from, &b["headers"]) {
            return Ok((202, json!({"ignored":reason})));
        }
        if let Some((id,d,a,direction))=query_as::<_,(i64,Option<i64>,Option<i64>,String)>("SELECT id,deal_id,inbox_lead_id,direction FROM deal_communications WHERE integration_id=$1 AND external_id=$2").bind(link).bind(&msg.id).fetch_optional(&mut *self.tx).await?{
if dir!=direction{return Err(BAD.into())}
if dir=="outgoing"{self.bridge_status(link,id,&json!({"status":msg.status,"error":msg.error_text})).await?;}
return Ok((200,receipt(id,d,a)))
}
        let files = bridge::attachments(b, false, !l["hosted"].is_null())?;
        let mut deal = b["deal_id"].as_i64();
        let mut lead = None;
        let mut contact = b["contact_id"].as_i64();
        let mut reply = None;
        let mut root = None;
        let mut peer = msg.others.first().cloned().unwrap_or_default();
        if deal.is_none() && contact.is_none() {
            let refs: Vec<String> = msg
                .in_reply_to
                .iter()
                .chain(msg.references.iter().rev())
                .cloned()
                .collect();
            if !refs.is_empty() {
                let found:Option<ParentLetter>=query_as("SELECT c.id,c.deal_id,c.inbox_lead_id,c.contact_id,c.thread_key FROM deal_communications c
 LEFT JOIN deals d ON d.id=c.deal_id AND d.deleted_at IS NULL LEFT JOIN stages s ON s.id=d.stage_id
 LEFT JOIN inbox_leads a ON a.id=c.inbox_lead_id AND a.status='pending'
 WHERE c.integration_id=$1 AND c.kind='email' AND (s.pipeline_id=$2 OR a.pipeline_id=$2)
 AND (c.external_id=ANY($3) OR c.thread_key=ANY($3))
 ORDER BY array_position($3,c.external_id) NULLS LAST,c.id DESC LIMIT 1").bind(link).bind(pipe).bind(&refs).fetch_optional(&mut *self.tx).await?;
                if let Some((id, d, a, c, k)) = found {
                    deal = d;
                    lead = a;
                    contact = c;
                    reply = Some(id);
                    root = k;
                }
            }
        }
        let mut company = None;
        if contact.is_none() {
            for addr in &msg.others {
                let hits:Vec<(String,i64)>=query_as("SELECT DISTINCT k.kind,k.entity_id FROM entity_keys k WHERE k.key=$1 AND ((k.kind='contact' AND EXISTS(SELECT FROM contacts WHERE id=k.entity_id AND deleted_at IS NULL)) OR (k.kind='company' AND EXISTS(SELECT FROM companies WHERE id=k.entity_id AND deleted_at IS NULL))) LIMIT 3").bind(format!("email:{addr}")).fetch_all(&mut *self.tx).await?;
                if hits.len() == 1 {
                    let (kind, id) = &hits[0];
                    if kind == "contact" {
                        contact = Some(*id)
                    } else {
                        company = Some(*id)
                    }
                    peer = addr.clone();
                    break;
                }
            }
        }
        if let Some(cid) = contact
            && !query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM contacts WHERE id=$1 AND deleted_at IS NULL)",
            )
            .bind(cid)
            .fetch_one(&mut *self.tx)
            .await?
        {
            return Err(BAD.into());
        }
        if let Some(d) = deal {
            if !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=$1 AND d.deleted_at IS NULL AND s.pipeline_id=$2)").bind(d).bind(pipe).fetch_one(&mut *self.tx).await?{return Err(BAD.into())}
        } else if lead.is_none() {
            deal=query_scalar("SELECT d.id FROM deals d JOIN stages s ON s.id=d.stage_id WHERE s.pipeline_id=$1 AND s.kind='active' AND d.deleted_at IS NULL AND (d.contact_id=$2 OR d.company_id=$3 OR EXISTS(SELECT FROM deal_contacts WHERE deal_id=d.id AND contact_id=$2)) ORDER BY d.updated_at DESC,d.id DESC LIMIT 1").bind(pipe).bind(contact).bind(company).fetch_optional(&mut *self.tx).await?;
            if deal.is_none() {
                if peer.is_empty()
                    || l["personal"] == 1
                    || (contact.is_none()
                        && company.is_none()
                        && (dir == "outgoing" || l["inbox"] != 1))
                {
                    return Ok((202, json!({"ignored":"unknown"})));
                }
                let key = format!("email:{peer}");
                lead=query_scalar("SELECT id FROM inbox_leads WHERE pipeline_id=$1 AND peer_key=$2 AND status='pending' ORDER BY id DESC LIMIT 1").bind(pipe).bind(&key).fetch_optional(&mut *self.tx).await?;
                if lead.is_none() {
                    lead=Some(query_scalar("INSERT INTO inbox_leads(pipeline_id,title,contact_name,email,source,message,peer_key,contact_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id").bind(pipe).bind(if msg.subject.is_empty(){&peer}else{&msg.subject}).bind(if dir=="incoming"{msg.from.name.as_str()}else{""}).bind(&peer).bind(l["name"].as_str()).bind(&msg.text).bind(key).bind(contact).fetch_one(&mut *self.tx).await?);
                }
            }
        }
        let key = root
            .as_ref()
            .or(msg.references.first())
            .or(msg.in_reply_to.as_ref())
            .unwrap_or(&msg.id);
        let meta = json!({"from":msg.from,"to":msg.to,"cc":msg.cc,"message_id":msg.id,"in_reply_to":msg.in_reply_to,"references":msg.references});
        let conv = self.conversation_key(link, "email", mailbox).await?;
        let seen =
            (dir == "outgoing" || b["history"] == true).then(crm_core::sales_values::now_iso);
        let actor = if dir == "outgoing" {
            l["owner"].as_i64()
        } else {
            None
        };
        let id=query_scalar("INSERT INTO deal_communications(deal_id,inbox_lead_id,user_id,kind,direction,subject,body,created_at,source,integration_id,external_id,channel,peer,conv_key,contact_id,status,thread_key,meta_json,reply_to_id,seen_at,error_text,external_files_json)
VALUES($1,$2,$3,'email',$4,$5,$6,coalesce($7,to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')),'integration',$8,$9,'email',$10,$11,$12,$13,$14,$15::jsonb,$16,$17,$18,$19::jsonb) RETURNING id")
.bind(deal).bind(lead).bind(actor).bind(dir).bind(msg.subject).bind(msg.text).bind(msg.created_at).bind(link).bind(&msg.id).bind(peer).bind(conv).bind(contact).bind(msg.status).bind(key).bind(meta.to_string()).bind(reply).bind(seen).bind(msg.error_text).bind(json!(files).to_string()).fetch_one(&mut *self.tx).await?;
        Ok((201, receipt(id, deal, lead)))
    }
}
