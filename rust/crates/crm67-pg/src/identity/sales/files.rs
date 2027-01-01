// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

pub struct Upload<'a> {
    pub name: &'a str,
    pub mime: &'a str,
    pub bytes: i64,
    pub stored: &'a str,
}
fn parent(s: &str) -> Result<Kind> {
    Ok(match s {
        "deal" => Kind::Deal,
        "contact" => Kind::Contact,
        "company" => Kind::Company,
        _ => return Err("Запись не найдена".into()),
    })
}
impl Accounts {
    // Preflight before reading the body, repeat under a fresh authorization snapshot after disk I/O.
    pub async fn upload(
        &self,
        h: &HeaderMap,
        entity: &str,
        id: i64,
        file: Option<Upload<'_>>,
    ) -> Result<i64> {
        let kind = parent(entity)?;
        let route = Declaration::need(&[
            FILES_UPLOAD,
            if kind == Kind::Deal {
                DEALS_EDIT
            } else {
                CONTACTS_EDIT
            },
        ])
        .with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/attachments", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        if r.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        let Some(f) = file else { return Ok(0) };
        let n=query_scalar("INSERT INTO attachments(entity_type,entity_id,user_id,filename,mime_type,byte_size,stored_name) VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id")
            .bind(entity).bind(id).bind(me).bind(f.name).bind(f.mime).bind(f.bytes).bind(f.stored).fetch_one(&mut *r.tx).await?;
        let event = format!("Прикреплён файл «{}»", f.name);
        if kind == Kind::Deal {
            query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                .bind(id)
                .bind(me)
                .bind(event)
                .execute(&mut *r.tx)
                .await?;
        } else {
            query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) VALUES($1,$2,$3,$4)").bind(entity).bind(id).bind(me).bind(event).execute(&mut *r.tx).await?;
        }
        r.tx.commit().await?;
        Ok(n)
    }
    pub async fn download(&self, h: &HeaderMap, id: i64) -> Result<(String, String, String)> {
        let route = Declaration::need(&[SEE_FILES]).with_handler(());
        let mut r = self
            .request(h, &Method::GET, "/api/attachments", "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        let (entity,n,name,mime,stored):(String,i64,String,String,String)=query_as("SELECT entity_type,entity_id,filename,mime_type,stored_name FROM attachments WHERE id=$1")
            .bind(id).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
        if r.sales_rows(parent(&entity)?, 0, 1, Some(n))
            .await?
            .is_empty()
        {
            return Err("Запись не найдена".into());
        }
        Ok((name, mime, stored))
    }
}
impl Request {
    pub(super) async fn files(&mut self, kind: Kind, id: i64) -> Result<Value> {
        if !self.user().is_some_and(|u| can(u, SEE_FILES)) {
            return Ok(json!([]));
        }
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(a)-'stored_name' ORDER BY id DESC),'[]')::text FROM attachments a WHERE entity_type=$1 AND entity_id=$2").bind(kind.names().1).bind(id).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
    pub(super) async fn attachment_ids(
        &mut self,
        parent: Option<(Kind, i64)>,
        list: &Value,
    ) -> Result<Value> {
        let err = "Проверьте вложения";
        if list.is_null() {
            return Ok(json!([]));
        }
        let mut ids = Vec::new();
        for v in list.as_array().filter(|a| a.len() <= 10).ok_or(err)? {
            let id = v.as_i64().ok_or(err)?;
            if !ids.contains(&id) {
                ids.push(id)
            }
        }
        if !ids.is_empty() {
            let (kind, id) = parent.ok_or(err)?;
            if !self.user().is_some_and(|u| can(u, SEE_FILES))
                || self.sales_rows(kind, 0, 1, Some(id)).await?.is_empty()
            {
                return Err("Нет прав".into());
            }
            let count:i64=query_scalar("SELECT count(*) FROM attachments WHERE entity_type=$1 AND entity_id=$2 AND id=ANY($3)").bind(kind.names().1).bind(id).bind(&ids).fetch_one(&mut *self.tx).await?;
            if count != ids.len() as i64 {
                return Err(err.into());
            }
        }
        Ok(json!(ids))
    }
}
pub(super) fn expand(row: &mut Value, files: &Value) {
    let ids = row
        .as_object_mut()
        .and_then(|r| r.remove("attachments_json"))
        .unwrap_or_default();
    row["attachments"] = Value::Array(
        ids.as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| files.as_array()?.iter().find(|f| f["id"] == *id).cloned())
            .collect(),
    );
}

impl Request {
    pub(super) async fn signed_files(
        &mut self,
        deal: Option<i64>,
        row: &mut Value,
        ids: &Value,
    ) -> Result<Value> {
        if ids == &json!([]) {
            return Ok(json!([]));
        }
        if !self
            .user()
            .is_some_and(|u| can(u, FILES_UPLOAD) && can(u, SEE_FILES))
        {
            return Err("Нет прав".into());
        }
        let bad = "Проверьте CRM67_PUBLIC_URL";
        let origin = url::Url::parse(&std::env::var("CRM67_PUBLIC_URL").unwrap_or_default())
            .map_err(|_| bad)?;
        if origin.scheme() != "https"
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(bad.into());
        }
        let origin = origin.as_str().trim_end_matches('/');
        let files = self
            .files(Kind::Deal, deal.ok_or("Проверьте вложения")?)
            .await?;
        row["attachments_json"] = ids.clone();
        expand(row, &files);
        let message = row["id"].as_i64().ok_or("Проверьте сообщение")?;
        let secret:String=query_scalar("INSERT INTO app_settings(key,value) VALUES('comms_file_secret',$1) ON CONFLICT(key) DO UPDATE SET value=coalesce(nullif(app_settings.value,''),excluded.value) RETURNING value")
            .bind(auth::session_token()?).fetch_one(&mut *self.tx).await?;
        let exp = now() / 1000 + 3600;
        let mut links = vec![];
        for f in row["attachments"].as_array().ok_or("Проверьте вложения")? {
            let id = f["id"].as_i64().ok_or("Проверьте вложения")?;
            let sig = crm_core::peers::file_signature(&secret, message, id, exp);
            let url =
                format!("{origin}/api/public/comms-files/{id}?m={message}&exp={exp}&sig={sig}");
            links.push(
                json!({"name":f["filename"],"mime":f["mime_type"],"size":f["byte_size"],"url":url}),
            );
        }
        if links.len() != ids.as_array().ok_or("Проверьте вложения")?.len() {
            return Err("Проверьте вложения".into());
        }
        Ok(Value::Array(links))
    }
}

