// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::access::{
    catalog::{API_MCP, API_PERSONAL},
    route::Declaration,
};
use serde_json::{Value, json};
impl Accounts {
    pub async fn change_key(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        label: &str,
        kind: &str,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = if id.is_some() {
            Declaration::personal()
        } else {
            match kind {
                "personal" => Declaration::need(&[API_PERSONAL]),
                "mcp" => Declaration::need(&[API_MCP]),
                _ => return Err("Проверьте тип ключа".into()),
            }
        }
        .with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/me/keys", "local", &route)
            .await?;
        let u = r.user().ok_or("Нет прав")?;
        let (me, name) = (u.id, u.name.clone());
        let (result, event) = if let Some(id) = id {
            let label:String=query_scalar("UPDATE api_keys SET revoked_at=now() WHERE id=$1 AND user_id=$2 AND revoked_at IS NULL RETURNING name")
                .bind(id).bind(me).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
            (json!({"ok":true}), format!("отозван личный ключ «{label}»"))
        } else {
            let label = label.trim_matches(crm_core::space);
            if !(1..=120).contains(&label.encode_utf16().count()) {
                return Err("Проверьте название ключа".into());
            }
            let token = format!("tcrm_{}", auth::url_token()?);
            let prefix = &token[..13];
            // SERIALIZABLE prevents concurrent requests from both taking the last slot.
            let id:i64=query_scalar("INSERT INTO api_keys(name,token_hash,prefix,scopes_json,user_id,kind)
                SELECT $1,$2,$3,'[]'::jsonb,$4,$5 WHERE (SELECT count(*) FROM api_keys WHERE user_id=$4 AND revoked_at IS NULL)<5 RETURNING id")
                .bind(label).bind(auth::hash(&token)).bind(prefix).bind(me).bind(kind).fetch_optional(&mut *r.tx).await?.ok_or("Не больше пяти действующих ключей")?;
            (
                json!({"id":id,"name":label,"kind":kind,"token":token,"prefix":prefix}),
                format!("выпущен ключ {kind} «{label}»"),
            )
        };
        query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) VALUES('user',$1,$2,$1,$3)")
            .bind(me).bind(name).bind(event).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(result)
    }
    pub async fn touch_personal_key(&self, h: &HeaderMap) -> Result<()> {
        if let Some(hash) = auth::bearer_digest(h) {
            query("UPDATE api_keys SET last_used_at=now() WHERE token_hash=$1 AND kind IN ('personal','mcp') AND revoked_at IS NULL AND (last_used_at IS NULL OR last_used_at<now()-interval '1 minute')")
                .bind(hash).execute(&self.pool).await?;
        }
        Ok(())
    }
}
impl Request {
    pub fn personal_key(&self) -> bool {
        matches!(
            self.authentication.outcome,
            Ok(Principal::Employee {
                via: Some(Via::Api | Via::Mcp),
                ..
            })
        )
    }
    pub async fn keys(&mut self) -> Result<Value> {
        let Ok(Principal::Employee {
            via: None, user, ..
        }) = &self.authentication.outcome
        else {
            return Err("Нет прав".into());
        };
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(k ORDER BY k.id DESC),'[]')::text FROM
            (SELECT id,name,kind,prefix,created_at,last_used_at,revoked_at FROM api_keys WHERE user_id=$1) k")
            .bind(user.id).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}

impl Accounts {
    pub async fn mcp_user(&self, h: &HeaderMap) -> Result<User> {
        let route = Declaration::api_key("crm:read", &[API_MCP]).with_handler(());
        let r = self
            .request(h, &Method::POST, "/api/mcp", "local", &route)
            .await?;
        if let Some(rate) = &r.authentication.rate
            && self.api_rate.take(&rate.bucket) > 0.0
        {
            return Err("Слишком много отправок".into());
        }
        let user = match r.authentication.outcome {
            Ok(Principal::Employee {
                user,
                via: Some(Via::Mcp),
                ..
            }) => user,
            Err(e) if e.status == 401 => return Err("Нужен вход".into()),
            _ => return Err("Нет прав".into()),
        };
        drop(r.tx);
        self.touch_personal_key(h).await?;
        Ok(*user)
    }
}
