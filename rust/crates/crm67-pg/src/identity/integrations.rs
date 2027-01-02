// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
mod hosted;
mod links;
use crm_core::access::{catalog::SETTINGS_INTEGRATIONS, route::Declaration};
use serde_json::{Value, json};
const MISSING: &str = "Запись не найдена";
const BAD: &str = "Проверьте настройки интеграции";
fn identifier(s: &str) -> Result<i64> {
    s.parse().map_err(|_| BAD.into())
}
fn label(b: &Value) -> Result<&str> {
    b["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| (1..=120).contains(&s.encode_utf16().count()))
        .ok_or_else(|| BAD.into())
}
impl Accounts {
    async fn integration_request(&self, h: &HeaderMap, m: &Method) -> Result<Request> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_INTEGRATIONS]).with_handler(());
        let r = self
            .request(h, m, "/api/integrations", "local", &route)
            .await?;
        let user = r.user().ok_or("Нет прав")?;
        if user.role_kind == "guest" || user.pipeline_ids.is_some() || user.deal_scope != "all" {
            return Err("Нет прав".into());
        }
        Ok(r)
    }
    pub async fn integration(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &[&str],
        b: &Value,
    ) -> Result<(u16, Value)> {
        let mut r = self.integration_request(h, m).await?;
        let db = &mut *r.tx;
        let mut status = 200;
        let result = match (m, path) {
            (_, ["hosted", parts @ ..]) => hosted::handle(db, m, parts, b).await?,
            (_, ["links", parts @ ..]) => {
                let result = links::handle(db, m, parts, b).await?;
                r.tx.commit().await?;
                return Ok(result);
            }
            (&Method::GET, ["keys"]) | (&Method::GET, ["webhooks"]) => {
                let sql = if path[0] == "keys" {
                    "SELECT k.id,k.name,k.prefix,k.scopes_json scopes,k.revoked_at,k.last_used_at,k.created_at,l.name link_name FROM api_keys k LEFT JOIN integration_links l ON l.api_key_id=k.id WHERE k.kind='integration' AND l.hosted_id IS NULL ORDER BY k.id DESC"
                } else {
                    "SELECT w.id,w.name,w.url,w.events_json events,w.active,w.created_at,l.name link_name FROM webhook_endpoints w LEFT JOIN integration_links l ON l.webhook_endpoint_id=w.id WHERE l.hosted_id IS NULL ORDER BY w.id DESC"
                };
                let raw: String = query_scalar(&format!(
                    "SELECT coalesce(jsonb_agg(to_jsonb(t)),'[]')::text FROM ({sql}) t"
                ))
                .fetch_one(&mut *db)
                .await?;
                serde_json::from_str(&raw)?
            }
            (&Method::POST, ["keys"]) => {
                let name = label(b)?;
                let scopes = b["scopes"]
                    .as_array()
                    .filter(|v| !v.is_empty() && v.len() <= 5)
                    .ok_or(BAD)?;
                if scopes.iter().any(|s| {
                    !matches!(
                        s.as_str(),
                        Some(
                            "leads:write"
                                | "deals:read"
                                | "deals:write"
                                | "crm:read"
                                | "fields:write"
                        )
                    )
                }) {
                    return Err(BAD.into());
                }
                let token = format!("tcrm_{}", auth::url_token()?);
                let prefix = &token[..12];
                let id:i64=query_scalar("INSERT INTO api_keys(name,prefix,token_hash,scopes_json,kind) SELECT $1,$2,$3,$4::jsonb,'integration' WHERE (SELECT count(*) FROM api_keys WHERE kind='integration' AND revoked_at IS NULL)<50 RETURNING id").bind(name).bind(prefix).bind(auth::hash(&token)).bind(b["scopes"].to_string()).fetch_optional(&mut *db).await?.ok_or(BAD)?;
                status = 201;
                json!({"id":id,"token":token,"prefix":prefix,"name":name,"scopes":scopes})
            }
            (&Method::DELETE, ["keys", key]) => {
                query("UPDATE api_keys SET revoked_at=now() WHERE id=$1 AND kind='integration' AND revoked_at IS NULL AND NOT EXISTS(SELECT FROM integration_links WHERE api_key_id=$1) RETURNING id").bind(identifier(key)?).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
                json!({"ok":true})
            }
            (&Method::GET, ["webhooks", hook, "deliveries"]) => {
                let raw:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(t)),'[]')::text FROM (SELECT d.id,d.status,d.attempts,d.response_status,d.last_error,d.delivered_at,e.created_at,e.event_type FROM webhook_deliveries d JOIN webhook_events e ON e.id=d.event_id WHERE d.endpoint_id=$1 ORDER BY d.id DESC LIMIT 100) t").bind(identifier(hook)?).fetch_one(&mut *db).await?;
                serde_json::from_str(&raw)?
            }
            (&Method::POST, ["webhooks"]) | (&Method::PATCH, ["webhooks", _]) => {
                let mut config = if let Some(raw) = path.get(1) {
                    let old:String=query_scalar("SELECT jsonb_build_object('name',name,'url',url,'events',events_json,'active',active=1)::text FROM webhook_endpoints WHERE id=$1 AND NOT EXISTS(SELECT FROM integration_links WHERE webhook_endpoint_id=$1) FOR UPDATE").bind(identifier(raw)?).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
                    serde_json::from_str(&old)?
                } else {
                    json!({"active":true})
                };
                config
                    .as_object_mut()
                    .ok_or(BAD)?
                    .extend(b.as_object().ok_or(BAD)?.clone());
                let name = label(&config)?;
                let url = config["url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| crm_core::egress::allowed_url(s))
                    .ok_or(BAD)?;
                let events = config["events"]
                    .as_array()
                    .filter(|a| !a.is_empty() && a.len() <= 3)
                    .ok_or(BAD)?;
                if events.iter().any(|v| {
                    !matches!(
                        v.as_str(),
                        Some("lead.created" | "deal.created" | "deal.stage_changed")
                    )
                }) {
                    return Err(BAD.into());
                }
                let active = i64::from(config["active"].as_bool().ok_or(BAD)?);
                let secret = auth::session_token()?;
                let id = if let Some(raw) = path.get(1) {
                    let id = identifier(raw)?;
                    query("UPDATE webhook_endpoints SET name=$1,url=$2,events_json=$3::jsonb,active=$4 WHERE id=$5").bind(name).bind(url).bind(config["events"].to_string()).bind(active).bind(id).execute(&mut *db).await?;
                    id
                } else {
                    status = 201;
                    query_scalar("INSERT INTO webhook_endpoints(name,url,events_json,active,secret) SELECT $1,$2,$3::jsonb,$4,$5 WHERE (SELECT count(*) FROM webhook_endpoints)<20 RETURNING id").bind(name).bind(url).bind(config["events"].to_string()).bind(active).bind(&secret).fetch_optional(&mut *db).await?.ok_or(BAD)?
                };
                let mut v = json!({"id":id,"name":name,"url":url,"events":events,"active":active});
                if status == 201 {
                    v["secret"] = json!(secret)
                }
                v
            }
            (&Method::DELETE, ["webhooks", hook]) => {
                query("DELETE FROM webhook_endpoints WHERE id=$1 AND NOT EXISTS(SELECT FROM integration_links WHERE webhook_endpoint_id=$1) RETURNING id").bind(identifier(hook)?).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
                json!({"ok":true})
            }
            (&Method::POST, ["webhooks", hook, "rotate-secret"]) => {
                let secret = auth::session_token()?;
                query("UPDATE webhook_endpoints SET secret=$1 WHERE id=$2 AND NOT EXISTS(SELECT FROM integration_links WHERE webhook_endpoint_id=$2 AND hosted_id IS NOT NULL) RETURNING id")
                    .bind(&secret)
                    .bind(identifier(hook)?)
                    .fetch_optional(&mut *db)
                    .await?
                    .ok_or(MISSING)?;
                json!({"secret":secret})
            }
            (&Method::POST, ["webhooks", hook, "test"]) => {
                let id:i64=query_scalar("WITH event AS (INSERT INTO webhook_events(event_type,payload_json) VALUES('test.ping',jsonb_build_object('message','CRM 67 webhook test')) RETURNING id) INSERT INTO webhook_deliveries(endpoint_id,event_id,crm67_managed) SELECT w.id,e.id,true FROM webhook_endpoints w CROSS JOIN event e WHERE w.id=$1 AND w.active=1 RETURNING id").bind(identifier(hook)?).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
                status = 202;
                json!({"delivery_id":id})
            }
            (&Method::POST, ["webhooks", hook, "deliveries", delivery, "retry"]) => {
                query("UPDATE webhook_deliveries SET status='pending',attempts=0,next_attempt_at=0,locked_until=NULL,last_error='',response_status=NULL WHERE id=$1 AND endpoint_id=$2 AND status='failed' AND crm67_managed RETURNING id").bind(identifier(delivery)?).bind(identifier(hook)?).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
                json!({"ok":true})
            }
            _ => return Err(MISSING.into()),
        };
        r.tx.commit().await?;
        Ok((status, result))
    }

    pub async fn claim_hook(&self) -> Result<Option<String>> {
        let raw=query_scalar("WITH expired AS (
          UPDATE webhook_deliveries d SET status='failed',last_error='Истекло время запроса звонка',locked_until=NULL
          FROM webhook_events e WHERE d.event_id=e.id AND d.crm67_managed AND d.status='pending'
          AND e.event_type='call.requested' AND coalesce(d.locked_until,0)<$1
          AND coalesce((e.payload_json->>'expires_at')::timestamptz,'-infinity')<=now()
        ), candidate AS (
          SELECT d.id FROM webhook_deliveries d JOIN webhook_endpoints w ON w.id=d.endpoint_id
          JOIN webhook_events e ON e.id=d.event_id
          WHERE CASE WHEN e.event_type='call.requested' THEN (e.payload_json->>'expires_at')::timestamptz>now() ELSE true END
          AND d.crm67_managed AND d.status='pending' AND w.active=1 AND d.next_attempt_at<=$1 AND coalesce(d.locked_until,0)<$1
          ORDER BY d.next_attempt_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED
        ), claimed AS (
          UPDATE webhook_deliveries d SET locked_until=$1+30000::bigint,attempts=attempts+1 FROM candidate c WHERE d.id=c.id RETURNING d.*
        )
        SELECT jsonb_build_object('id',d.id,'event_id',e.id,'attempts',d.attempts,'url',w.url,'secret',w.secret,'event_type',e.event_type,'payload',e.payload_json::text,'created_at',e.created_at)::text
        FROM claimed d JOIN webhook_endpoints w ON w.id=d.endpoint_id JOIN webhook_events e ON e.id=d.event_id")
        .bind(now()).fetch_optional(&self.pool).await?;
        Ok(raw)
    }
    pub async fn finish_hook(
        &self,
        id: i64,
        attempt: i64,
        status: Option<u16>,
        error: &str,
    ) -> Result<()> {
        let state = if error.is_empty() {
            "delivered"
        } else if attempt >= 5 {
            "failed"
        } else {
            "pending"
        };
        let wait = match attempt {
            1 => 5000,
            2 => 30000,
            3 => 120000,
            _ => 600000,
        };
        query("WITH finished AS (UPDATE webhook_deliveries SET status=$3,response_status=$4,last_error=$5,locked_until=NULL,next_attempt_at=$6,
        delivered_at=CASE WHEN $3='delivered' THEN to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') END
        WHERE id=$1 AND attempts=$2 AND status='pending' AND crm67_managed RETURNING endpoint_id,event_id,status)
        UPDATE deal_communications c SET status='failed',error_text=$5
        FROM finished f JOIN webhook_events e ON e.id=f.event_id JOIN integration_links l ON l.webhook_endpoint_id=f.endpoint_id
        WHERE f.status='failed' AND e.event_type='message.send' AND c.integration_id=l.id
        AND c.id::text=e.payload_json->>'id' AND c.status='pending' AND c.direction='outgoing' AND c.kind IN ('message','email')").bind(id).bind(attempt).bind(state).bind(status.map(i64::from)).bind(error).bind(now()+wait).execute(&self.pool).await?;
        Ok(())
    }
}
