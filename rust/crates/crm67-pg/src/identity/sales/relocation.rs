// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! The CSV source survives a restart and is removed atomically on completion or cancellation.
use super::*;
use crm_core::migration_csv as amo;
use std::collections::{BTreeMap, BTreeSet};
mod apply;
mod media;
mod staff;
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
    pub async fn direct_access(&self, h: &HeaderMap) -> Result<()> {
        let mut r = self
            .relocation_request(h, &Method::POST, "/api/migration/connect")
            .await?;
        if query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM crm67_csv_source)")
            .fetch_one(&mut *r.tx)
            .await?
        {
            return Err(BUSY.into());
        }
        Ok(())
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
        let name = crm_core::import_input::sheet::cut(name.trim(), 160);
        if name.contains('\0') {
            return Err(BAD.into());
        }
        let progress = json!({"overview":amo::overview(&model,&name)});
        self.new_source(h, "amo-csv:file", &name, progress, raw)
            .await
    }
    pub async fn remote_source(&self, h: &HeaderMap, url: &str, overview: Value) -> Result<Value> {
        let name = crm_core::import_input::sheet::cut(
            overview["account"]["name"].as_str().unwrap_or(url),
            160,
        );
        self.new_source(
            h,
            url,
            &name,
            json!({"overview":overview}),
            b"null".to_vec(),
        )
        .await
    }
    // Never hold database locks while requesting data from another CRM.
    pub async fn remote_job(&self, h: &HeaderMap, m: &Method, path: &str) -> Result<Option<Value>> {
        let mut r = self.relocation_request(h, m, path).await?;
        let job = r.migration_view(&[]).await?;
        if !job["accountUrl"]
            .as_str()
            .is_some_and(|s| s.starts_with("https://"))
            || !matches!(job["status"].as_str(), Some("connected" | "planned"))
        {
            return Ok(None);
        }
        let owned:bool=query_scalar("SELECT EXISTS(SELECT FROM migration_jobs j JOIN crm67_csv_source s ON s.job_id=j.id WHERE j.id=$1 AND j.owner_id=$2)").bind(job["id"].as_i64()).bind(r.user().ok_or("Нет прав")?.id).fetch_one(&mut *r.tx).await?;
        if !owned {
            return Err(CONFLICT.into());
        }
        Ok(Some(job))
    }
    // A snapshot belongs to one owner and one ordered selection. No database lock
    // survives a request to the provider. A stale exporter cannot revive a cancelled job.
    pub async fn remote_checkpoint(
        &self,
        h: &HeaderMap,
        job: &Value,
        write: Option<(&[u8], u64)>,
    ) -> Result<(Vec<u8>, u64)> {
        let mut r = self
            .relocation_request(h, &Method::POST, "/api/migration/plan")
            .await?;
        let owner = r.user().ok_or("Нет прав")?.id;
        let id = job["id"].as_i64().ok_or(CONFLICT)?;
        let size: Option<i64> = query_scalar(
            "SELECT coalesce((progress_json->>'exportSize')::bigint,0)
           FROM migration_jobs WHERE id=$1 AND owner_id=$2 AND status IN ('connected','planned')
           AND account_url LIKE 'https://%' FOR UPDATE",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *r.tx)
        .await?;
        let size = size.ok_or(CONFLICT)?;
        if *job != r.migration_view(&[]).await? {
            return Err(CONFLICT.into());
        }
        if let Some((bytes, used)) = write {
            if bytes.len() > amo::MAX_BYTES as usize || used > amo::MAX_BYTES {
                return Err("Проверьте объём выгрузки. Выберите меньше воронок".into());
            }
            if query("UPDATE crm67_csv_source SET payload=$2 WHERE job_id=$1")
                .bind(id)
                .bind(bytes)
                .execute(&mut *r.tx)
                .await?
                .rows_affected()
                != 1
            {
                return Err(CONFLICT.into());
            }
            query("UPDATE migration_jobs SET progress_json=progress_json || jsonb_build_object('exportSize',$2::bigint) WHERE id=$1")
                .bind(id).bind(used as i64).execute(&mut *r.tx).await?;
            r.tx.commit().await?;
            return Ok((vec![], used));
        }
        let bytes: Vec<u8> = query_scalar("SELECT payload FROM crm67_csv_source WHERE job_id=$1")
            .bind(id)
            .fetch_one(&mut *r.tx)
            .await?;
        r.tx.commit().await?;
        Ok((bytes, size as u64))
    }
    async fn new_source(
        &self,
        h: &HeaderMap,
        url: &str,
        name: &str,
        progress: Value,
        raw: Vec<u8>,
    ) -> Result<Value> {
        let path = if url == "amo-csv:file" {
            "/api/migration/csv"
        } else {
            "/api/migration/connect"
        };
        let mut r = self.relocation_request(h, &Method::POST, path).await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        query("LOCK TABLE crm67_csv_source IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *r.tx)
            .await?;
        // amoCRM exports and CSV share numeric lead IDs. Reject a second amoCRM tenant.
        if url.starts_with("https://") && !url.contains(".bitrix24.") &&
            query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM migration_jobs WHERE status='done' AND account_url LIKE 'https://%' AND account_url NOT LIKE '%.bitrix24.%' AND account_url<>$1)").bind(url).fetch_one(&mut *r.tx).await?{
            return Err("Проверьте адрес. Ранее перенос выполнялся из другого аккаунта amoCRM".into())
        }
        let id:i64=query_scalar("INSERT INTO migration_jobs(owner_id,account_name,account_url,settings_json,progress_json)
        SELECT $1,$2,$4,'{\"files\":\"none\"}'::jsonb,$3::jsonb WHERE NOT EXISTS(
          SELECT FROM migration_jobs WHERE status IN ('connected','planned','exporting','loading','paused_auth') OR
          (status='failed_export' AND updated_at>to_char((now()-interval '24 hours') AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'))) RETURNING id")
            .bind(actor).bind(name).bind(progress.to_string()).bind(url).fetch_optional(&mut *r.tx).await?.ok_or(BUSY)?;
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
        snapshot: Option<(Value, Vec<u8>)>,
    ) -> Result<Value> {
        let (expected, hashes) = self.staff_passwords(h, path).await?;
        let mut r = self.relocation_request(h, m, path).await?;
        let actor = r.user().ok_or("Нет прав")?.id;
        let (id,state,cfg,progress,url):(i64,String,String,String,String)=query_as("SELECT j.id,status,settings_json::text,progress_json::text,account_url FROM migration_jobs j JOIN crm67_csv_source f ON f.job_id=j.id WHERE (j.owner_id=$1 OR $2) AND status IN ('connected','planned') FOR UPDATE OF j")
            .bind(actor).bind(path == "/api/migration/cancel").fetch_optional(&mut *r.tx).await?.ok_or(CONFLICT)?;
        let mut progress: Value = serde_json::from_str(&progress)?;
        let mut cfg: Value = serde_json::from_str(&cfg)?;
        let remote = url.starts_with("https://");
        if path.ends_with("/start") && expected != remote.then_some(id) {
            return Err(STALE.into());
        }
        if let Some((before, raw)) = snapshot {
            if !remote || !path.ends_with("/plan") || before != r.migration_view(&[]).await? {
                return Err(CONFLICT.into());
            }
            if raw.len() > amo::MAX_BYTES as usize {
                return Err("Проверьте объём выгрузки. Выберите меньше воронок".into());
            }
            query("UPDATE crm67_csv_source SET payload=$2 WHERE job_id=$1")
                .bind(id)
                .bind(raw)
                .execute(&mut *r.tx)
                .await?;
        } else if remote && path.ends_with("/plan") {
            return Err(CONFLICT.into());
        }
        let mut saved = media::Saved::default();
        let mut report = json!({});
        let next = match path {
            "/api/migration/cancel" => "cancelled",
            "/api/migration/settings" => {
                let next = r.csv_settings(b, &progress["overview"], actor).await?;
                r.new_staff(&next, &progress["overview"]).await?;
                let selection = |v: &Value| {
                    v["pipelines"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|p| p["id"].as_i64())
                        .collect::<Vec<_>>()
                };
                let reuse = remote
                    && cfg["files"] == next["files"]
                    && cfg["loose"] == next["loose"]
                    && selection(&cfg) == selection(&next);
                if remote && !reuse {
                    query("UPDATE crm67_csv_source SET payload=$2 WHERE job_id=$1")
                        .bind(id)
                        .bind(b"null".to_vec())
                        .execute(&mut *r.tx)
                        .await?;
                }
                let size = if reuse {
                    progress["exportSize"].as_u64().unwrap_or_default()
                } else {
                    0
                };
                cfg = next;
                progress = json!({"overview":progress["overview"],"exportSize":size});
                "connected"
            }
            "/api/migration/plan" | "/api/migration/start" => {
                if path.ends_with("start") && state != "planned" {
                    return Err(CONFLICT.into());
                }
                cfg = r.csv_settings(&cfg, &progress["overview"], actor).await?;
                let bytes: Vec<u8> =
                    query_scalar("SELECT payload FROM crm67_csv_source WHERE job_id=$1")
                        .bind(id)
                        .fetch_one(&mut *r.tx)
                        .await?;
                let model = if remote {
                    tokio::task::spawn_blocking(move || {
                        serde_json::from_slice::<amo::Model>(&bytes)
                    })
                    .await??
                } else {
                    parse(bytes).await?.0
                };
                if (cfg["loose"] == true) != model.loose.is_some()
                    || cfg["pipelines"]
                        .as_array()
                        .ok_or(BAD)?
                        .iter()
                        .any(|p| !model.pipelines.iter().any(|v| p["id"] == v.source_id))
                {
                    return Err(CONFLICT.into());
                }
                let mut plan = r.csv_plan(&model, &cfg).await?;
                let staff = r.new_staff(&cfg, &progress["overview"]).await?;
                staff::include(&mut plan, &staff)?;
                if path.ends_with("plan") {
                    progress["plan"] = plan;
                    "planned"
                } else {
                    if plan != progress["plan"] {
                        return Err(STALE.into());
                    }
                    r.insert_staff(actor, &mut cfg, staff, hashes).await?;
                    saved = media::prepare(&model, &plan).await?;
                    report = r.csv_apply(id, actor, &model, &cfg, &plan, &saved).await?;
                    progress =
                        json!({"pipelines":report["progress"].take(),"loose":report["loose"]});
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
        // On an ambiguous commit result PostgreSQL may have persisted the references.
        saved.keep();
        r.tx.commit().await?;
        Ok(view)
    }
}

impl Request {
    async fn csv_settings(&mut self, b: &Value, ov: &Value, me: i64) -> Result<Value> {
        let loose = b["loose"] == true;
        let files = match b["files"].as_str() {
            None if b["files"].is_null() => "none",
            Some("none") => "none",
            Some(f @ ("all" | "open")) if ov["direct"] == true => f,
            _ => return Err(BAD.into()),
        };
        if loose && ov["direct"] != true {
            return Err(BAD.into());
        }
        let mut pipes = vec![];
        let mut selected = BTreeSet::new();
        for p in b["pipelines"].as_array().ok_or(BAD)? {
            let id = p["id"].as_u64().filter(|n| *n > 0).ok_or(BAD)?;
            let src = ov["pipelines"]
                .as_array()
                .ok_or(BAD)?
                .iter()
                .find(|p| p["id"] == id)
                .ok_or(BAD)?;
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
        if pipes.is_empty() && !loose {
            return Err(BAD.into());
        }
        let mut users = json!({});
        let mut checked = BTreeSet::new();
        let people = ov["users"].as_array().ok_or(BAD)?;
        let emails = people
            .iter()
            .filter(|u| b["users"][u["id"].as_str().unwrap_or_default()]["mode"] == "create")
            .filter_map(|u| u["email"].as_str())
            .map(|e| e.trim().to_lowercase())
            .collect::<Vec<_>>();
        let mut existing = BTreeMap::new();
        if !emails.is_empty() && ov["direct"] == true {
            existing = query_as::<_, (String, i64)>(
                "SELECT lower(email),id FROM users WHERE lower(email)=ANY($1)",
            )
            .bind(emails)
            .fetch_all(&mut *self.tx)
            .await?
            .into_iter()
            .collect();
        }
        for u in people {
            let key = u["id"].as_str().ok_or(BAD)?;
            let choice = &b["users"][key];
            let id = match choice["mode"].as_str() {
                Some("create") if ov["direct"] == true => {
                    let email = u["email"]
                        .as_str()
                        .unwrap_or_default()
                        .trim()
                        .to_lowercase();
                    let Some(&id) = existing.get(&email) else {
                        users[key] = json!({"mode":"create","roleId":choice["roleId"]});
                        continue;
                    };
                    id
                }
                Some("user") => choice["userId"].as_i64().ok_or(BAD)?,
                Some("me") | None => me,
                _ => return Err(BAD.into()),
            };
            if checked.insert(id) {
                self.check_owner(Kind::Deal, Some(id)).await?
            }
            users[key] = if choice["mode"] != "user" && choice["mode"] != "create" {
                json!({"mode":"me"})
            } else {
                json!({"mode":"user","userId":id})
            };
        }
        Ok(json!({"pipelines":pipes,"loose":loose,"files":files,"users":users}))
    }
}
