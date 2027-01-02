// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use crm_core::report_values::{guess_role, service_guess};
use std::collections::BTreeSet;

pub(super) fn clock(s: &str) -> bool {
    matches!(
        s.as_bytes(),
        [b'0'..=b'2', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
    ) && s < "24:00"
}
impl Request {
    pub(in crate::identity::sales) async fn report_options(&mut self) -> Result<Value> {
        let raw: Option<String> =
            query_scalar("SELECT value FROM app_settings WHERE key='report_settings'")
                .fetch_optional(&mut *self.tx)
                .await?;
        let mut options = json!({"work_days":[1,2,3,4,5],"work_start":"10:00","work_end":"19:00","abandon_days":7});
        if let Some(Value::Object(fields)) = raw.and_then(|v| serde_json::from_str(&v).ok()) {
            for (key, value) in fields {
                options[key] = value;
            }
        }
        Ok(options)
    }
    // Resolve the same defaults as the settings screen, once per report.
    pub(in crate::identity::sales) async fn report_rules(
        &mut self,
        pipes: &[i64],
    ) -> Result<Value> {
        let mut settings = self.report_options().await?;
        if !settings["service_users"].is_array() {
            let users: Vec<(i64, String, String)> = query_as("SELECT id,name,email FROM users")
                .fetch_all(&mut *self.tx)
                .await?;
            settings["service_users"] = json!(
                users
                    .into_iter()
                    .filter_map(|(id, name, email)| service_guess(&name, &email).then_some(id))
                    .collect::<Vec<_>>()
            );
        }
        let rows: Vec<(i64,String,String,Option<String>,bool)>=query_as(
          "SELECT s.id,s.name,s.kind,r.role,bool_or(r.role IS NOT NULL) OVER (PARTITION BY s.pipeline_id)
           FROM stages s LEFT JOIN report_stage_roles r ON r.stage_id=s.id WHERE s.pipeline_id=ANY($1)")
          .bind(pipes).fetch_all(&mut *self.tx).await?;
        let mut roles = json!({});
        for (id, name, kind, role, stored) in rows {
            let effective = if stored {
                role.as_deref().unwrap_or("")
            } else {
                guess_role(&name, &kind)
            };
            if !effective.is_empty() {
                roles[id.to_string()] = json!(effective);
            }
        }
        settings["stage_roles"] = roles;
        Ok(settings)
    }

    pub async fn report_config(&mut self, pipe: i64) -> Result<Value> {
        if !self.pipelines().await?.iter().any(|(id, _)| *id == pipe) {
            return Err("Запись не найдена".into());
        }
        let u = self.user().ok_or("Нет прав")?;
        let admin = can(u, SETTINGS_PIPELINES) && u.pipeline_ids.is_none();
        let mut settings = self.report_options().await?;
        let rows:Vec<(i64,String,String,i64,Option<String>)>=query_as("SELECT s.id,s.name,s.kind,s.sort_order,r.role FROM stages s LEFT JOIN report_stage_roles r ON r.stage_id=s.id WHERE s.pipeline_id=$1 ORDER BY sort_order,id").bind(pipe).fetch_all(&mut *self.tx).await?;
        let stored = rows.iter().any(|v| v.4.is_some());
        let mut roles = json!({});
        let mut stages = Vec::new();
        for (id, name, kind, order, role) in rows {
            let role = if stored {
                role.as_deref().unwrap_or("")
            } else {
                guess_role(&name, &kind)
            };
            if !role.is_empty() {
                roles[id.to_string()] = json!(role)
            }
            stages.push(json!({"id":id,"name":name,"kind":kind,"sort_order":order}));
        }
        let mut users = Vec::new();
        let mut service = Vec::new();
        if admin {
            let entries: Vec<(i64, String, String)> =
                query_as("SELECT id,name,email FROM users ORDER BY name,id")
                    .fetch_all(&mut *self.tx)
                    .await?;
            for (id, name, email) in entries {
                if service_guess(&name, &email) {
                    service.push(id)
                }
                users.push(json!({"id":id,"name":name,"email":email}));
            }
        }
        if !admin || !settings["service_users"].is_array() {
            settings["service_users"] = json!(service)
        }
        Ok(json!({"settings":settings,"stored":stored,"roles":roles,"users":users,"stages":stages}))
    }
}
impl Accounts {
    pub async fn update_report_config(&self, h: &HeaderMap, b: &Value) -> Result<()> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, &Method::PUT, "/api/reports/settings", "local", &route)
            .await?;
        if r.user().is_none_or(|u| u.pipeline_ids.is_some()) {
            return Err("Нет прав".into());
        }
        let pipe = b["pipeline_id"].as_i64().ok_or("Проверьте воронку")?;
        let current = r.report_config(pipe).await?;
        let err = "Проверьте настройки отчёта";
        let days: BTreeSet<u8> = serde_json::from_value(b["work_days"].clone()).map_err(|_| err)?;
        let start = b["work_start"].as_str().ok_or(err)?;
        let end = b["work_end"].as_str().ok_or(err)?;
        let abandon = b["abandon_days"]
            .as_i64()
            .filter(|n| (1..=90).contains(n))
            .ok_or(err)?;
        if days.is_empty()
            || days.iter().any(|n| *n > 6)
            || !clock(start)
            || !clock(end)
            || start >= end
        {
            return Err(err.into());
        }
        let ids: BTreeSet<i64> = serde_json::from_value(
            b.get("service_users")
                .unwrap_or(&current["settings"]["service_users"])
                .clone(),
        )
        .map_err(|_| err)?;
        if ids.iter().any(|id| {
            !current["users"]
                .as_array()
                .is_some_and(|users| users.iter().any(|u| u["id"] == *id))
        }) {
            return Err(err.into());
        }
        let settings = json!({"work_days":days,"work_start":start,"work_end":end,"abandon_days":abandon,"service_users":ids});
        query("INSERT INTO app_settings(key,value) VALUES('report_settings',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value").bind(settings.to_string()).execute(&mut *r.tx).await?;
        if let Some(roles) = b.get("roles") {
            query("DELETE FROM report_stage_roles r USING stages s WHERE r.stage_id=s.id AND s.pipeline_id=$1").bind(pipe).execute(&mut *r.tx).await?;
            for (k, v) in roles.as_object().ok_or(err)? {
                let id = k.parse::<i64>().map_err(|_| err)?;
                let role = v.as_str().ok_or(err)?;
                if role.is_empty() {
                    continue;
                }
                if !matches!(
                    role,
                    "first_touch" | "ping" | "replied" | "proposal" | "meeting"
                ) || k != &id.to_string()
                {
                    return Err(err.into());
                }
                let changed=query("INSERT INTO report_stage_roles(stage_id,role) SELECT id,$2 FROM stages WHERE id=$1 AND pipeline_id=$3").bind(id).bind(role).bind(pipe).execute(&mut *r.tx).await?;
                if changed.rows_affected() != 1 {
                    return Err(err.into());
                }
            }
        }
        r.tx.commit().await?;
        Ok(())
    }
}
