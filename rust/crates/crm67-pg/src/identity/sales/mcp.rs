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