impl Accounts {
    pub async fn signed_download(
        &self,
        file: i64,
        query: &str,
    ) -> Result<(String, String, String)> {
        let missing = "Запись не найдена";
        let mut params = std::collections::HashMap::new();
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            if params.insert(k, v).is_some() {
                return Err(missing.into());
            }
        }
        let number = |k: &str| {
            params
                .get(k)
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|n| *n > 0)
                .ok_or(missing)
        };
        let message = number("m")?;
        let exp = number("exp")?;
        let sig = params.get("sig").ok_or(missing)?;
        let seconds = now() / 1000;
        if !(seconds..=seconds + 3600).contains(&exp) || sig.len() != 64 {
            return Err(missing.into());
        }
        let secret: String = query_scalar(
            "SELECT value FROM app_settings WHERE key='comms_file_secret' AND value<>''",
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(missing)?;
        if !crm_core::peers::valid_file_signature(&secret, message, file, exp, sig) {
            return Err(missing.into());
        }
        Ok(query_as("SELECT a.filename,a.mime_type,a.stored_name FROM deal_communications c
            JOIN deals d ON d.id=c.deal_id AND d.deleted_at IS NULL
            JOIN attachments a ON a.entity_type='deal' AND a.entity_id=d.id AND a.id=$2
            WHERE c.id=$1 AND c.kind IN ('message','email') AND c.direction='outgoing' AND c.attachments_json @> jsonb_build_array($2::bigint)")
            .bind(message).bind(file).fetch_optional(&self.pool).await?.ok_or(missing)?)
    }
}

pub(super) fn external_view(row: &mut Value, allowed: bool) {
    let raw = row
        .as_object_mut()
        .and_then(|v| v.remove("external_files_json"))
        .unwrap_or_default();
    row["external_files"] = Value::Array(
        raw.as_array()
            .filter(|_| allowed)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(n, f)| json!({"n":n,"name":f["name"],"mime":f["mime"],"size":f["size"]}))
            .collect(),
    );
}

impl Accounts {
    pub async fn communication_media(
        &self,
        h: &HeaderMap,
        id: i64,
        index: Option<i32>,
    ) -> Result<(i64, String, String, String)> {
        let missing = "Запись не найдена";
        let route = Declaration::need(&[SEE_NOTES, SEE_CONTACT_DETAILS]).with_handler(());
        let mut r = self
            .request(h, &Method::GET, "/api/communications", "local", &route)
            .await?;
        if let Err(e) = &r.authentication().outcome {
            return Err(if e.status == 401 {
                "Нужен вход"
            } else {
                "Нет прав"
            }
            .into());
        }
        let u = r.user().ok_or("Нет прав")?;
        if index.is_some() && !can(u, SEE_FILES) {
            return Err(missing.into());
        }
        let actor = u.id;
        let (deal,lead,chat,url,name,mime):(Option<i64>,Option<i64>,Option<i64>,Option<String>,String,String)=query_as(
            "SELECT deal_id,inbox_lead_id,chat_id, CASE WHEN $2::int IS NULL THEN recording_url ELSE external_files_json->$2->>'url' END,
            coalesce(external_files_json->$2->>'name',''),coalesce(external_files_json->$2->>'mime','')
            FROM deal_communications WHERE id=$1")
            .bind(id).bind(index).fetch_optional(&mut *r.tx).await?.ok_or(missing)?;
        if let Some(d) = deal {
            r.require_visible(Kind::Deal, d).await?;
        } else if let Some(l) = lead {
            r.dialog_scope("inbox", l).await?;
        } else if let Some(c) = chat {
            r.dialog_scope("chats", c).await?;
        } else {
            return Err(missing.into());
        }
        let mut url = url;
        if let Some(n) = index {
            let resource:Option<(String,String,String,String)>=query_as("SELECT l.hosted_id,w.url,w.secret,c.external_files_json->$2::int->>'hosted_file' FROM deal_communications c
              JOIN integration_links l ON l.id=c.integration_id JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id
              WHERE c.id=$1 AND l.hosted_id IS NOT NULL AND l.active=1 AND w.active=1 AND c.external_files_json->$2::int->>'hosted_file' IS NOT NULL")
                .bind(id).bind(n).fetch_optional(&mut *r.tx).await?;
            if let Some((binding, base, secret, file)) = resource {
                if !bridge::file_id(&file) {
                    return Err(missing.into());
                }
                let exp = now() / 1000 + 300;
                let data = format!("crm67-file\n{binding}\n{file}\n{exp}");
                let sig: String = auth::hmac_sha256(secret.as_bytes(), data.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                url = Some(format!(
                    "{}/files/{file}?expires={exp}&signature={sig}",
                    base.trim_end_matches('/')
                ));
            }
        }
        Ok((
            actor,
            url.filter(|s| crm_core::egress::media_url(s))
                .ok_or(missing)?,
            name,
            mime.to_lowercase(),
        ))
    }
}
