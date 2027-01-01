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
    fn maintenance_access(&self) -> bool {
        self.user().is_some_and(|u| {
            can(u, SETTINGS_MAINTENANCE) && u.deal_scope == "all" && u.pipeline_ids.is_none()
        })
    }
    pub async fn migration_view(&mut self, route: &[&str]) -> Result<Value> {
        use crm_core::migration_view::{self as view, Job};
        if !self.maintenance_access() || self.user().is_none_or(|u| u.role_kind != "owner") {
            return Err("Нет прав".into());
        }
        let report = matches!(route, ["report"]);
        let raw:Option<String>=query_scalar("SELECT row_to_json(m)::text FROM (
            SELECT id,owner_id,account_url,account_name,status,settings_json,progress_json,report_json,error,created_at,exported_at,finished_at,seen_at,updated_at
            FROM migration_jobs WHERE status IN ('done','failed','cancelled') OR (NOT $1 AND
            (status<>'failed_export' OR updated_at>to_char(now() AT TIME ZONE 'UTC'-interval '24 hours','YYYY-MM-DD HH24:MI:SS')))
            ORDER BY CASE WHEN status IN ('done','failed','cancelled') THEN 2 WHEN status='failed_export' THEN 1 ELSE 0 END,id DESC LIMIT 1
        ) m").bind(report).fetch_optional(&mut *self.tx).await?;
        let missing = "Запись не найдена";
        let Some(raw) = raw else {
            return if route.is_empty() {
                Ok(Value::Null)
            } else {
                Err(missing.into())
            };
        };
        let mut v: Value = serde_json::from_str(&raw)?;
        let times = ["created", "exported", "finished", "seen", "updated"]
            .into_iter()
            .map(|k| (format!("{k}At"), v[format!("{k}_at")].take()))
            .collect();
        fn text(v: &Value) -> &str {
            v.as_str().unwrap_or_default()
        }
        let job = Job {
            id: v["id"].as_i64().ok_or(missing)?,
            owner: v["owner_id"].as_i64(),
            url: text(&v["account_url"]).into(),
            name: text(&v["account_name"]).into(),
            status: text(&v["status"]).into(),
            settings: v["settings_json"].take(),
            progress: v["progress_json"].take(),
            report: v["report_json"].take(),
            error: text(&v["error"]).into(),
            times,
        };
        match route {
            [] => Ok(view::slim(&job)),
            ["report"] => Ok(view::report(&job)),
            ["plan"] if !job.progress["plan"].is_null() => Ok(job.progress["plan"].clone()),
            ["pipelines", id, "count"] if job.csv() && job.is(view::EDITABLE) => {
                let id = id.parse::<i64>().ok().filter(|x| *x > 0).ok_or(missing)?;
                let pipe = job.progress["overview"]["pipelines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|p| p["id"] == id)
                    .ok_or(missing)?;
                Ok(json!({"id":id,"count":pipe["deals"].as_i64().unwrap_or_default()}))
            }
            ["pipelines", _, "count"] => Err("Состояние переезда изменилось".into()),
            _ => Err(missing.into()),
        }
    }
    pub async fn old_trash(&mut self) -> Result<Value> {
        if !self.maintenance_access() {
            return Err("Нет прав".into());
        }
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let raw: Vec<String> = query_scalar(&format!(
            "{OLD} SELECT to_jsonb(a)::text FROM aged a ORDER BY deleted_at,kind,id"
        ))
        .fetch_all(&mut *self.tx)
        .await?;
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
                out.push(json!({"id":"trash","title":"Записи в корзине старше 90 дней","text":"Проверьте, какие записи нужно восстановить. Автоматическое удаление отключено.","count":n}))
            }
        }
        Ok(out)
    }
}

