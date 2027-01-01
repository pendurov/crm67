// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::access::access_until;
use serde_json::{Value, json};
const DEAD: &str = "Приглашение не действует";
fn enabled() -> Result<()> {
    if std::env::var("TODAY_CRM_GUESTS").as_deref() != Ok("1") {
        return Err(DEAD.into());
    }
    Ok(())
}
// An invite expires if its creator loses delegation, guest rights or pipeline access.
// Recheck this predicate under lock after computing the password hash.
const LIVE:&str="SELECT i.id,i.role_id,i.pipeline_ids_json::text,i.access_json::text
    FROM invites i JOIN roles g ON g.id=i.role_id AND g.kind='guest'
    JOIN users u ON u.id=i.created_by JOIN roles r ON r.id=u.role_id
    AND (r.kind='owner' OR (r.kind='staff' AND r.rights_json ? 'settings.users'
         AND r.deal_scope='all' AND g.rights_json <@ r.rights_json
         AND (r.pipeline_scope='all' OR i.pipeline_ids_json <@ to_jsonb(ARRAY(
            SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id)))))
    WHERE i.token_hash=$1 AND i.accepted_at IS NULL AND i.revoked_at IS NULL
    AND i.expires_at>floor(extract(epoch FROM clock_timestamp()))
    AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>floor(extract(epoch FROM clock_timestamp())))";

impl Request {
    pub async fn invites(&mut self) -> Result<Value> {
        enabled()?;
        let actor = self
            .user()
            .filter(|u| u.rights.iter().any(|r| r == SETTINGS_USERS.code()))
            .ok_or("Нет прав")?;
        let pipes = actor.pipeline_ids.clone();
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(x ORDER BY x.id DESC),'[]')::text FROM (
            SELECT i.id,i.note,i.role_id,r.name role_name,u.name user_name,a.name author_name,
            i.access_json AS access,i.created_at,i.expires_at,i.accepted_at,i.revoked_at,
            CASE WHEN i.accepted_at IS NOT NULL THEN 'accepted' WHEN i.revoked_at IS NOT NULL THEN 'revoked'
            WHEN i.expires_at<=floor(extract(epoch FROM now())) THEN 'expired' ELSE 'active' END status,
            (SELECT coalesce(jsonb_agg(jsonb_build_object('id',p.id,'name',p.name) ORDER BY p.id),'[]')
             FROM pipelines p WHERE i.pipeline_ids_json @> jsonb_build_array(p.id)) pipelines
            FROM invites i JOIN roles r ON r.id=i.role_id LEFT JOIN users u ON u.id=i.user_id LEFT JOIN users a ON a.id=i.created_by
            WHERE $1::bigint[] IS NULL OR i.pipeline_ids_json <@ to_jsonb($1)
            ORDER BY (i.accepted_at IS NULL AND i.revoked_at IS NULL AND i.expires_at>extract(epoch FROM now())) DESC,i.id DESC LIMIT 200) x")
            .bind(pipes).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}
