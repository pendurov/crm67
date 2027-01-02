// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use sqlx_postgres::PgConnection;

const CHANNELS: [(&str, &str); 8] = [
    ("website", "Сайт"),
    ("telegram", "Telegram"),
    ("wwchat", "WWChat"),
    ("max", "MAX"),
    ("avito", "Avito"),
    ("instagram", "Instagram"),
    ("facebook", "Facebook"),
    ("whatsapp", "WhatsApp"),
];

fn credential(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub(super) async fn handle(
    db: &mut PgConnection,
    m: &Method,
    parts: &[&str],
    b: &Value,
) -> Result<Value> {
    let list = m == Method::GET && parts.is_empty();
    if !list && (m != Method::POST || parts.len() != 1) {
        return Err(MISSING.into());
    }
    let mut result = apply(db, m, parts, b, &manifest()?).await?;
    if list
        && let Some(items) = result.as_array_mut()
        && items.iter().any(|s| s["provider"] == "helpteo")
    {
        // The general staff directory can omit access data. null = all pipelines, [] = none.
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object(
            'id',u.id,'name',u.name,'pipeline_ids',CASE WHEN r.pipeline_scope='assigned' THEN
            ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id) END)
            ORDER BY u.name,u.id),'[]')::text
            FROM users u JOIN roles r ON r.id=u.role_id WHERE r.kind<>'guest' AND u.disabled_at IS NULL
            AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now()))").fetch_one(&mut *db).await?;
        let owners: Value = serde_json::from_str(&raw)?;
        for service in items.iter_mut().filter(|s| s["provider"] == "helpteo") {
            service["owners"] = owners.clone();
        }
    }
    Ok(result)
}

fn manifest() -> Result<Vec<Value>> {
    let entries: Vec<Value> = match std::env::var("CRM67_CONNECTIONS_FILE") {
        Ok(path) => {
            serde_json::from_slice(&std::fs::read(path).map_err(|_| BAD)?).map_err(|_| BAD)?
        }
        Err(_) => vec![],
    };
    Ok(entries)
}

