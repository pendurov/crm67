// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use sqlx_postgres::PgConnection;

async fn issue(db: &mut PgConnection, name: &str) -> Result<(i64, String)> {
    let token = format!("tcrm_{}", auth::url_token()?);
    let id=query_scalar("INSERT INTO api_keys(name,prefix,token_hash,scopes_json,kind) VALUES($1,$2,$3,'[\"comms:write\"]','integration') RETURNING id")
        .bind(name).bind(&token[..12]).bind(auth::hash(&token)).fetch_one(db).await?;
    Ok((id, token))
}

pub(super) async fn handle(
    db: &mut PgConnection,
    m: &Method,
    parts: &[&str],
    b: &Value,
) -> Result<(u16, Value)> {
    if m == Method::GET && parts.is_empty() {
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY id),'[]')::text FROM (
        SELECT l.id,l.name,l.kind,l.channels_json AS channels,l.pipeline_id,l.missed_task,l.active,l.created_at,
        l.mailbox,l.mail_owner_id AS owner_id,l.mail_personal=1 AS personal,l.mail_inbox=1 AS inbox_unknown,
        l.daily_limit,CASE WHEN l.daily_limit IS NOT NULL THEN greatest(0,l.daily_limit-coalesce(d.sent,0)) END AS remaining,
        l.webhook_endpoint_id,w.url,k.prefix AS key_prefix,k.revoked_at AS key_revoked_at,k.last_used_at,
        ARRAY(SELECT user_id FROM messenger_senders WHERE integration_id=l.id ORDER BY user_id) sender_ids
        FROM integration_links l LEFT JOIN api_keys k ON l.api_key_id=k.id
        LEFT JOIN webhook_endpoints w ON l.webhook_endpoint_id=w.id
        LEFT JOIN messenger_daily d ON d.integration_id=l.id AND d.day=to_char(now() AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') WHERE l.hosted_id IS NULL) t").fetch_one(db).await?;
        return Ok((200, serde_json::from_str(&raw)?));
    }
    configure(db, m, parts, b, None).await
}
pub(super) async fn configure(
    db: &mut PgConnection,
    m: &Method,
    parts: &[&str],
    b: &Value,
    hosted: Option<&str>,
) -> Result<(u16, Value)> {
    let mut data = b.clone();
    let mut out = json!({"ok":true});
    let mut target = None;
    if !parts.is_empty() {
        let id = identifier(parts[0])?;
        let (record,key,hook):(String,Option<i64>,Option<i64>)=query_as("SELECT (to_jsonb(l)||jsonb_build_object('channels',channels_json,'url',w.url,'sender_ids',ARRAY(SELECT user_id FROM messenger_senders WHERE integration_id=l.id)))::text,l.api_key_id,l.webhook_endpoint_id FROM integration_links l LEFT JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id WHERE l.id=$1 AND hosted_id IS NOT DISTINCT FROM $2 FOR UPDATE OF l")
            .bind(id).bind(hosted).fetch_optional(&mut *db).await?.ok_or(MISSING)?;
        let old: Value = serde_json::from_str(&record)?;
        if (m == Method::DELETE && parts.len() == 1)
            || (m == Method::POST && parts.get(1) == Some(&"rotate-key") && parts.len() == 2)
        {
            query("UPDATE api_keys SET revoked_at=now() WHERE id=$1 AND kind='integration'")
                .bind(key)
                .execute(&mut *db)
                .await?;
            if m == Method::DELETE {
                query("DELETE FROM integration_links WHERE id=$1")
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
                query("DELETE FROM webhook_endpoints WHERE id=$1")
                    .bind(hook)
                    .execute(&mut *db)
                    .await?;
            } else {
                let (kid, token) = issue(db, label(&old)?).await?;
                query("UPDATE integration_links SET api_key_id=$1 WHERE id=$2")
                    .bind(kid)
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
                out["token"] = json!(token);
            }
            return Ok((200, out));
        }
        if m != Method::PATCH || parts.len() != 1 {
            return Err(MISSING.into());
        }
        let mut config = old.clone();
        config["personal"] = json!(old["mail_personal"] == 1);
        config["owner_id"] = old["mail_owner_id"].clone();
        config["inbox_unknown"] = json!(old["mail_inbox"] == 1);
        config
            .as_object_mut()
            .ok_or(BAD)?
            .extend(b.as_object().ok_or(BAD)?.clone());
        config["kind"] = old["kind"].clone();
        data = config;
        target = Some((id, hook.ok_or(BAD)?, old["url"] != data["url"]));
    } else if m != Method::POST {
        return Err(MISSING.into());
    }
    let name = label(&data)?;
    let url = data["url"]
        .as_str()
        .map(str::trim)
        .filter(|s| crm_core::egress::allowed_url(s))
        .ok_or(BAD)?;
    let kind = data["kind"].as_str().ok_or(BAD)?;
    let events = match kind {
        "messaging" | "mail" => json!(["message.send"]),
        "telephony" => json!(["call.requested"]),
        _ => return Err(BAD.into()),
    };
    let pipe = data["pipeline_id"].as_i64().ok_or(BAD)?;
    if !query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM pipelines WHERE id=$1 AND archived_at IS NULL)",
    )
    .bind(pipe)
    .fetch_one(&mut *db)
    .await?
    {
        return Err(BAD.into());
    }
    let active = i64::from(data["active"] != false && data["active"] != 0);
    let missed = i64::from(data["missed_task"] != false && data["missed_task"] != 0);
    let channels = if kind == "messaging" {
        let items = data["channels"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 50)
            .ok_or(BAD)?;
        let mut codes = std::collections::HashSet::new();
        for item in items {
            let code = item["code"].as_str().ok_or(BAD)?;
            if code == "email"
                || !(1..=32).contains(&code.len())
                || !code
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
                || !codes.insert(code)
                || item["title"]
                    .as_str()
                    .is_none_or(|s| s.trim().is_empty() || s.len() > 500)
            {
                return Err(BAD.into());
            }
        }
        json!(items)
    } else {
        json!([])
    };
    let daily = if data["daily_limit"].is_null() {
        None
    } else {
        Some(data["daily_limit"].as_i64().filter(|v| *v > 0).ok_or(BAD)?)
    };
    let secret = auth::session_token()?;
    let id = if let Some((id, hook, changed)) = target {
        if changed {
            if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM webhook_deliveries WHERE endpoint_id=$1 AND status='pending')").bind(hook).fetch_one(&mut *db).await?{return Err("Проверьте очередь перед сменой адреса".into())}
            out["secret"] = json!(secret);
        }
        query("UPDATE webhook_endpoints SET name=$2,url=$3,active=$4,secret=CASE WHEN $5 THEN $6 ELSE secret END WHERE id=$1").bind(hook).bind(name).bind(url).bind(active).bind(changed).bind(&secret).execute(&mut *db).await?;
        query("UPDATE integration_links SET name=$2,pipeline_id=$3,active=$4,missed_task=$5,channels_json=$6::jsonb,daily_limit=$7 WHERE id=$1")
            .bind(id).bind(name).bind(pipe).bind(active).bind(missed).bind(channels.to_string()).bind(daily).execute(&mut *db).await?;
        id
    } else {
        let (key, token) = issue(db, name).await?;
        let hook:i64=query_scalar("INSERT INTO webhook_endpoints(name,url,secret,events_json,active) VALUES($1,$2,$3,$4::jsonb,$5) RETURNING id").bind(name).bind(url).bind(&secret).bind(events.to_string()).bind(active).fetch_one(&mut *db).await?;
        out = json!({"secret":secret,"token":token});
        query_scalar("INSERT INTO integration_links(name,kind,channels_json,pipeline_id,missed_task,active,webhook_endpoint_id,api_key_id,daily_limit) VALUES($1,$2,$3::jsonb,$4,$5,$6,$7,$8,$9) RETURNING id")
           .bind(name).bind(kind).bind(channels.to_string()).bind(pipe).bind(missed).bind(active).bind(hook).bind(key).bind(daily).fetch_one(&mut *db).await?
    };
    if kind == "mail" {
        let address = data["mailbox"].as_str().ok_or(BAD)?.trim().to_lowercase();
        if !crm_core::letters::is_address(&address) || address.chars().any(char::is_control) {
            return Err("Проверьте адрес ящика".into());
        }
        let flag = |name: &str, default: bool| {
            data.get(name)
                .map_or(Some(default), Value::as_bool)
                .ok_or(BAD)
        };
        let personal = flag("personal", false)?;
        let inbox = flag("inbox_unknown", true)? && !personal;
        let owner = if personal {
            let user = data["owner_id"].as_i64().ok_or(BAD)?;
            if !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND u.disabled_at IS NULL AND r.kind<>'guest' AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())))")
                .bind(user).fetch_one(&mut *db).await?{return Err(BAD.into())}
            Some(user)
        } else {
            None
        };
        query("UPDATE integration_links SET mailbox=$2,mail_personal=$3,mail_owner_id=$4,mail_inbox=$5 WHERE id=$1")
            .bind(id).bind(address).bind(i64::from(personal)).bind(owner).bind(i64::from(inbox)).execute(&mut *db).await?;
    }
    query("DELETE FROM messenger_senders WHERE integration_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    if kind == "messaging"
        && let Some(list) = data.get("sender_ids")
    {
        for value in list.as_array().ok_or(BAD)? {
            query("INSERT INTO messenger_senders(integration_id,user_id) SELECT $1,u.id FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$2 AND r.kind<>'guest' ON CONFLICT DO NOTHING RETURNING user_id")
            .bind(id).bind(value.as_i64().ok_or(BAD)?).fetch_optional(&mut *db).await?.ok_or(BAD)?;
        }
    }
    out["id"] = json!(id);
    Ok((if target.is_some() { 200 } else { 201 }, out))
}
