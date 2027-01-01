// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    /// Only operations exposed by the tool catalog. Check the credential and row
    /// again in the same transaction that changes the record.
    pub async fn mcp_write(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        b: &Value,
    ) -> Result<Value> {
        let parts: Vec<_> = path.split('/').collect();
        let (right, target) = match (m, parts.as_slice()) {
            (&Method::POST, ["", "api", "tasks"]) => (TASKS_CREATE, None),
            (&Method::PATCH, ["", "api", "tasks", id]) if b["completed"] == true => {
                (TASKS_EDIT, Some(*id))
            }
            (&Method::PATCH, ["", "api", "deals", id]) if b["stage_id"].is_i64() => {
                (DEALS_EDIT, Some(*id))
            }
            (&Method::POST, ["", "api", "deals", id, "notes"]) => (NOTES_CREATE, Some(*id)),
            _ => return Err("Нет прав".into()),
        };
        let target = target
            .map(|s| {
                s.parse::<i64>()
                    .ok()
                    .filter(|i| *i > 0)
                    .ok_or("Проверьте номер")
            })
            .transpose()?;
        let route = Declaration::need(&[right]).with_handler(());
        let mut r = self.request(h, m, path, "local", &route).await?;
        let actor = match &r.authentication.outcome {
            Ok(Principal::Employee {
                user,
                via: Some(Via::Mcp),
                ..
            }) => user.id,
            _ => return Err("Нет прав".into()),
        };
        let id = match (right, target) {
            (TASKS_CREATE, None) => r.task_write(None, b).await?,
            (TASKS_EDIT, Some(id)) => r.task_write(Some(id), b).await?,
            (DEALS_EDIT, Some(id)) => r.save(Kind::Deal, Some(id), b).await?,
            (NOTES_CREATE, Some(id)) => {
                r.require_visible(Kind::Deal, id).await?;
                let text = b["body"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 10000)
                    .ok_or("Проверьте текст")?;
                query_scalar(
                    "INSERT INTO notes(deal_id,user_id,body) VALUES($1,$2,$3) RETURNING id",
                )
                .bind(id)
                .bind(actor)
                .bind(text)
                .fetch_one(&mut *r.tx)
                .await?
            }
            _ => return Err("Нет прав".into()),
        };
        r.tx.commit().await?;
        Ok(json!({"ok":true,"id":id}))
    }
}

impl Request {
    pub(super) fn mcp_key(&self) -> Result<i64> {
        match &self.authentication.outcome {
            Ok(Principal::Employee {
                via: Some(Via::Mcp),
                key_id: Some(n),
                ..
            }) => Ok(*n),
            _ => Err("Нет прав".into()),
        }
    }
    pub(super) async fn prior_copy(&mut self, scope: &str, b: &Value) -> Result<Option<Value>> {
        let key = self.mcp_key()?;
        let request = b["request_id"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 100)
            .ok_or("Укажите request_id")?;
        let hash = auth::hash(&format!("{scope}:{b}"));
        query("DELETE FROM crm67_copy_requests WHERE created_at<now()-interval '30 days'")
            .execute(&mut *self.tx)
            .await?;
        let row:Option<(String,String)>=query_as("SELECT fingerprint,result::text FROM crm67_copy_requests WHERE key_id=$1 AND request_id=$2")
            .bind(key).bind(request).fetch_optional(&mut *self.tx).await?;
        if let Some((fingerprint, result)) = row {
            if hash != fingerprint {
                return Err("Проверьте request_id, параметры изменились".into());
            }
            return Ok(Some(serde_json::from_str(&result)?));
        }
        query("INSERT INTO crm67_copy_requests(key_id,request_id,fingerprint,result) VALUES($1,$2,$3,'{}')").bind(key).bind(request).bind(hash).execute(&mut *self.tx).await?;
        Ok(None)
    }
    pub(super) async fn finish_copy(&mut self, b: &Value, response: &Value) -> Result<()> {
        let key = self.mcp_key()?;
        query("UPDATE crm67_copy_requests SET result=$3::jsonb WHERE key_id=$1 AND request_id=$2")
            .bind(key)
            .bind(b["request_id"].as_str())
            .bind(response.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
}