async fn apply(
    db: &mut PgConnection,
    m: &Method,
    parts: &[&str],
    b: &Value,
    entries: &[Value],
) -> Result<Value> {
    let list = m == Method::GET;
    if !list {
        query("SELECT pg_advisory_xact_lock(670015)")
            .execute(&mut *db)
            .await?;
    }
    let mut result = vec![];
    let mut ids = std::collections::HashSet::new();
    let mut tokens = std::collections::HashSet::new();
    for item in entries {
        let id = item["id"].as_str().ok_or(BAD)?;
        let token = item["token"].as_str().ok_or(BAD)?;
        let secret = item["secret"].as_str().ok_or(BAD)?;
        if !(1..=100).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || !ids.insert(id)
            || !token.strip_prefix("tcrm_").is_some_and(credential)
            || !credential(secret)
            || !tokens.insert(&token[5..])
            || !tokens.insert(secret)
        {
            return Err(BAD.into());
        }
    }
    for item in entries {
        let id = item["id"].as_str().ok_or(BAD)?;
        if !list && parts[0] != id {
            continue;
        }
        let mail = item["provider"] == "mail67";
        let mut channels = vec![];
        let name = if mail {
            item["mailbox"]
                .as_str()
                .filter(|v| crm_core::letters::is_address(v))
                .ok_or(BAD)?
        } else if item["provider"] == "helpteo" {
            let cached: Option<Vec<String>> = query_scalar(
                "SELECT codes FROM helpteo_channels WHERE hosted_id=$1 AND endpoint=$2",
            )
            .bind(id)
            .bind(item["url"].as_str())
            .fetch_optional(&mut *db)
            .await?;
            let codes = cached
                .map(|v| json!(v))
                .unwrap_or_else(|| item["channels"].clone());
            for code in codes.as_array().ok_or(BAD)? {
                let (_, title) = CHANNELS.iter().find(|(k, _)| code == k).ok_or(BAD)?;
                channels.push(json!({"code":code,"title":title}));
            }
            "Helpteo"
        } else {
            return Err(BAD.into());
        };
        let old:Option<(i64,String)>=query_as("SELECT id,jsonb_build_object('active',active=1,'pipeline_id',pipeline_id,'personal',mail_personal=1,'owner_id',coalesce(helpteo_owner_id,mail_owner_id),'inbox_unknown',mail_inbox=1,'mailbox',mailbox,'kind',kind)::text FROM integration_links WHERE hosted_id=$1").bind(id).fetch_optional(&mut *db).await?;
        let state: Value = old
            .as_ref()
            .map(|(_, s)| serde_json::from_str(s))
            .transpose()?
            .unwrap_or(Value::Null);
        let kind = if mail { "mail" } else { "messaging" };
        if !state.is_null()
            && (state["kind"] != kind || (mail && state["mailbox"] != name.to_lowercase()))
        {
            return Err(BAD.into());
        }
        if list {
            result.push(json!({"id":id,"provider":item["provider"],"name":name,"channels":channels,"state":state}));
            continue;
        }
        let active = b["active"].as_bool().ok_or(BAD)?;
        if active && std::env::var("CRM67_WEBHOOKS").as_deref() != Ok("1") {
            return Err("Отправка сообщений отключена на сервере".into());
        }
        if !active {
            let (link, _) = old.ok_or(MISSING)?;
            query("UPDATE webhook_endpoints SET active=0 WHERE id=(SELECT webhook_endpoint_id FROM integration_links WHERE id=$1)").bind(link).execute(&mut *db).await?;
            query("UPDATE integration_links SET active=0,hosted_paused=true WHERE id=$1")
                .bind(link)
                .execute(&mut *db)
                .await?;
            return Ok(json!({"ok":true}));
        }
        let mut owner = None;
        if !mail && !b["owner_id"].is_null() {
            let uid = b["owner_id"].as_i64().ok_or(BAD)?;
            if !query_scalar::<_, bool>("SELECT crm67_helpteo_owner($1,$2) IS NOT NULL")
                .bind(uid)
                .bind(b["pipeline_id"].as_i64())
                .fetch_one(&mut *db)
                .await?
            {
                return Err(BAD.into());
            }
            owner = Some(uid);
        }
        let config = json!({"name":name,"kind":kind,"channels":channels,"url":item["url"],"mailbox":name,"personal":b["personal"].as_bool().unwrap_or(false),"owner_id":b["owner_id"],"inbox_unknown":b["inbox_unknown"].as_bool().unwrap_or(true),"pipeline_id":b["pipeline_id"],"active":true});
        let saved = if let Some((link, _)) = old {
            links::configure(db, &Method::PATCH, &[&link.to_string()], &config, Some(id)).await?
        } else {
            links::configure(db, &Method::POST, &[], &config, Some(id)).await?
        };
        let link = saved.1["id"].as_i64().ok_or(BAD)?;
        let (key,hook):(i64,i64)=query_as("UPDATE integration_links SET hosted_id=$1,hosted_paused=false,helpteo_owner_id=$3 WHERE id=$2 RETURNING api_key_id,webhook_endpoint_id").bind(id).bind(link).bind(owner).fetch_one(&mut *db).await?;
        let token = item["token"].as_str().ok_or(BAD)?;
        query("UPDATE api_keys SET token_hash=$1,prefix=$2 WHERE id=$3")
            .bind(auth::hash(token))
            .bind(&token[..12])
            .bind(key)
            .execute(&mut *db)
            .await?;
        query("UPDATE webhook_endpoints SET secret=$1 WHERE id=$2")
            .bind(item["secret"].as_str())
            .bind(hook)
            .execute(&mut *db)
            .await?;
        return Ok(json!({"ok":true}));
    }
    if !list {
        return Err(MISSING.into());
    }
    Ok(json!(result))
}

