// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use std::collections::BTreeSet;

fn pick(b: &Value, keys: &[&str]) -> Value {
    let mut out = json!({});
    for key in keys {
        if let Some(v) = b.get(key) {
            out[key] = v.clone()
        }
    }
    out
}
fn task_patch(action: &str, b: &Value) -> Result<Value> {
    Ok(match action {
        "owner" => pick(b, &["owner_id"]),
        "date" => pick(b, &["due_at", "duration_minutes", "all_day"]),
        "type" => pick(b, &["task_type"]),
        "important" => pick(b, &["important"]),
        "complete" => json!({"completed":true,"result":b["result"].as_str().unwrap_or_default()}),
        "delete" => json!({"deleted":true}),
        _ => return Err("Проверьте действие".into()),
    })
}
fn tags(old: &str, b: &Value) -> Result<String> {
    let input = b["tags"]
        .as_str()
        .filter(|v| v.encode_utf16().count() <= 1000)
        .ok_or("Укажите теги")?;
    let mode = b["mode"].as_str().unwrap_or_default();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let parts = input
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    if !matches!(mode, "add" | "remove" | "replace") || mode != "replace" && parts.is_empty() {
        return Err("Проверьте теги".into());
    }
    if mode != "replace" {
        for tag in old.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let key = tag.to_lowercase();
            if mode == "remove" && parts.iter().any(|v| v.to_lowercase() == key) {
                continue;
            }
            if seen.insert(key) {
                out.push(tag)
            }
        }
    }
    if mode != "remove" {
        for tag in parts {
            if seen.insert(tag.to_lowercase()) {
                out.push(tag)
            }
        }
    }
    Ok(out.join(", "))
}

impl Request {
    async fn batch_ids(&mut self, b: &Value, mut q: Option<filters::Params>) -> Result<Vec<i64>> {
        let bad = "Проверьте выбор записей";
        let mut ids: Vec<i64> = if let Some(q) = q.as_mut() {
            let expected = b["expected"]
                .as_i64()
                .filter(|v| (1..=10000).contains(v))
                .ok_or(bad)?;
            let mut ids = Vec::new();
            q.remove("offset");
            q.remove("sort");
            q.remove("order");
            q.insert("limit".into(), "200".into());
            let mut after = 0;
            while (ids.len() as i64) < expected {
                q.insert("after".into(), after.to_string());
                let (items, total) = self.list_sales(Kind::Deal, q, false).await?;
                if total != expected - ids.len() as i64 || items.is_empty() {
                    return Err("Список сделок изменился".into());
                }
                for item in items {
                    after = item["id"].as_i64().ok_or(bad)?;
                    ids.push(after)
                }
            }
            ids
        } else {
            serde_json::from_value(b["ids"].clone()).map_err(|_| bad)?
        };
        if ids.is_empty() || ids.len() > 10000 || ids.iter().any(|n| *n <= 0) {
            return Err(bad.into());
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }
    async fn copy_sale(&mut self, id: i64, b: &Value) -> Result<i64> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_CONTACT_DETAILS) || !can(u, SEE_NOTES) {
            return Err("Нет прав".into());
        }
        self.require_visible(Kind::Deal, id).await?;
        let raw:String=query_scalar("SELECT (to_jsonb(d)||jsonb_build_object(
 'contact_ids',ARRAY(SELECT dc.contact_id FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id AND c.deleted_at IS NULL WHERE dc.deal_id=d.id),
 'fields',coalesce((SELECT jsonb_object_agg(v.field_id,v.value) FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id WHERE v.entity_id=d.id AND f.entity_type='deal' AND f.api_only=0),'{}')))::text FROM deals d WHERE d.id=$1").bind(id).fetch_one(&mut *self.tx).await?;
        let mut data = pick(
            &serde_json::from_str(&raw)?,
            &[
                "name",
                "price",
                "company_id",
                "contact_id",
                "contact_ids",
                "source",
                "tags",
                "description",
                "owner_id",
                "fields",
            ],
        );
        if b.is_null() {
            let first:i64=query_scalar("SELECT target.id FROM deals d JOIN stages s ON s.id=d.stage_id JOIN stages target ON target.pipeline_id=s.pipeline_id WHERE d.id=$1 AND target.kind='active' ORDER BY target.sort_order,target.id LIMIT 1").bind(id).fetch_optional(&mut *self.tx).await?.ok_or("Укажите активный этап")?;
            let mut name = data["name"].as_str().unwrap_or_default().to_owned();
            while name.encode_utf16().count() > 247 {
                name.pop();
            }
            data["name"] = json!(format!("{name} (копия)"));
            data["stage_id"] = json!(first);
        } else {
            data["stage_id"] = b["stage_id"].clone();
        }
        if !b["owner_id"].is_null() {
            data["owner_id"] = b["owner_id"].clone()
        }
        if let Some(reason) = b.get("loss_reason") {
            data["loss_reason"] = reason.clone()
        }
        self.save(Kind::Deal, None, &data).await
    }
    async fn batch_record(&mut self, kind: Kind, id: i64, action: &str, b: &Value) -> Result<()> {
        if action == "delete" {
            self.trash_record(kind, id, false).await?;
            if kind == Kind::Deal {
                let reason = b["loss_reason"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty() && *s != "Без причины" && s.encode_utf16().count() <= 120
                    })
                    .ok_or("Укажите причину отказа")?;
                query("UPDATE deals SET loss_reason=$1 WHERE id=$2")
                    .bind(reason)
                    .bind(id)
                    .execute(&mut *self.tx)
                    .await?;
            }
            return Ok(());
        }
        if action == "task" {
            self.require_visible(kind, id).await?;
            let mut task = pick(
                b,
                &[
                    "title",
                    "task_type",
                    "due_at",
                    "duration_minutes",
                    "all_day",
                    "important",
                    "owner_id",
                ],
            );
            task[format!("{}_id", kind.names().1)] = json!(id);
            if kind == Kind::Deal && b["owner_mode"] == "deal" {
                self.require_visible(kind, id).await?;
                let owner: Option<i64> = query_scalar("SELECT owner_id FROM deals WHERE id=$1")
                    .bind(id)
                    .fetch_one(&mut *self.tx)
                    .await?;
                task["owner_id"] = json!(owner.unwrap_or(self.user().ok_or("Нет прав")?.id))
            }
            self.task_write(None, &task).await?;
            return Ok(());
        }
        let patch = match action {
            "owner" => pick(b, &["owner_id"]),
            "stage" if kind == Kind::Deal => pick(b, &["stage_id", "loss_reason"]),
            "field" => {
                let key = b["field_id"].as_i64().ok_or("Укажите поле")?.to_string();
                json!({"fields":{(key):b["value"]}})
            }
            "tags" => {
                self.require_visible(kind, id).await?;
                let old: String = query_scalar(&format!(
                    "SELECT tags FROM {} WHERE id=$1 FOR UPDATE",
                    kind.names().0
                ))
                .bind(id)
                .fetch_one(&mut *self.tx)
                .await?;
                json!({"tags":tags(&old,b)?})
            }
            _ => return Err("Проверьте действие".into()),
        };
        self.save(kind, Some(id), &patch).await?;
        Ok(())
    }
}

