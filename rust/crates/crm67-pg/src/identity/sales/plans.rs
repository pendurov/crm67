// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Personal import plans. Keep the original sheet only until application.
use super::*;
use crm_core::import_input::{self as input, Row, settings, sheet};
use std::collections::{BTreeSet, HashMap};
mod prepare;
const BAD: &str = "Проверьте настройки загрузки";
const MISSING: &str = "Запись не найдена";
const STATE: &str = "Состояние плана изменилось";
const STALE: &str = "База изменилась после плана";
fn help() -> Value {
    json!({"help":"Передайте kind, settings, columns и rows в import_preview. Добавляйте порции по plan_id. Завершите с done=true. Проверьте status, summary и problems. Только готовый план можно записать через import_apply. Для отмены передайте cancel=true. Воронки и поля должны быть доступны сотруднику.",
"examples":[{"kind":"new_deals","settings":{"pipeline":"Продажи","deal_name":"{Название}","price":"Сумма","tags":["выставка"]},"columns":["Название","Сумма"],"rows":[["Заявка","1200"]]},
{"kind":"update_deals","settings":{"find":{"deal_id":"Номер","pipelines":["Продажи"]},"add_tags":["проверено"]},"rows":[{"Номер":42}]}],
"limits":{"planRows":input::PLAN_ROWS,"chunkRows":input::CHUNK_ROWS,"rowColumns":input::ROW_COLUMNS,"allColumns":input::ALL_COLUMNS,"cellChars":input::CELL_CHARS,"columnChars":input::COLUMN_CHARS,"planBytes":input::PLAN_BYTES,"livePlans":input::LIVE_PLANS,"ttlMs":input::TTL_MS,"summaryTtlMs":input::SUMMARY_TTL_MS}})
}
impl Accounts {
    pub async fn import_plan(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        b: &Value,
    ) -> Result<Value> {
        let route = Declaration::need(&[DEALS_IMPORT]).with_handler(());
        let mut r = self.request(h, m, path, "local", &route).await?;
        if h.contains_key(http::header::AUTHORIZATION) {
            r.mcp_key()?;
        }
        let u = r
            .user()
            .filter(|u| u.role_kind != "guest")
            .ok_or("Нет прав")?;
        let me = u.id;
        if path == "/api/import/help" && m == Method::GET {
            return Ok(help());
        }
        let parts: Vec<_> = path.trim_start_matches("/api/import/").split('/').collect();
        let (id, action) = match (m, parts.as_slice()) {
            (&Method::POST, ["plans"]) => (None, "new"),
            (&Method::POST, ["plans", id, act @ ("rows" | "compute" | "apply" | "cancel")]) => {
                (Some(*id), *act)
            }
            (&Method::GET, ["plans", id]) => (Some(*id), "view"),
            (&Method::DELETE, ["plans", id]) => (Some(*id), "cancel"),
            _ => return Err(MISSING.into()),
        };
        let ms = now();
        if action != "view" {
            query("DELETE FROM import_plans WHERE expires_at<=$1")
                .bind(ms)
                .execute(&mut *r.tx)
                .await?;
        }
        let id = if let Some(id) = id {
            id.parse::<i64>().map_err(|_| BAD)?
        } else {
            let parsed = settings::parse(&b["kind"], &b["settings"]);
            let config = parsed.settings.ok_or_else(|| {
                format!("Проверьте настройки загрузки. {}", parsed.errors.join(". "))
            })?;
            query_scalar("INSERT INTO import_plans(user_id,kind,settings_json,created_at,expires_at) SELECT $1,$2,$3::jsonb,$4,$5 WHERE (SELECT count(*) FROM import_plans WHERE user_id=$1 AND status NOT IN ('failed','applied'))<$6 RETURNING id")
.bind(me).bind(b["kind"].as_str()).bind(config.to_string()).bind(ms).bind(ms+input::TTL_MS).bind(input::LIVE_PLANS).fetch_optional(&mut *r.tx).await?.ok_or("Проверьте число активных планов")?
        };
        let out = r.process_plan(id, me, action, b).await?;
        r.tx.commit().await?;
        Ok(out)
    }
}
impl Request {
    async fn process_plan(&mut self, id: i64, me: i64, act: &str, b: &Value) -> Result<Value> {
        let lock = if act == "view" { "" } else { " FOR UPDATE" };
        let raw:String=query_scalar(&format!("SELECT to_jsonb(p)::text FROM import_plans p WHERE id=$1 AND user_id=$2 AND expires_at>$3{lock}")).bind(id).bind(me).bind(now()).fetch_optional(&mut *self.tx).await?.ok_or(MISSING)?;
        let p: Value = serde_json::from_str(&raw)?;
        let status = p["status"].as_str().ok_or(BAD)?;
        let mut out = json!({"plan_id":id,"kind":p["kind"],"rows":p["rows_count"],"expires_at":p["expires_at"].as_i64().ok_or(BAD)?/1000,"status":status});
        if act == "cancel" {
            if status == "applied" {
                return Err(STATE.into());
            }
            query("DELETE FROM import_plans WHERE id=$1")
                .bind(id)
                .execute(&mut *self.tx)
                .await?;
            return Ok(json!({"plan_id":id,"deleted":true}));
        }
        // Preview samples belong to the access scope in which they were computed.
        let mut visible = self.people().await?;
        if let Some(ids) = &mut visible {
            ids.sort_unstable();
        }
        let u = self.user().ok_or("Нет прав")?;
        let audience = auth::hash(
            &json!([
                u.role_id,
                u.role_kind,
                u.rights,
                u.pipeline_scope,
                u.pipeline_ids,
                u.group_id,
                u.deal_scope,
                visible
            ])
            .to_string(),
        );
        if status != "collecting" && p["summary_json"]["audience"] != audience {
            return Err(STALE.into());
        }
        if act == "view"
            || (act == "apply" && status == "applied")
            || (act == "compute" && matches!(status, "blocked" | "ready"))
        {
            if let Some(v) = p["summary_json"].as_object() {
                for k in [
                    "summary",
                    "samples",
                    "problems",
                    "problems_total",
                    "warnings",
                ] {
                    if let Some(x) = v.get(k) {
                        out[k] = x.clone()
                    }
                }
            }
            if status == "applied" {
                out["result"] = p["result_json"].clone()
            }
            return Ok(out);
        }
        let apply = act == "apply";
        if status != if apply { "ready" } else { "collecting" } {
            return Err(STATE.into());
        }
        let mut cols: Vec<String> = serde_json::from_value(p["columns_json"].clone())?;
        if matches!(act, "new" | "rows") {
            if b["rows"].is_null() && (act == "rows" || !b["columns"].is_null()) {
                return Err(BAD.into());
            }
            let rows = if b["rows"].is_null() {
                vec![]
            } else {
                input::normalize_rows(&b["rows"], &b["columns"])
                    .map_err(|e| format!("Проверьте таблицу. {}", e.text))?
            };
            let n = p["rows_count"].as_i64().ok_or(BAD)?;
            let mut bytes = p["rows_bytes"].as_i64().ok_or(BAD)?;
            for row in &rows {
                bytes += serde_json::to_string(row)?.len() as i64;
                for key in row.keys() {
                    if !cols.contains(key) {
                        cols.push(key.clone())
                    }
                    if cols.len() > input::ALL_COLUMNS {
                        return Err(BAD.into());
                    }
                }
            }
            let total = n + rows.len() as i64;
            if total > input::PLAN_ROWS as i64 || bytes > input::PLAN_BYTES {
                return Err("Проверьте размер таблицы".into());
            }
            query("INSERT INTO import_plan_rows(plan_id,seq,row_json) SELECT $1,$2::bigint+ord,v FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY AS r(v,ord)").bind(id).bind(n).bind(serde_json::to_string(&rows)?).execute(&mut *self.tx).await?;
            query("UPDATE import_plans SET rows_count=$2,rows_bytes=$3,columns_json=$4::jsonb WHERE id=$1").bind(id).bind(total).bind(bytes).bind(serde_json::to_string(&cols)?).execute(&mut *self.tx).await?;
            out["rows"] = json!(total);
            out["rows_received"] = json!(rows.len());
            if b["done"] != true {
                return Ok(out);
            }
        }
        let rows: Vec<String> = query_scalar(
            "SELECT row_json::text FROM import_plan_rows WHERE plan_id=$1 ORDER BY seq",
        )
        .bind(id)
        .fetch_all(&mut *self.tx)
        .await?;
        if rows.is_empty() {
            return Err("Проверьте строки загрузки".into());
        }
        let mut plan = self.prepare_sheet(&p, &cols, rows).await?;
        let actions = plan["actions"].take();
        plan.as_object_mut().ok_or(BAD)?.remove("actions");
        let digest = auth::hash(&actions.to_string());
        let blocked = plan["problems_total"] != 0;
        for (k, v) in plan.as_object().ok_or(BAD)? {
            out[k] = v.clone()
        }
        if !apply {
            plan["audience"] = json!(audience);
            plan["digest"] = json!(digest);
            let state = if blocked { "blocked" } else { "ready" };
            query("UPDATE import_plans SET status=$2,summary_json=$3::jsonb WHERE id=$1")
                .bind(id)
                .bind(state)
                .bind(plan.to_string())
                .execute(&mut *self.tx)
                .await?;
            out["status"] = json!(state);
        } else {
            if blocked || p["summary_json"]["digest"] != digest {
                return Err(STALE.into());
            }
            self.apply_sheet(id, me, &actions).await?;
            let ms = now();
            let result = json!({"applied":true,"applied_at":ms/1000,"summary":plan["summary"]});
            query("DELETE FROM import_plan_rows WHERE plan_id=$1")
                .bind(id)
                .execute(&mut *self.tx)
                .await?;
            query("UPDATE import_plans SET status='applied',result_json=$2::jsonb,applied_at=$3,expires_at=$4 WHERE id=$1").bind(id).bind(result.to_string()).bind(ms).bind(ms+input::SUMMARY_TTL_MS).execute(&mut *self.tx).await?;
            out["status"] = json!("applied");
            out["result"] = result;
            out["expires_at"] = json!((ms + input::SUMMARY_TTL_MS) / 1000);
        }
        Ok(out)
    }
}
impl Request {
    async fn apply_sheet(&mut self, plan: i64, me: i64, actions: &Value) -> Result<()> {
        let mut stages = HashMap::<i64, i64>::new();
        let mut people = HashMap::<i64, i64>::new();
        for a in actions.as_array().ok_or(BAD)? {
            if let Some(name) = a["pipeline"].as_str() {
                let pipe:i64=query_scalar("INSERT INTO pipelines(name,sort_order) SELECT $1,coalesce(max(sort_order),0)+1 FROM pipelines RETURNING id").bind(name).fetch_one(&mut *self.tx).await?;
                for (i, stage) in a["stages"].as_array().ok_or(BAD)?.iter().enumerate() {
                    let id=query_scalar("INSERT INTO stages(pipeline_id,name,kind,color,sort_order) VALUES($1,$2,$3,$4,$5) RETURNING id").bind(pipe).bind(stage[1].as_str()).bind(stage[2].as_str()).bind(stage[3].as_str()).bind(i as i64).fetch_one(&mut *self.tx).await?;
                    stages.insert(stage[0].as_i64().ok_or(BAD)?, id);
                }
                continue;
            }
            if let Some(name) = a["add_stage"].as_str() {
                let pipe = a["pipe"].as_i64().ok_or(BAD)?;
                let pos: i64 = query_scalar(
                    "SELECT sort_order+1 FROM stages WHERE pipeline_id=$1 AND id=$2 FOR UPDATE",
                )
                .bind(pipe)
                .bind(a["after"].as_i64())
                .fetch_one(&mut *self.tx)
                .await?;
                query("UPDATE stages SET sort_order=sort_order+1 WHERE pipeline_id=$1 AND sort_order>=$2").bind(pipe).bind(pos).execute(&mut *self.tx).await?;
                let id = query_scalar(
                    "INSERT INTO stages(pipeline_id,name,sort_order) VALUES($1,$2,$3) RETURNING id",
                )
                .bind(pipe)
                .bind(name)
                .bind(pos)
                .fetch_one(&mut *self.tx)
                .await?;
                stages.insert(a["tmp"].as_i64().ok_or(BAD)?, id);
                continue;
            }
            let mut data = a["data"].clone();
            if let Some(n) = data["stage_id"].as_i64()
                && n < 0
            {
                data["stage_id"] = json!(stages.get(&n).ok_or(BAD)?)
            }
            for kind in [Kind::Company, Kind::Contact] {
                let key = kind.names().1;
                let person = &a[key];
                let Some(id) = person["id"].as_i64() else {
                    continue;
                };
                if person["patch"].is_object() {
                    self.save(kind, Some(id), &person["patch"]).await?;
                    continue;
                }
                if person["create"].is_object() {
                    let mut create = person["create"].clone();
                    if kind == Kind::Contact && !data["company_id"].is_null() {
                        create["company_id"] = data["company_id"].clone()
                    }
                    let real = self.save(kind, None, &create).await?;
                    people.insert(id, real);
                }
                data[format!("{key}_id")] = json!(if id < 0 {
                    *people.get(&id).ok_or(BAD)?
                } else {
                    id
                });
            }
            let id = a["id"].as_i64();
            if data == json!({}) && a["contact"].is_null() {
                continue;
            }
            let deal = if data == json!({}) {
                id.ok_or(BAD)?
            } else {
                self.save_card(Kind::Deal, id, &data, false).await?
            };
            if let Some(ext) = a["external"].as_str().filter(|v| !v.is_empty()) {
                query("INSERT INTO migration_map(kind,src_id,crm_id) VALUES('deal',$1,$2) ON CONFLICT(kind,src_id) DO UPDATE SET crm_id=excluded.crm_id,job_id=NULL,merged=0,reason=NULL WHERE NOT EXISTS(SELECT FROM deals WHERE id=migration_map.crm_id AND deleted_at IS NULL) RETURNING crm_id").bind(ext).bind(deal).fetch_optional(&mut *self.tx).await?.ok_or(STALE)?;
            }
            if let Some(note) = a["note"].as_str().filter(|v| !v.is_empty()) {
                query("INSERT INTO notes(deal_id,user_id,body) VALUES($1,$2,$3)")
                    .bind(deal)
                    .bind(me)
                    .bind(note)
                    .execute(&mut *self.tx)
                    .await?;
            }
            query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                .bind(deal)
                .bind(me)
                .bind(format!("Загрузка из таблицы (план {plan})"))
                .execute(&mut *self.tx)
                .await?;
        }
        Ok(())
    }
}