impl Accounts {
    pub async fn create_invite(&self, h: &HeaderMap, b: &Value) -> Result<Value> {
        enabled()?;
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        let role = b["role_id"].as_i64().ok_or("Проверьте роль")?;
        let target = edit.role(role).await?;
        if !target.guest() {
            return Err("Проверьте гостевую роль".into());
        }
        let note = b["note"].as_str().unwrap_or("").trim();
        if note.encode_utf16().count() > 120 {
            return Err("Проверьте примечание".into());
        }
        let mut ids: Vec<i64> =
            serde_json::from_value(b["pipeline_ids"].clone()).map_err(|_| "Проверьте воронки")?;
        ids.sort_unstable();
        ids.dedup();
        edit.assignment(&target, edit.group, &ids)?;
        let count: i64 = query_scalar("SELECT count(*) FROM pipelines WHERE id=ANY($1)")
            .bind(&ids)
            .fetch_one(&mut *edit.tx)
            .await?;
        if ids.is_empty() || count != ids.len() as i64 {
            return Err("Проверьте воронки".into());
        }
        let time = now() / 1000;
        let expires =
            (time + 7 * 86400).min(access_until(&b["access"], time, false)?.unwrap_or(i64::MAX));
        let active:i64=query_scalar("SELECT count(*) FROM invites WHERE accepted_at IS NULL AND revoked_at IS NULL AND expires_at>$1").bind(time).fetch_one(&mut *edit.tx).await?;
        if active >= 100 {
            return Err("Проверьте число активных приглашений".into());
        }
        let token = auth::url_token()?;
        let id=query_scalar("INSERT INTO invites(token_hash,role_id,pipeline_ids_json,access_json,note,created_by,created_at,expires_at) VALUES($1,$2,$3::jsonb,$4::jsonb,$5,$6,$7,$8) RETURNING id")
            .bind(auth::hash(&token)).bind(role).bind(json!(ids).to_string()).bind(b["access"].to_string()).bind(note).bind(edit.actor).bind(time).bind(expires).fetch_one(&mut *edit.tx).await?;
        edit.finish("invite", id, note, "создано приглашение")
            .await?;
        Ok(json!({"id":id,"token":token,"path":format!("/invite/{token}"),"expires_at":expires}))
    }
    pub async fn revoke_invite(&self, h: &HeaderMap, id: i64) -> Result<()> {
        enabled()?;
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        let note:String=query_scalar("UPDATE invites SET revoked_at=$2 WHERE id=$1 AND revoked_at IS NULL AND accepted_at IS NULL AND expires_at>$2 AND ($3::bigint[] IS NULL OR pipeline_ids_json <@ to_jsonb($3)) RETURNING note")
            .bind(id).bind(now()/1000).bind(&edit.pipes).fetch_optional(&mut *edit.tx).await?.ok_or(DEAD)?;
        edit.finish("invite", id, &note, "приглашение отозвано")
            .await
    }
    pub async fn invite_account(&self, token: &str) -> Result<Value> {
        enabled()?;
        if token.len() != 43
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(DEAD.into());
        }
        let name:String=query_scalar(&format!("SELECT coalesce(nullif((SELECT value FROM app_settings WHERE key='name'),''),'CRM 67') FROM ({LIVE}) x"))
            .bind(auth::hash(token)).fetch_optional(&self.pool).await?.ok_or(DEAD)?;
        Ok(json!({"account":name}))
    }
    pub async fn accept_invite(&self, token: &str, b: &Value) -> Result<String> {
        self.invite_account(token).await?;
        let name = b["name"].as_str().unwrap_or("").trim();
        let email = b["email"].as_str().unwrap_or("").trim().to_lowercase();
        let password = b["password"].as_str().unwrap_or("").to_string();
        if !(1..=120).contains(&name.encode_utf16().count())
            || !email.contains('@')
            || email.encode_utf16().count() > 254
            || !(10..=1024).contains(&password.encode_utf16().count())
        {
            return Err("Проверьте данные гостя".into());
        }
        let key = format!("invite:{}", auth::hash(token));
        if self.attempts.blocked(&key, now()) != 0 {
            return Err(DEAD.into());
        }
        self.attempts.fail(&key, now());
        let _slot = self.passwords.acquire().await?;
        let digest =
            tokio::task::spawn_blocking(move || auth::encode_password(&password)).await??;
        let mut tx = self.pool.begin().await?;
        query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let (id, role, raw, access): (i64, i64, String, String) =
            query_as(&format!("{LIVE} FOR UPDATE OF i"))
                .bind(auth::hash(token))
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(DEAD)?;
        let ids: Vec<i64> = serde_json::from_str(&raw)?;
        let time = now() / 1000;
        let until = access_until(&serde_json::from_str(&access)?, time, true)?;
        if ids.is_empty() || until.is_some_and(|v| v <= time) {
            return Err(DEAD.into());
        }
        let uid:i64=query_scalar("INSERT INTO users(name,email,password_hash,role_id,access_until) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING RETURNING id")
            .bind(name).bind(email).bind(digest).bind(role).bind(until).fetch_optional(&mut *tx).await?.ok_or("Email уже используется")?;
        let assigned=query("INSERT INTO user_pipelines(user_id,pipeline_id) SELECT $1,id FROM pipelines WHERE id=ANY($2)").bind(uid).bind(&ids).execute(&mut *tx).await?;
        if assigned.rows_affected() != ids.len() as u64 {
            return Err(DEAD.into());
        }
        query("UPDATE invites SET accepted_at=$1,user_id=$2 WHERE id=$3")
            .bind(time)
            .bind(uid)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) VALUES('user',$1,$2,$1,'принято приглашение')").bind(uid).bind(name).execute(&mut *tx).await?;
        let session = auth::session_token()?;
        query("INSERT INTO sessions(token_hash,user_id,expires_at) VALUES($1,$2,$3)")
            .bind(auth::hash(&session))
            .bind(uid)
            .bind(now() + 2_592_000_000)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(session)
    }
}
