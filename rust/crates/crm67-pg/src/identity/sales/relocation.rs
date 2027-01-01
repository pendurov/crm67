// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! The CSV source survives a restart and is removed atomically on completion or cancellation.
use super::*;
use crm_core::migration_csv as amo;
use std::collections::{BTreeMap, BTreeSet};
mod apply;
const BAD: &str = "Проверьте параметры переноса";
const CONFLICT: &str = "Состояние переезда изменилось";
const STALE: &str = "База изменилась после плана";
const BUSY: &str = "Уже есть активный переезд";

async fn parse(bytes: Vec<u8>) -> Result<(amo::Model, Vec<u8>)> {
    tokio::task::spawn_blocking(move || {
        let text = amo::decode(&bytes);
        if text.contains('\0') {
            return Err(BAD.into());
        }
        match amo::read(&text) {
            Ok(m) => Ok((m, bytes)),
            Err(amo::Fail::Human(e)) => Err(format!("Проверьте файл. {e}").into()),
            Err(amo::Fail::Io(e)) => Err(e.into()),
        }
    })
    .await?
}
impl Accounts {
    async fn relocation_request(&self, h: &HeaderMap, m: &Method, path: &str) -> Result<Request> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let r = self.request(h, m, path, "local", &route).await?;
        if r.user()
            .is_none_or(|u| u.role_kind != "owner" || u.pipeline_ids.is_some())
        {
            return Err("Нет прав".into());
        }
        Ok(r)
    }
    pub async fn csv_access(&self, h: &HeaderMap) -> Result<()> {
        self.relocation_request(h, &Method::POST, "/api/migration/csv")
            .await?;
        Ok(())
    }
    pub async fn csv_source(&self, h: &HeaderMap, name: &str, bytes: Vec<u8>) -> Result<Value> {
        if name.trim().is_empty() {
            return Err("Укажите имя файла".into());
        }
        if bytes.is_empty() {
            return Err("Файл пустой".into());
        }
        let (model, raw) = parse(bytes).await?;
        let mut r = self
            .relocation_request(h, &Method::POST, "/api/migration/csv")
            .await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let name = crm_core::import_input::sheet::cut(name.trim(), 160);
        if name.contains('\0') {
            return Err(BAD.into());
        }
        let progress = json!({"overview":amo::overview(&model,&name)});
        let id:i64=query_scalar("INSERT INTO migration_jobs(owner_id,account_name,account_url,settings_json,progress_json)
        SELECT $1,$2,'amo-csv:file','{\"files\":\"none\"}'::jsonb,$3::jsonb WHERE NOT EXISTS(
          SELECT FROM migration_jobs WHERE status IN ('connected','planned','exporting','loading','paused_auth') OR
          (status='failed_export' AND updated_at>to_char((now()-interval '24 hours') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'))) RETURNING id")
            .bind(actor).bind(name).bind(progress.to_string()).fetch_optional(&mut *r.tx).await?.ok_or(BUSY)?;
        query("INSERT INTO crm67_csv_source(job_id,payload) VALUES ($1,$2)")
            .bind(id)
            .bind(raw)
            .execute(&mut *r.tx)
            .await?;
        let view = r.migration_view(&[]).await?;
        r.tx.commit().await?;
        Ok(view)
    }
    pub async fn relocation(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        b: &Value,
    ) -> Result<Value> {
        let mut r = self.relocation_request(h, m, path).await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let (id,state,cfg,progress):(i64,String,String,String)=query_as("SELECT j.id,status,settings_json::text,progress_json::text FROM migration_jobs j JOIN crm67_csv_source f ON f.job_id=j.id WHERE (j.owner_id=$1 OR $2) AND status IN ('connected','planned') FOR UPDATE OF j")
            .bind(actor).bind(path == "/api/migration/cancel").fetch_optional(&mut *r.tx).await?.ok_or(CONFLICT)?;
        let mut progress: Value = serde_json::from_str(&progress)?;
        let mut cfg: Value = serde_json::from_str(&cfg)?;
        let mut report = json!({});
        let next = match path {
            "/api/migration/cancel" => "cancelled",
            "/api/migration/settings" => {
                cfg = r.csv_settings(b, &progress["overview"], actor).await?;
                progress = json!({"overview":progress["overview"]});
                "connected"
            }
            "/api/migration/plan" | "/api/migration/start" => {
                if path.ends_with("start") && state != "planned" {
                    return Err(CONFLICT.into());
                }
                cfg = r.csv_settings(&cfg, &progress["overview"], actor).await?;
                let bytes = query_scalar("SELECT payload FROM crm67_csv_source WHERE job_id=$1")
                    .bind(id)
                    .fetch_one(&mut *r.tx)
                    .await?;
                let (model, _) = parse(bytes).await?;
                let plan = r.csv_plan(&model, &cfg).await?;
                if path.ends_with("plan") {
                    progress["plan"] = plan;
                    "planned"
                } else {
                    if plan != progress["plan"] {
                        return Err(STALE.into());
                    }
                    report = r.csv_apply(id, actor, &model, &cfg, &plan).await?;
                    progress = json!({"pipelines":report["progress"].take()});
                    report.as_object_mut().ok_or(BAD)?.remove("progress");
                    "done"
                }
            }
            _ => return Err(BAD.into()),
        };
        let finished = matches!(next, "cancelled" | "done");
        if finished {
            query("DELETE FROM crm67_csv_source WHERE job_id=$1")
                .bind(id)
                .execute(&mut *r.tx)
                .await?;
            if next == "cancelled" {
                progress = json!({});
                cfg = json!({});
            }
        }
        query("UPDATE migration_jobs SET status=$2,settings_json=$3::jsonb,progress_json=$4::jsonb,report_json=$5::jsonb,
          updated_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),
          finished_at=CASE WHEN $6 THEN to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') END WHERE id=$1")
        .bind(id).bind(next).bind(cfg.to_string()).bind(progress.to_string()).bind(report.to_string()).bind(finished).execute(&mut *r.tx).await?;
        let view = r.migration_view(&[]).await?;
        r.tx.commit().await?;
        Ok(view)
    }
}

impl Request {
    async fn csv_settings(&mut self, b: &Value, ov: &Value, me: i64) -> Result<Value> {
        let mut pipes = vec![];
        let mut selected = BTreeSet::new();
        for p in b["pipelines"].as_array().ok_or(BAD)? {
            let id = p["id"].as_u64().filter(|n| *n > 0).ok_or(BAD)?;
            let src = &ov["pipelines"][id as usize - 1];
            if src["id"] != id || !selected.insert(id) {
                return Err(BAD.into());
            }
            let mut item = json!({"id":id,"name":src["name"],"archive":p["archive"]==true});
            if !p["targetName"].is_null() {
                let name = p["targetName"].as_str().ok_or(BAD)?.trim();
                if name.is_empty() || name.encode_utf16().count() > 100 {
                    return Err(BAD.into());
                }
                item["targetName"] = json!(name)
            }
            pipes.push(item);
        }
        if pipes.is_empty() {
            return Err(BAD.into());
        }
        let mut users = json!({});
        let mut checked = BTreeSet::new();
        for u in ov["users"].as_array().ok_or(BAD)? {
            let key = u["id"].as_str().ok_or(BAD)?;
            let choice = &b["users"][key];
            let id = match choice["mode"].as_str() {
                Some("user") => choice["userId"].as_i64().ok_or(BAD)?,
                Some("me") | None => me,
                _ => return Err(BAD.into()),
            };
            if checked.insert(id) {
                self.check_owner(Kind::Deal, Some(id)).await?
            }
            users[key] = if choice["mode"] != "user" {
                json!({"mode":"me"})
            } else {
                json!({"mode":"user","userId":id})
            };
        }
        Ok(json!({"pipelines":pipes,"loose":false,"files":"none","users":users}))
    }
}
