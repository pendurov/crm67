// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use inbox::field;
use std::collections::HashMap;
const BAD: &str = "Проверьте параметры API";
const MISSING: &str = "Запись не найдена";
impl Accounts {
    pub async fn version_one(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        q: &HashMap<String, String>,
        body: &Value,
        ip: &str,
    ) -> Result<(u16, Value)> {
        for attempt in 0..3 {
            let result = self.try_version_one(h, m, path, q, body, ip).await;
            if attempt == 2 || !write::retryable(&result) {
                return result;
            }
        }
        unreachable!()
    }
    async fn try_version_one(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        q: &HashMap<String, String>,
        body: &Value,
        ip: &str,
    ) -> Result<(u16, Value)> {
        let parts = path
            .trim_start_matches("/api/v1/")
            .split('/')
            .collect::<Vec<_>>();
        let (scope, rights): (_, &[_]) = match (m, parts.as_slice()) {
            (&Method::GET, ["deals"] | ["deals", _] | ["pipelines"]) => ("deals:read", &[]),
            (&Method::POST, ["calls" | "messages" | "channel-status"])
            | (&Method::PATCH, ["messages", _]) => ("comms:write", &[]),
            (&Method::POST, ["leads"]) => ("leads:write", &[DEALS_CREATE]),
            (&Method::PATCH, ["deals", _, "stage"]) => ("deals:write", &[DEALS_EDIT]),
            _ => return Err(MISSING.into()),
        };
        let route = Declaration::api_key(scope, rights).with_handler(());
        let mut r = self.request(h, m, path, ip, &route).await?;
        if let Some(rate) = &r.authentication.rate
            && self.api_rate.take(&rate.bucket) > 0.0
        {
            return Ok((429, json!({"error":"Слишком много запросов"})));
        }
        let key = match &r.authentication.outcome {
            Ok(Principal::Integration { key_id })
            | Ok(Principal::Employee {
                key_id: Some(key_id),
                via: Some(Via::Api),
                ..
            }) => *key_id,
            Err(e) => return Ok((e.status, serde_json::from_str(&e.body)?)),
            _ => return Err("Нет прав".into()),
        };
        let pipes = r.user().and_then(|u| u.pipeline_ids.clone());
        let result = match parts.as_slice() {
            ["calls" | "messages" | "channel-status"] | ["messages", _] => {
                r.receive(key, &parts, body).await?
            }
            ["pipelines"] => {
                let raw:String=query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('id',p.id,'name',p.name,'sort_order',p.sort_order,'stages',
                (SELECT coalesce(jsonb_agg(jsonb_build_object('id',s.id,'pipeline_id',s.pipeline_id,'name',s.name,'kind',s.kind,'sort_order',s.sort_order) ORDER BY s.sort_order,s.id),'[]') FROM stages s WHERE s.pipeline_id=p.id)) ORDER BY p.sort_order,p.id),'[]')::text FROM pipelines p WHERE $1::bigint[] IS NULL OR p.id=ANY($1)").bind(pipes).fetch_one(&mut *r.tx).await?;
                (200, json!({"items":serde_json::from_str::<Value>(&raw)?}))
            }
            ["deals"] | ["deals", _] => {
                let n = |key: &str, default: i64| {
                    q.get(key)
                        .map(|v| v.parse())
                        .transpose()
                        .map(|x| x.unwrap_or(default))
                        .map_err(|_| BAD)
                };
                let after = n("after", 0)?;
                let limit = n("limit", 50)?;
                if after < 0 || !(1..=100).contains(&limit) {
                    return Err(BAD.into());
                }
                let id = parts
                    .get(1)
                    .map(|v| v.parse::<i64>())
                    .transpose()
                    .map_err(|_| BAD)?;
                let details = r.user().is_none_or(|u| can(u, SEE_CONTACT_DETAILS));
                let notes = r.user().is_none_or(|u| can(u, SEE_NOTES));
                let people = if r.user().is_some() {
                    r.people().await?
                } else {
                    None
                };
                let raw:Vec<String>=query_scalar("SELECT to_jsonb(x)::text FROM (SELECT d.id,d.name,d.stage_id,s.pipeline_id,s.kind stage_kind,d.owner_id,d.contact_id,d.company_id,d.price,d.source,d.tags,d.description,d.loss_reason,d.created_at,d.updated_at
                    FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.deleted_at IS NULL AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
                    AND (CASE WHEN $3::bigint IS NULL THEN d.id>$4 ELSE d.id=$3 END) ORDER BY d.id LIMIT $5) x").bind(people).bind(pipes).bind(id).bind(after).bind(limit+1).fetch_all(&mut *r.tx).await?;
                let mut items = Vec::new();
                for row in raw.iter().take(limit as usize) {
                    let mut item: Value = serde_json::from_str(row)?;
                    if !notes {
                        item["description"] = json!("");
                    }
                    if !details {
                        for key in ["name", "source", "tags", "description", "loss_reason"] {
                            if let Some(s) = item[key].as_str() {
                                item[key] = json!(crm_core::sql::mask(s));
                            }
                        }
                    }
                    items.push(item);
                }
                if id.is_some() {
                    (200, items.pop().ok_or(MISSING)?)
                } else {
                    let next = (raw.len() > items.len()).then(|| items.last().map(|i| &i["id"]));
                    (200, json!({"items":items,"next_after":next}))
                }
            }
            ["leads"] => r.api_lead(key, h, body).await?,
            ["deals", raw, "stage"] => {
                let id = raw.parse::<i64>().map_err(|_| BAD)?;
                let stage = body["stage_id"].as_i64().ok_or(BAD)?;
                if r.user().is_some() && r.sales_rows(Kind::Deal, 0, 1, Some(id)).await?.is_empty()
                {
                    return Err(MISSING.into());
                }
                let (old,pid,owner):(i64,i64,Option<i64>)=query_as("SELECT d.stage_id,s.pipeline_id,d.owner_id FROM deals d JOIN stages s ON d.stage_id=s.id WHERE d.id=$1 AND d.deleted_at IS NULL FOR UPDATE OF d").bind(id).fetch_optional(&mut *r.tx).await?.ok_or(MISSING)?;
                let (kind, stage_name): (String, String) = query_as(
                    "SELECT kind,name FROM stages WHERE id=$1 AND pipeline_id=$2 FOR SHARE",
                )
                .bind(stage)
                .bind(pid)
                .fetch_optional(&mut *r.tx)
                .await?
                .ok_or("Проверьте этап воронки")?;
                if old != stage {
                    let loss = if kind == "lost" {
                        field(body, "loss_reason", 120)?
                    } else {
                        ""
                    };
                    if kind == "lost" && loss.is_empty() {
                        return Err("Укажите причину отказа".into());
                    }
                    let actor = r.user().map(|u| u.id);
                    query("SELECT set_config('crm67.actor',$1,true)")
                        .bind(actor.map(|n| n.to_string()).unwrap_or_default())
                        .execute(&mut *r.tx)
                        .await?;
                    query("UPDATE deals SET stage_id=$1,loss_reason=$2 WHERE id=$3")
                        .bind(stage)
                        .bind(loss)
                        .bind(id)
                        .execute(&mut *r.tx)
                        .await?;
                    rules::enter(&mut r.tx, id, stage, actor.or(owner)).await?;
                    query("INSERT INTO activity(deal_id,user_id,event,via) VALUES($1,$2,$3,'api')")
                        .bind(id)
                        .bind(actor)
                        .bind(format!("Этап изменён через API: {stage_name}"))
                        .execute(&mut *r.tx)
                        .await?;
                }
                (
                    200,
                    json!({"id":id,"stage_id":stage,"unchanged":old==stage}),
                )
            }
            _ => return Err(MISSING.into()),
        };
        if m != Method::GET {
            query("UPDATE api_keys SET last_used_at=now() WHERE id=$1 AND revoked_at IS NULL")
                .bind(key)
                .execute(&mut *r.tx)
                .await?;
        }
        r.tx.commit().await?;
        if m == Method::GET {
            query("UPDATE api_keys SET last_used_at=now() WHERE id=$1 AND revoked_at IS NULL AND (last_used_at IS NULL OR last_used_at<now()-interval '1 minute')").bind(key).execute(&self.pool).await?;
        }
        Ok(result)
    }
}
impl Request {
    async fn api_lead(&mut self, key: i64, h: &HeaderMap, b: &Value) -> Result<(u16, Value)> {
        let pid = b["pipeline_id"].as_i64().ok_or(BAD)?;
        if self
            .user()
            .and_then(|u| u.pipeline_ids.as_ref())
            .is_some_and(|ids| !ids.contains(&pid))
            || !query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM pipelines WHERE id=$1)")
                .bind(pid)
                .fetch_one(&mut *self.tx)
                .await?
        {
            return Err(BAD.into());
        }
        let name: String = query_scalar("SELECT name FROM api_keys WHERE id=$1 FOR UPDATE")
            .bind(key)
            .fetch_one(&mut *self.tx)
            .await?;
        let title = field(b, "title", 255)?;
        let source = field(b, "source", 255)?;
        let lead = json!({"pipeline_id":pid,"title":if title.is_empty(){"Заявка"}else{title},
        "contact_name":field(b,"contact_name",255)?,"company_name":field(b,"company_name",255)?,"phone":field(b,"phone",80)?,
        "email":field(b,"email",254)?.to_lowercase(),"website":field(b,"website",255)?,
        "source":if source.is_empty(){format!("API: {name}")}else{source.to_owned()},"message":field(b,"message",10000)?});
        let fingerprint = auth::hash(&String::from_utf8(crm_core::json_bytes(&lead))?);
        let repeat = h
            .get("idempotency-key")
            .map(|v| v.to_str())
            .transpose()
            .map_err(|_| BAD)?
            .unwrap_or("");
        if repeat.len() > 128
            || h.get_all("idempotency-key").iter().count() > 1
            || !repeat
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        {
            return Err(BAD.into());
        }
        if !repeat.is_empty() {
            query("DELETE FROM api_idempotency WHERE api_key_id=$1 AND idempotency_key=$2 AND crm67_due(created_at)<now()-interval '30 days'").bind(key).bind(repeat).execute(&mut *self.tx).await?;
            let prior:Option<(i64,String)>=query_as("SELECT lead_id,request_hash FROM api_idempotency WHERE api_key_id=$1 AND idempotency_key=$2").bind(key).bind(repeat).fetch_optional(&mut *self.tx).await?;
            if let Some((id, hash)) = prior {
                if hash != fingerprint {
                    return Ok((409, json!({"error":"Ключ повтора уже использован"})));
                }
                return Ok((200, json!({"id":id,"status":"pending","repeated":true})));
            }
        }
        let id:i64=query_scalar("INSERT INTO inbox_leads(pipeline_id,title,contact_name,company_name,phone,email,website,source,message) SELECT pipeline_id,title,contact_name,company_name,phone,email,website,source,message FROM jsonb_populate_record(NULL::inbox_leads,$1::jsonb) RETURNING id").bind(lead.to_string()).fetch_one(&mut *self.tx).await?;
        if !repeat.is_empty() {
            query("INSERT INTO api_idempotency(api_key_id,idempotency_key,request_hash,lead_id) VALUES($1,$2,$3,$4)").bind(key).bind(repeat).bind(fingerprint).bind(id).execute(&mut *self.tx).await?;
        }
        Ok((201, json!({"id":id,"status":"pending","repeated":false})))
    }
}