impl Accounts {
    /// Only ephemeral server state. Business records and uploaded files are excluded.
    pub async fn cleanup_expired(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let ms = now();
        query("DELETE FROM sessions WHERE expires_at<=$1")
            .bind(ms)
            .execute(&mut *tx)
            .await?;
        query("DELETE FROM import_plans WHERE expires_at<=$1")
            .bind(ms)
            .execute(&mut *tx)
            .await?;
        query("DELETE FROM crm67_cursors WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        query("DELETE FROM undo_actions WHERE created_at<to_char((now()-interval '15 minutes') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')").execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    // The UI can request only explicit IDs. Lock each root and recheck deletion before
    // touching related rows. Leave physical files alone until the whole batch commits.
    pub async fn purge_trash(&self, h: &HeaderMap, b: &Value) -> Result<(Value, Vec<String>)> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/trash/purge", "local", &route)
            .await?;
        if !r.maintenance_access() {
            return Err("Нет прав".into());
        }
        if b["confirm"] != true {
            return Err("Подтвердите удаление навсегда".into());
        }
        let mut files = Vec::new();
        let mut counts = json!({"deal":0,"contact":0,"company":0,"task":0});
        let mut roots = std::collections::BTreeSet::new();
        for v in b["items"].as_array().into_iter().flatten().take(5000) {
            let Some(id) = v["id"]
                .as_i64()
                .or_else(|| v["id"].as_str()?.parse().ok())
                .filter(|n| *n > 0)
            else {
                continue;
            };
            let Some(kind) = v["kind"].as_str() else {
                continue;
            };
            roots.insert((kind, id));
        }
        for (kind, id) in roots {
            let table = match kind {
                "deal" => "deals",
                "company" => "companies",
                "contact" => "contacts",
                "task" => "tasks",
                _ => continue,
            };
            let merged = matches!(kind, "company" | "contact");
            let root = if merged {
                " AND merged_into IS NULL"
            } else {
                ""
            };
            let found: Option<i64> = query_scalar(&format!(
                "SELECT id FROM {table} WHERE id=$1 AND deleted_at IS NOT NULL{root} FOR UPDATE"
            ))
            .bind(id)
            .fetch_optional(&mut *r.tx)
            .await?;
            if found.is_none() {
                continue;
            }
            let ids = if merged {
                query_scalar(&format!("WITH RECURSIVE tree(id) AS (SELECT $1::bigint UNION SELECT t.id FROM {table} t JOIN tree ON t.merged_into=tree.id WHERE t.deleted_at IS NOT NULL)
                    SELECT id FROM {table} WHERE id IN (SELECT id FROM tree) AND deleted_at IS NOT NULL ORDER BY id FOR UPDATE")).bind(id).fetch_all(&mut *r.tx).await?
            } else {
                vec![id]
            };
            if kind != "task" {
                query("DELETE FROM custom_field_values v USING custom_fields f WHERE f.id=v.field_id AND f.entity_type=$1 AND v.entity_id=ANY($2)").bind(kind).bind(&ids).execute(&mut *r.tx).await?;
                files.extend(query_scalar::<_,String>("DELETE FROM attachments WHERE entity_type=$1 AND entity_id=ANY($2) RETURNING stored_name").bind(kind).bind(&ids).fetch_all(&mut *r.tx).await?);
            }
            if merged {
                for sql in [
                    "DELETE FROM entity_notes WHERE entity_type=$1 AND entity_id=ANY($2)",
                    "DELETE FROM entity_activity WHERE entity_type=$1 AND entity_id=ANY($2)",
                    "DELETE FROM entity_keys WHERE kind=$1 AND entity_id=ANY($2)",
                ] {
                    query(sql).bind(kind).bind(&ids).execute(&mut *r.tx).await?;
                }
                if kind == "company" {
                    query("UPDATE entity_keys SET company_id=NULL WHERE company_id=ANY($1)")
                        .bind(&ids)
                        .execute(&mut *r.tx)
                        .await?;
                }
            }
            query(&format!(
                "DELETE FROM {table} WHERE id=ANY($1) AND deleted_at IS NOT NULL"
            ))
            .bind(&ids)
            .execute(&mut *r.tx)
            .await?;
            counts[kind] = json!(counts[kind].as_i64().unwrap_or_default() + 1);
        }
        r.tx.commit().await?;
        Ok((json!({"purged":counts}), files))
    }
    pub async fn migration_seen(&self, h: &HeaderMap) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/migration/seen", "local", &route)
            .await?;
        if !r.maintenance_access() {
            return Err("Нет прав".into());
        }
        let me = r
            .user()
            .filter(|u| u.role_kind == "owner")
            .ok_or("Нет прав")?
            .id;
        query("UPDATE migration_jobs SET seen_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') WHERE owner_id=$1 AND status='done' AND seen_at IS NULL").bind(me).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(json!({"ok":true}))
    }
}
