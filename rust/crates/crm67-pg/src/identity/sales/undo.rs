// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
const EXPIRED: &str = "Отменить уже нельзя: прошло больше 15 минут или действие уже отменено";
const BAD: &str = "Проверьте отметку действия";

fn columns(table: &str) -> Result<(&'static str, Option<Kind>)> {
    Ok(match table {
        "deals" => (
            "stage_id,loss_reason,owner_id,tags,board_position,deleted_at",
            Some(Kind::Deal),
        ),
        "contacts" => ("owner_id,tags,deleted_at", Some(Kind::Contact)),
        "companies" => ("owner_id,tags,deleted_at", Some(Kind::Company)),
        "tasks" => (
            "title,task_type,due_at,completed_at,completion_result,owner_id,deleted_at,duration_minutes,all_day,important,deleted_by",
            None,
        ),
        _ => return Err(BAD.into()),
    })
}
impl Request {
    pub(super) async fn watch(&mut self, table: &str, id: i64) -> Result<Value> {
        let (cols, kind) = columns(table)?;
        let fields = if let Some(kind) = kind {
            format!(
                "(SELECT jsonb_object_agg(v.field_id,v.value) FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id WHERE f.entity_type='{}' AND f.api_only=0 AND v.entity_id=$1)",
                kind.names().1
            )
        } else {
            "NULL::jsonb".to_string()
        };
        let raw:Option<String>=query_scalar(&format!("SELECT (to_jsonb(t)||jsonb_build_object('fields',{fields}))::text FROM (SELECT id,{cols} FROM {table} WHERE id=$1 FOR UPDATE) t")).bind(id).fetch_optional(&mut *self.tx).await?;
        Ok(raw
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or(Value::Null))
    }
    pub(super) async fn change(&mut self, table: &str, before: Value) -> Result<Option<Value>> {
        let Some(id) = before["id"].as_i64() else {
            return Ok(None);
        };
        let after = self.watch(table, id).await?;
        if before == after {
            return Ok(None);
        }
        let mut change = json!({"table":table,"id":id,"before":before,"after":after});
        if table == "deals" && before["stage_id"] != after["stage_id"] {
            let tasks:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(t)),'[]')::text FROM tasks t WHERE deal_id=$1 AND xmin::text::bigint=mod(txid_current(),4294967296)").bind(id).fetch_one(&mut *self.tx).await?;
            change["created"] = serde_json::from_str(&tasks)?;
        }
        Ok(Some(change))
    }
    pub(super) async fn undo_token(&mut self, label: &str, changes: Vec<Value>) -> Result<Value> {
        if changes.is_empty() {
            return Ok(Value::Null);
        }
        let actor = self.user().ok_or("Нет прав")?.id;
        let token = auth::session_token()?[..32].to_owned();
        query("DELETE FROM undo_actions WHERE created_at<to_char((now()-interval '1 day') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')").execute(&mut *self.tx).await?;
        query(
            "INSERT INTO undo_actions(token,user_id,label,changes_json) VALUES($1,$2,$3,$4::jsonb)",
        )
        .bind(&token)
        .bind(actor)
        .bind(label)
        .bind(json!({"pg":1,"changes":changes}).to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(json!({"token":token,"label":label}))
    }
    pub(super) async fn single_undo(
        &mut self,
        table: &str,
        before: Value,
        label: &str,
    ) -> Result<Value> {
        let changes = self.change(table, before).await?.into_iter().collect();
        self.undo_token(label, changes).await
    }

    async fn revert(&mut self, c: &Value, actor: i64, label: &str) -> Result<bool> {
        if let Some(id) = c["merge"].as_i64() {
            let me = self.merge_access().await?;
            self.revert_merge(id, me).await?;
            return Ok(true);
        }
        let table = c["table"].as_str().ok_or(BAD)?;
        let (cols, kind) = columns(table)?;
        let id = c["id"].as_i64().ok_or(BAD)?;
        let old = &c["before"];
        let after = &c["after"];
        let deleted = !after["deleted_at"].is_null();
        let right = match kind {
            Some(Kind::Deal) => {
                if deleted {
                    DEALS_CREATE
                } else if !old["deleted_at"].is_null() {
                    DEALS_DELETE
                } else {
                    DEALS_EDIT
                }
            }
            Some(_) => {
                if deleted {
                    CONTACTS_CREATE
                } else if !old["deleted_at"].is_null() {
                    CONTACTS_DELETE
                } else {
                    CONTACTS_EDIT
                }
            }
            None => {
                if deleted {
                    TASKS_CREATE
                } else if old.is_null() || !old["deleted_at"].is_null() {
                    TASKS_DELETE
                } else {
                    TASKS_EDIT
                }
            }
        };
        let user = self.user().ok_or("Нет прав")?;
        if !can(user, right) {
            return Err("Нет прав".into());
        }
        let pipes = user.pipeline_ids.clone();
        let owner = user.role_kind == "owner";
        let current = self.watch(table, id).await?;
        if current.is_null() || current != *after {
            return Ok(false);
        }
        if let Some(k) = kind {
            if self
                .select_sales(
                    k,
                    Selection {
                        exact: Some(id),
                        deleted,
                        limit: 1,
                        ..Default::default()
                    },
                )
                .await?
                .0
                .is_empty()
            {
                return Err("Нет прав".into());
            }
            if k==Kind::Deal && !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM stages s JOIN pipelines p ON s.pipeline_id=p.id WHERE s.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR p.id=ANY($2)))").bind(old["stage_id"].as_i64()).bind(pipes).fetch_one(&mut *self.tx).await?{return Err("Нет прав".into())}
        } else {
            let mut q = std::collections::HashMap::new();
            if deleted {
                q.insert("state".to_owned(), "deleted".to_owned());
            }
            if self
                .task_rows(Some(id), 0, 1, false, &q)
                .await?
                .0
                .is_empty()
            {
                return Err("Нет прав".into());
            }
            if old.is_null() {
                return Ok(query("UPDATE tasks SET deleted_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),deleted_by=$2 WHERE id=$1 AND to_jsonb(tasks)=$3::jsonb AND NOT EXISTS(SELECT FROM task_checklist_items WHERE task_id=$1)").bind(id).bind(actor).bind(c["created_task"].to_string()).execute(&mut *self.tx).await?.rows_affected()==1);
            }
            if !owner
                && after["owner_id"] != actor
                && ["owner_id", "due_at", "duration_minutes", "all_day"]
                    .iter()
                    .any(|k| old[*k] != after[*k])
            {
                return Err("Нет прав".into());
            }
        }
        if old["owner_id"] != after["owner_id"] {
            self.check_owner(kind.unwrap_or(Kind::Deal), old["owner_id"].as_i64())
                .await?
        }
        if let Some(tasks) = c["created"].as_array() {
            for t in tasks {
                let n = t["id"].as_i64().ok_or(BAD)?;
                if !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM tasks WHERE id=$1 AND deal_id=$2 AND to_jsonb(tasks)=$3::jsonb AND NOT EXISTS(SELECT FROM task_checklist_items WHERE task_id=$1))").bind(n).bind(id).bind(t.to_string()).fetch_one(&mut *self.tx).await?{return Ok(false)}
            }
            for t in tasks {
                query("DELETE FROM tasks WHERE id=$1 AND deal_id=$2")
                    .bind(t["id"].as_i64())
                    .bind(id)
                    .execute(&mut *self.tx)
                    .await?;
            }
        }
        let raw:String=query_scalar(&format!("UPDATE {table} AS r SET ({cols})=(SELECT {cols} FROM jsonb_populate_record(NULL::{table},$1::jsonb)) WHERE id=$2 RETURNING to_jsonb(r)::text")).bind(old.to_string()).bind(id).fetch_one(&mut *self.tx).await?;
        if let Some(k) = kind {
            if old["fields"] != after["fields"] {
                let mut patch = json!({});
                for key in [old, after]
                    .into_iter()
                    .filter_map(|v| v["fields"].as_object())
                    .flat_map(|o| o.keys())
                {
                    if old["fields"][key] != after["fields"][key] {
                        patch[key] = json!(old["fields"][key].as_str().unwrap_or_default());
                    }
                }
                self.fields(k, id, Some(&patch)).await?;
                for key in patch
                    .as_object()
                    .ok_or(BAD)?
                    .keys()
                    .filter(|key| old["fields"][*key].is_null())
                {
                    query("DELETE FROM custom_field_values WHERE field_id=$1 AND entity_id=$2")
                        .bind(key.parse::<i64>()?)
                        .bind(id)
                        .execute(&mut *self.tx)
                        .await?;
                }
            }
            let event = format!("Отменено: {label}");
            if k == Kind::Deal {
                query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                    .bind(id)
                    .bind(actor)
                    .bind(event)
                    .execute(&mut *self.tx)
                    .await?;
            } else {
                let name = k.names().1;
                if old["deleted_at"].is_null() {
                    self.index_entity(k, id, &serde_json::from_str(&raw)?)
                        .await?
                } else {
                    query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=$2")
                        .bind(name)
                        .bind(id)
                        .execute(&mut *self.tx)
                        .await?;
                }
                query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) VALUES($1,$2,$3,$4)").bind(name).bind(id).bind(actor).bind(event).execute(&mut *self.tx).await?;
            }
        }
        Ok(true)
    }
}
impl Accounts {
    pub async fn undo_action(&self, h: &HeaderMap, token: &str) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(BAD.into());
        }
        let route = Declaration::signed_in().with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/undo", "local", &route)
            .await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let (label,raw):(String,String)=query_as("UPDATE undo_actions SET used_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') WHERE token=$1 AND user_id=$2 AND used_at IS NULL AND created_at>=to_char((now()-interval '15 minutes') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') AND changes_json->>'pg'='1' RETURNING label,changes_json::text").bind(token).bind(actor).fetch_optional(&mut *r.tx).await?.ok_or(EXPIRED)?;
        let data: Value = serde_json::from_str(&raw)?;
        let changes = data["changes"].as_array().ok_or(BAD)?;
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *r.tx)
            .await?;
        let mut restored = 0;
        for c in changes.iter().rev() {
            if r.revert(c, actor, &label).await? {
                restored += 1
            }
        }
        r.tx.commit().await?;
        Ok(json!({"ok":true,"label":label,"restored":restored,"skipped":changes.len()-restored}))
    }
}
