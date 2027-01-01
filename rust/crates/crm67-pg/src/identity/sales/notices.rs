// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

// Old entries are shown for review. Automatic hard deletion remains disabled.
const OLD:&str="WITH trash AS (
 SELECT 'deal' kind,'Сделка' kind_label,id,name,deleted_at FROM deals WHERE deleted_at IS NOT NULL
 UNION ALL SELECT 'company','Компания',id,name,deleted_at FROM companies WHERE deleted_at IS NOT NULL AND merged_into IS NULL
 UNION ALL SELECT 'contact','Контакт',id,name,deleted_at FROM contacts WHERE deleted_at IS NOT NULL AND merged_into IS NULL
 UNION ALL SELECT 'task','Задача',id,title,crm67_due(deleted_at) FROM tasks WHERE deleted_at IS NOT NULL
), aged AS (SELECT * FROM trash WHERE deleted_at<=now()-interval '90 days')";

impl Request {
    pub fn maintenance_access(&self) -> bool {
        self.user().is_some_and(|u| {
            can(u, SETTINGS_MAINTENANCE) && u.deal_scope == "all" && u.pipeline_ids.is_none()
        })
    }
    pub async fn maintenance_stats(&mut self) -> Result<Value> {
        if !self.maintenance_access() {
            return Err("Нет прав".into());
        }
        let (db,files):(i64,i64)=query_as("SELECT pg_database_size(current_database()),coalesce(sum(byte_size),0)::bigint FROM attachments").fetch_one(&mut *self.tx).await?;
        Ok(
            json!({"postgresql":true,"now":{"uploads_disk":true,"db_bytes":db,"uploads_bytes":files},"last":null,"compress":null}),
        )
    }
    pub async fn old_trash(&mut self) -> Result<Value> {
        if !self.maintenance_access() {
            return Err("Нет прав".into());
        }
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let raw:Vec<String>=query_scalar(&format!("{OLD} SELECT (to_jsonb(a)||jsonb_build_object('review_only',true))::text FROM aged a ORDER BY deleted_at,kind,id")).fetch_all(&mut *self.tx).await?;
        let mut out = vec![];
        for s in raw {
            let mut item: Value = serde_json::from_str(&s)?;
            if !details {
                item["name"] = json!(crm_core::sql::mask(
                    item["name"].as_str().unwrap_or_default()
                ))
            }
            out.push(item)
        }
        Ok(Value::Array(out))
    }
    pub(super) async fn admin_notices(&mut self) -> Result<Vec<Value>> {
        let mut out = vec![];
        let me = self.user().ok_or("Нет прав")?.id;
        let notice:Option<String>=query_scalar("SELECT coalesce(nullif(report_json->>'notice',''),'Итоги доступны в отчёте о переезде.') FROM migration_jobs WHERE owner_id=$1 AND status='done' AND seen_at IS NULL ORDER BY id DESC LIMIT 1").bind(me).fetch_optional(&mut *self.tx).await?;
        if let Some(text) = notice {
            out.push(
                json!({"id":"migration","title":"Перенос данных завершён","text":text,"count":1}),
            )
        }
        if self.maintenance_access() {
            let n: i64 = query_scalar(&format!("{OLD} SELECT count(*) FROM aged"))
                .fetch_one(&mut *self.tx)
                .await?;
            if n > 0 {
                out.push(json!({"id":"trash","title":"Записи в корзине старше 90 дней","text":"Проверьте, какие записи нужно восстановить. Автоматическое удаление отключено.","count":n,"review_only":true}))
            }
        }
        Ok(out)
    }
}

impl Accounts {
    pub async fn migration_seen(&self, h: &HeaderMap) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/migration/seen", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        query("UPDATE migration_jobs SET seen_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') WHERE owner_id=$1 AND status='done' AND seen_at IS NULL").bind(me).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(json!({"ok":true}))
    }
}
