// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;

impl Request {
    pub(super) async fn integration_report(
        &mut self,
        tab: &str,
        q: &[(String, String)],
    ) -> Result<Reply> {
        let arg = |k: &str| q.iter().find(|p| p.0 == k).map_or("", |p| p.1.as_str());
        let mut pipes = report_ids(q, "pipeline_id")?;
        if tab == "stage_times" && pipes.len() != 1 {
            return Err(MISSING.into());
        }
        let owners = report_ids(q, "responsible_user_id")?;
        let people = (!owners.is_empty()).then_some(owners);
        let all: Vec<i64> = query_scalar(
            "SELECT id FROM pipelines WHERE archived_at IS NULL ORDER BY sort_order,id",
        )
        .fetch_all(&mut *self.tx)
        .await?;
        if pipes.is_empty() {
            pipes = all
        } else if pipes.iter().any(|n| !all.contains(n)) {
            return Err(MISSING.into());
        }
        let day = |s: &str| -> Result<Option<String>> {
            if s.is_empty() {
                return Ok(None);
            }
            if s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
                return Ok(Some(s.to_owned()));
            }
            let seconds = s
                .parse::<i64>()
                .ok()
                .filter(|s| tab == "stage_times" || (1..4102444800).contains(s))
                .ok_or(BAD)?;
            Ok(Some(format!("@{seconds}")))
        };
        let mut settings = if tab == "stage_times" {
            self.report_options().await?
        } else {
            self.report_rules(&pipes).await?
        };
        let hours = json!({"work_days":settings["work_days"],"work_start":settings["work_start"],"work_end":settings["work_end"]});
        let start = day(arg("from"))?;
        let end = day(arg("to"))?;
        if tab == "stage_times" {
            let raw: String = query_scalar(include_str!("stage_times.sql"))
                .bind(start)
                .bind(end)
                .bind(pipes[0])
                .bind(&people)
                .bind(hours.to_string())
                .fetch_optional(&mut *self.tx)
                .await?
                .ok_or(BAD)?;
            let mut data: Value = serde_json::from_str(&raw)?;
            data["pipeline_id"] = json!(pipes[0]);
            data["responsible_user_id"] = json!(people);
            data["work_hours"] = hours;
            return Ok((200, data));
        }
        let (from,to):(String,String)=query_as("WITH args AS (SELECT $1::text a,$2::text b),
        dates AS (SELECT CASE WHEN a LIKE '@%' THEN (to_timestamp(substr(a,2)::bigint) AT TIME ZONE 'Europe/Moscow')::date ELSE (crm67_due(a) AT TIME ZONE 'UTC')::date END start_day,
          CASE WHEN b IS NULL THEN (now() AT TIME ZONE 'Europe/Moscow')::date WHEN b LIKE '@%' THEN (to_timestamp(substr(b,2)::bigint) AT TIME ZONE 'Europe/Moscow')::date ELSE (crm67_due(b) AT TIME ZONE 'UTC')::date END end_day FROM args)
        SELECT to_char(coalesce(start_day,end_day-29),'YYYY-MM-DD'),to_char(end_day,'YYYY-MM-DD') FROM dates
        WHERE (start_day IS NOT NULL OR $1 IS NULL) AND end_day IS NOT NULL")
        .bind(start).bind(end).fetch_optional(&mut *self.tx).await?.ok_or(BAD)?;
        self.check_period(&from, &to).await?;
        if !arg("abandon_days").is_empty() {
            settings["abandon_days"] = json!(number(arg("abandon_days"))?.min(365))
        }
        let input = json!({"settings":settings,"compare":tab=="compare","new":tab=="reaction"||tab=="report"&&arg("scope")!="all","offset":0,"limit":50,"mode":"both","details":arg("with").split(',').any(|v| v.trim()=="deals")});
        let part = match tab {
            "compare" => include_str!("../reports/compare.sql"),
            "report" => include_str!("../reports/rop.sql"),
            "reaction" => include_str!("reaction.sql"),
            _ => return Err(BAD.into()),
        };
        let sql = format!("{}\n{part}", include_str!("../reports/facts.sql"));
        let raw: String = query_scalar(&sql)
            .bind(&from)
            .bind(&to)
            .bind(&pipes)
            .bind(&people)
            .bind(input.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        let mut data: Value = serde_json::from_str(&raw)?;
        data.as_object_mut().ok_or(BAD)?.remove("page");
        data["responsible_user_id"] = json!(people);
        data["work_hours"] = hours;
        data["pipeline_id"] = json!(pipes);
        data["period"]["from"] = json!(from);
        data["period"]["to"] = json!(to);
        if tab == "report" && input["details"] != true {
            data.as_object_mut().ok_or(BAD)?.remove("deals");
        }
        if tab == "compare" {
            data["metrics"] = serde_json::from_str(crm_core::report_values::METRICS)?;
        }
        Ok((200, data))
    }
}

// The top-level selector takes precedence over its nested alias.
fn report_ids(q: &[(String, String)], name: &str) -> Result<Vec<i64>> {
    for key in [name.to_owned(), format!("filter[{name}]")] {
        let mut ids = Vec::new();
        for (k, v) in q {
            let Some(tail) = k.strip_prefix(&key) else {
                continue;
            };
            if !tail.is_empty()
                && !tail
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .is_some_and(|s| s.bytes().all(|c| c.is_ascii_digit()))
            {
                return Err(BAD.into());
            }
            for value in v.split(',') {
                let id = number(value.trim())?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if !ids.is_empty() {
            return Ok(ids);
        }
    }
    Ok(Vec::new())
}