impl Accounts {
    pub async fn bulk(
        &self,
        h: &HeaderMap,
        area: &str,
        op: &str,
        b: &Value,
        q: Option<filters::Params>,
    ) -> Result<Value> {
        let token = h.contains_key(http::header::AUTHORIZATION);
        let action = match op {
            "bulk-copy" => "copy",
            "bulk-delete" => "delete",
            "bulk-field" => "field",
            "bulk-task" => "task",
            _ => b["action"].as_str().ok_or("Укажите действие")?,
        };
        let kind = match (area, b["kind"].as_str()) {
            ("entities", Some("company")) => Kind::Company,
            ("entities", Some("contact")) => Kind::Contact,
            ("entities", _) => return Err("Укажите тип записи".into()),
            _ => Kind::Deal,
        };
        let right = match (area, action) {
            ("tasks", "delete") => TASKS_DELETE,
            ("tasks", _) => TASKS_EDIT,
            ("deals", "copy") if op == "bulk-copy" => DEALS_CREATE,
            ("deals", "delete") => DEALS_DELETE,
            ("entities", "delete") => CONTACTS_DELETE,
            (_, "task") => TASKS_CREATE,
            ("deals", _) => DEALS_EDIT,
            _ => CONTACTS_EDIT,
        };
        let route = Declaration::need(&[right]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/bulk", "local", &route)
            .await?;
        let u = r.user().ok_or("Нет прав")?;
        if action == "copy" && op != "bulk-copy" {
            return Err("Нет прав".into());
        }
        if token {
            if op != "bulk-copy" || area != "deals" || u.role_kind != "owner" {
                return Err("Нет прав".into());
            }
            if let Some(previous) = r.prior_copy("deals", b).await? {
                return Ok(previous);
            }
        }
        let ids = r.batch_ids(b, q).await?;
        let mut copies = Vec::new();
        let mut changes = vec![];
        let table = if area == "tasks" {
            "tasks"
        } else {
            kind.names().0
        };
        for &id in &ids {
            let before = if matches!(action, "copy" | "task") {
                Value::Null
            } else {
                r.watch(table, id).await?
            };
            if area == "tasks" {
                if action == "complete" && !r.task_detail(id).await?["completed_at"].is_null() {
                    return Err("Проверьте статус задачи".into());
                }
                r.task_write(Some(id), &task_patch(action, b)?).await?;
            } else if op == "bulk-copy" {
                copies.push(r.copy_sale(id, b).await?)
            } else {
                r.batch_record(kind, id, action, b).await?
            }
            if let Some(change) = r.change(table, before).await? {
                changes.push(change)
            }
        }
        let mut result = json!({"ok":true,"count":ids.len(),"changed":ids.len(),"updated":ids.len(),"copied":copies.len(),"first_id":copies.first(),"ids":copies});
        if action == "task" {
            let rows:Vec<(i64,String)>=query_as("SELECT id,to_jsonb(t)::text FROM tasks t WHERE xmin::text::bigint=mod(txid_current(),4294967296)").fetch_all(&mut *r.tx).await?;
            for (id, raw) in rows {
                let task: Value = serde_json::from_str(&raw)?;
                changes.push(json!({"id":id,"table":"tasks","after":r.watch("tasks",id).await?,"before":null,"created_task":task}))
            }
        }
        if !changes.is_empty() {
            result["undo"] = r
                .undo_token(&format!("Изменено записей: {}", changes.len()), changes)
                .await?;
        }
        if token {
            r.finish_copy(b, &result).await?;
        }
        r.tx.commit().await?;
        Ok(result)
    }
}

impl Accounts {
    pub async fn duplicate_deal(&self, h: &HeaderMap, id: i64) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[DEALS_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deals", "local", &route)
            .await?;
        let n = r.copy_sale(id, &Value::Null).await?;
        r.tx.commit().await?;
        Ok(json!({"id":n}))
    }
}
