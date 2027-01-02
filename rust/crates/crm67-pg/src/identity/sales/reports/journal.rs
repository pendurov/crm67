// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use std::collections::HashMap;
impl Request {
    pub(in crate::identity::sales) async fn check_period(
        &mut self,
        from: &str,
        to: &str,
    ) -> Result<()> {
        if from.len()!=10 || to.len()!=10 || from>to || !query_scalar::<_,bool>("SELECT coalesce(crm67_due($2)-crm67_due($1) BETWEEN interval '0' AND interval '3660 days',false)").bind(from).bind(to).fetch_one(&mut *self.tx).await?{return Err("Проверьте период".into())}
        Ok(())
    }
    pub(super) async fn report_pipes(&mut self, raw: &str) -> Result<Vec<i64>> {
        let visible = self.pipelines().await?;
        if raw.is_empty() {
            return Ok(visible.into_iter().map(|v| v.0).collect());
        }
        let ids = raw
            .split(',')
            .map(str::parse)
            .collect::<std::result::Result<Vec<i64>, _>>()
            .map_err(|_| "Проверьте воронки")?;
        if ids.iter().any(|id| !visible.iter().any(|v| v.0 == *id)) {
            return Err("Нет прав".into());
        }
        Ok(ids)
    }
    pub async fn journal(
        &mut self,
        q: &HashMap<String, String>,
        summary: bool,
        limit: u16,
        offset: i64,
    ) -> Result<(Value, i64)> {
        let get = |key: &str| q.get(key).map_or("", String::as_str);
        let user = self.user().ok_or("Нет прав")?;
        if !can(user, REPORTS_JOURNAL) || !can(user, SEE_NOTES) {
            return Err("Нет прав".into());
        }
        let details = can(user, SEE_CONTACT_DETAILS);
        let unrestricted = get("pipeline_ids").is_empty()
            && user.pipeline_ids.is_none()
            && user.deal_scope == "all";
        let entities = unrestricted && can(user, SECTION_BASE);
        let access = unrestricted && (can(user, SETTINGS_USERS) || can(user, SETTINGS_ROLES));
        let (from, to) = (get("from"), get("to"));
        if !from.is_empty() || !to.is_empty() {
            self.check_period(
                if from.is_empty() { to } else { from },
                if to.is_empty() { from } else { to },
            )
            .await?;
        }
        let from = if from.is_empty() { "0001-01-02" } else { from };
        let to = if to.is_empty() { "9999-12-30" } else { to };
        let people = self.people().await?;
        let pipes = self.report_pipes(get("pipeline_ids")).await?;
        let ids = if get("user_ids").is_empty() {
            None
        } else {
            Some(
                get("user_ids")
                    .split(',')
                    .map(str::parse)
                    .collect::<std::result::Result<Vec<i64>, _>>()
                    .map_err(|_| "Проверьте сотрудников")?,
            )
        };
        let types = (!get("types").is_empty()).then(|| {
            get("types")
                .split(',')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        let search = get("q").trim();
        if !details && !search.is_empty() {
            return Err("Нет прав".into());
        }
        let start = if get("time_from").is_empty() {
            "00:00"
        } else {
            get("time_from")
        };
        let end = if get("time_to").is_empty() {
            "23:59"
        } else {
            get("time_to")
        };
        if !config::clock(start) || !config::clock(end) || end < start {
            return Err("Проверьте время".into());
        }
        let options = self.report_options().await?;
        let mut sql = include_str!("journal.sql").to_string();
        sql.push_str(if summary{include_str!("summary.sql")}else{
            ", page AS (SELECT * FROM filtered ORDER BY created_at DESC,key DESC LIMIT $13 OFFSET $14) SELECT coalesce(jsonb_agg(to_jsonb(page)-'local_at' ORDER BY created_at DESC,key DESC),'[]')::text,(SELECT count(*) FROM filtered) FROM page"
        });
        let stmt = query_as(&sql)
            .bind(from)
            .bind(to)
            .bind(people)
            .bind(pipes)
            .bind(entities)
            .bind(access)
            .bind(ids)
            .bind(types)
            .bind(summary || get("people") == "1")
            .bind(search)
            .bind(start)
            .bind(end);
        let (raw, total): (String, i64) = if summary {
            let days: Vec<i32> = serde_json::from_value(options["work_days"].clone())?;
            stmt.bind(options["work_start"].as_str())
                .bind(options["work_end"].as_str())
                .bind(days)
        } else {
            stmt.bind(i64::from(limit)).bind(offset.max(0))
        }
        .fetch_one(&mut *self.tx)
        .await?;
        let mut rows: Vec<Value> = serde_json::from_str(&raw)?;
        if summary {
            return Ok((
                json!({"users":rows,"types":crm_core::report_values::TYPES,"work":{"start":options["work_start"],"end":options["work_end"]}}),
                total,
            ));
        }
        if !details {
            for row in &mut rows {
                for key in ["entity_name", "event"] {
                    if let Some(v) = row[key].as_str() {
                        row[key] = json!(crm_core::sql::mask(v));
                    }
                }
            }
        }
        Ok((Value::Array(rows), total))
    }
}