impl Accounts {
    // Автоматически подключаем только согласованный в панели общий ящик.
    pub async fn sync_hosted(&self) -> Result<()> {
        let entries = manifest()?;
        let mut tx = self.pool.begin().await?;
        query("SELECT pg_advisory_xact_lock(670015)")
            .execute(&mut *tx)
            .await?;
        Self::reconcile(&mut tx, &entries, None).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn helpteo_target(&self, h: &HeaderMap, id: &str) -> Result<(String, String)> {
        let req = self.integration_request(h, &Method::POST).await?;
        req.tx.commit().await?;
        target(id, &manifest()?)
    }

    pub async fn sync_helpteo(&self, id: &str, url: &str, codes: Vec<String>) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        query("SELECT pg_advisory_xact_lock(670015)")
            .execute(&mut *tx)
            .await?;
        let entries = manifest()?;
        if target(id, &entries)?.0 != url {
            return Err(MISSING.into());
        }
        let endpoint = url.strip_suffix("/channels").ok_or(BAD)?;
        let changed=query("INSERT INTO helpteo_channels(hosted_id,endpoint,codes) VALUES($1,$2,$3)
        ON CONFLICT(hosted_id) DO UPDATE SET endpoint=excluded.endpoint,codes=excluded.codes
        WHERE (helpteo_channels.endpoint, helpteo_channels.codes) IS DISTINCT FROM (excluded.endpoint,excluded.codes)")
        .bind(id).bind(endpoint).bind(codes).execute(&mut *tx).await?;
        if changed.rows_affected() > 0 {
            Self::reconcile(&mut tx, &entries, Some(id)).await?
        }
        tx.commit().await?;
        Ok(())
    }

    async fn reconcile(tx: &mut PgConnection, entries: &[Value], only: Option<&str>) -> Result<()> {
        let list = apply(tx, &Method::GET, &[], &Value::Null, entries).await?;
        let mut active = Vec::new();
        if std::env::var("CRM67_WEBHOOKS").as_deref() == Ok("1") {
            let paused:Vec<String>=query_scalar("SELECT hosted_id FROM integration_links WHERE hosted_id IS NOT NULL AND hosted_paused")
                .fetch_all(&mut *tx).await?;
            for (service, entry) in list.as_array().ok_or(BAD)?.iter().zip(entries) {
                let id = service["id"].as_str().ok_or(BAD)?;
                let helpteo = service["provider"] == "helpteo";
                if only.is_some_and(|v| v != id)
                    || paused.iter().any(|v| v == id)
                    || (helpteo && service["channels"] == json!([]))
                {
                    continue;
                }
                let mut config = service["state"].clone();
                if config.is_null() {
                    if !helpteo && entry["auto_connect"] != true {
                        continue;
                    }
                    let pipe:Option<i64>=query_scalar("SELECT id FROM pipelines WHERE archived_at IS NULL ORDER BY sort_order,id LIMIT 1").fetch_optional(&mut *tx).await?;
                    let Some(pipe) = pipe else { continue };
                    config = json!({"pipeline_id":pipe});
                }
                if helpteo && !config["owner_id"].is_null() {
                    let owner: Option<i64> = query_scalar("SELECT crm67_helpteo_owner($1,$2)")
                        .bind(config["owner_id"].as_i64())
                        .bind(config["pipeline_id"].as_i64())
                        .fetch_one(&mut *tx)
                        .await?;
                    config["owner_id"] = json!(owner);
                }
                config["active"] = json!(true);
                if !query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pipelines WHERE archived_at IS NULL AND id=$1)",
                )
                .bind(config["pipeline_id"].as_i64())
                .fetch_one(&mut *tx)
                .await?
                {
                    continue;
                }
                if config["personal"]==true && !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND u.disabled_at IS NULL AND r.kind<>'guest' AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())))").bind(config["owner_id"].as_i64()).fetch_one(&mut *tx).await?{continue}
                apply(tx, &Method::POST, &[id], &config, entries).await?;
                active.push(id.to_owned());
            }
        }
        query("WITH disabled AS (UPDATE integration_links SET active=0 WHERE hosted_id IS NOT NULL AND ($2::text IS NULL OR hosted_id=$2) AND NOT hosted_id=ANY($1) RETURNING webhook_endpoint_id) UPDATE webhook_endpoints SET active=0 WHERE id IN (SELECT webhook_endpoint_id FROM disabled)").bind(active).bind(only).execute(&mut *tx).await?;

        Ok(())
    }
}

fn target(id: &str, entries: &[Value]) -> Result<(String, String)> {
    let item = entries
        .iter()
        .find(|e| e["provider"] == "helpteo" && e["id"] == id)
        .ok_or(MISSING)?;
    let url = item["url"]
        .as_str()
        .filter(|s| !s.contains(['?', '#']))
        .ok_or(BAD)?;
    let secret = item["secret"]
        .as_str()
        .filter(|s| credential(s))
        .ok_or(BAD)?;
    Ok((format!("{url}/channels"), secret.to_owned()))
}
