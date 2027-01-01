// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use inbox::field;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
const MISSING: &str = "Форма не найдена";
type Windows = HashMap<(String, i64), Vec<i64>>;
static WINDOWS: LazyLock<Mutex<Windows>> = LazyLock::new(|| Mutex::new(HashMap::new()));
fn take(ip: &str, id: i64, now: i64) -> Result<()> {
    let mut map = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= 10000 {
        map.retain(|_, times| times.iter().any(|&t| now - t < 60000));
        if map.len() >= 10000 {
            return Err("Слишком много отправок".into());
        }
    }
    let window = map.entry((ip.to_owned(), id)).or_default();
    window.retain(|&t| now - t < 60000);
    if window.len() >= 20 {
        return Err("Слишком много отправок".into());
    }
    window.push(now);
    Ok(())
}
impl Request {
    pub async fn forms(&mut self, pipe: i64) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SETTINGS_PIPELINES)
            || u.pipeline_ids
                .as_ref()
                .is_some_and(|ids| !ids.contains(&pipe))
        {
            return Err("Нет прав".into());
        }
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(f) ORDER BY id DESC),'[]')::text FROM lead_forms f WHERE pipeline_id=$1").bind(pipe).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}
impl Accounts {
    pub async fn edit_form(
        &self,
        h: &HeaderMap,
        pipe: Option<i64>,
        id: Option<i64>,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/forms", "local", &route)
            .await?;
        let pid = if let Some(id) = id {
            query_scalar("SELECT pipeline_id FROM lead_forms WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *r.tx)
                .await?
                .ok_or(MISSING)?
        } else {
            pipe.ok_or(MISSING)?
        };
        if !r.pipelines().await?.iter().any(|(n, _)| *n == pid) {
            return Err(MISSING.into());
        }
        let title = field(b, "title", 120)?;
        if title.is_empty() {
            return Err("Укажите название формы".into());
        }
        let raw: String = if let Some(id) = id {
            let active = b["active"].as_bool().ok_or("Проверьте настройки формы")?;
            query_scalar("UPDATE lead_forms f SET title=$1,active=$2 WHERE id=$3 RETURNING to_jsonb(f)::text").bind(title).bind(i64::from(active)).bind(id).fetch_one(&mut *r.tx).await?
        } else {
            query_scalar("INSERT INTO lead_forms AS f(pipeline_id,title,token) VALUES($1,$2,$3) RETURNING to_jsonb(f)::text").bind(pid).bind(title).bind(&auth::session_token()?[..48]).fetch_one(&mut *r.tx).await?
        };
        r.tx.commit().await?;
        Ok(serde_json::from_str(&raw)?)
    }
    pub async fn public_form(&self, token: &str, ip: &str, body: Option<&Value>) -> Result<Value> {
        if token.is_empty() || token.len() > 256 {
            return Err(MISSING.into());
        }
        let mut tx = self.pool.begin().await?;
        // Serialize submissions for the same form so simultaneous retries find one lead.
        let lock = if body.is_some() { "FOR UPDATE" } else { "" };
        let (id, pipeline, title): (i64, i64, String) = query_as(&format!(
            "SELECT id,pipeline_id,title FROM lead_forms WHERE token=$1 AND active=1 {lock}"
        ))
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(MISSING)?;
        let now = now();
        if body.is_some() {
            take(ip, id, now)?
        }
        let key: Option<String> =
            query_scalar("SELECT value FROM app_settings WHERE key='form_secret' AND value<>''")
                .fetch_optional(&mut *tx)
                .await?;
        let secret=match key{
            Some(key)=>key,
            None=>query_scalar("INSERT INTO app_settings(key,value) VALUES('form_secret',$1) ON CONFLICT(key) DO UPDATE SET value=coalesce(nullif(app_settings.value,''),excluded.value) RETURNING value").bind(auth::session_token()?).fetch_one(&mut *tx).await?
        };
        let Some(b) = body else {
            tx.commit().await?;
            let stamp = format!(
                "{now}.{}",
                auth::form_signature(&secret, token, &now.to_string())
            );
            return Ok(json!({"title":title,"stamp":stamp}));
        };
        if !b.is_object() {
            return Err("Проверьте заявку".into());
        }
        if !field(b, "website_hidden", 10000)?.is_empty() {
            return Ok(json!({"ok":true}));
        }
        let email = field(b, "email", 254)?.to_lowercase();
        let phone = field(b, "phone", 80)?;
        let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        let tail = &digits[digits.len().saturating_sub(10)..];
        let repeat:Option<i64>=query_scalar("SELECT id FROM inbox_leads WHERE form_id=$1 AND status='pending'
            AND created_at>=to_char((now()-interval '10 minutes') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')
            AND (($2<>'' AND crm67_lower(email)=$2) OR (length($3)>=6 AND right(regexp_replace(phone,'[^0-9]','','g'),length($3))=$3)) ORDER BY id DESC LIMIT 1")
            .bind(id).bind(&email).bind(tail).fetch_optional(&mut *tx).await?;
        if let Some(lead) = repeat {
            query("UPDATE inbox_leads SET repeats=repeats+1,last_repeat_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') WHERE id=$1").bind(lead).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(json!({"ok":true,"id":lead}));
        }
        let mut reasons = Vec::new();
        match auth::form_age(&secret, token, field(b, "stamp", 256)?, now) {
            None => reasons.push("без отметки формы"),
            Some(age) if age < 2000 => reasons.push("заполнена быстрее 2 секунд"),
            Some(age) if age > 86400000 => reasons.push("форма открыта больше суток назад"),
            _ => {}
        }
        let flood:bool=query_scalar("SELECT EXISTS(SELECT 1 FROM inbox_leads WHERE form_id=$1 AND created_at>=to_char((now()-interval '1 hour') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') OFFSET 299)").bind(id).fetch_one(&mut *tx).await?;
        if flood {
            reasons.push("больше 300 заявок с формы за час")
        }
        let subject = field(b, "title", 255)?;
        let subject = if subject.is_empty() {
            format!("Заявка: {title}")
        } else {
            subject.to_owned()
        };
        let lead:i64=query_scalar("INSERT INTO inbox_leads(pipeline_id,form_id,title,contact_name,company_name,phone,email,website,source,message,suspicious) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id")
            .bind(pipeline).bind(id).bind(subject).bind(field(b,"contact_name",255)?).bind(field(b,"company_name",255)?).bind(phone).bind(email).bind(field(b,"website",255)?).bind(format!("Форма: {title}")).bind(field(b,"message",10000)?).bind(reasons.join("; ")).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"ok":true,"id":lead}))
    }
}
