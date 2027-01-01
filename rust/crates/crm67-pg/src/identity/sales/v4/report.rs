// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub(super) async fn integration_report(
        &mut self,
        tab: &str,
        q: &[(String, String)],
    ) -> Result<Reply> {
        let arg = |k: &str| q.iter().find(|p| p.0 == k).map_or("", |p| p.1.as_str());
        let ids = |key: &str| {
            q.iter()
                .filter(|(k, _)| k.strip_suffix("[]").unwrap_or(k) == key)
                .map(|(_, v)| number(v))
                .collect::<Result<Vec<_>>>()
        };
        let mut pipes = ids("pipeline_id")?;
        let owners = ids("responsible_user_id")?;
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
        if tab == "stage_times" && pipes.len() != 1 {
            return Err(BAD.into());
        }
        let day = |s: &str| -> Result<Option<String>> {
            if s.is_empty() {
                return Ok(None);
            }
            if s.len() == 10 && s.as_bytes()[4] == b'-' {
                return Ok(Some(s.to_owned()));
            }
            let seconds = s
                .parse::<i64>()
                .ok()
                .filter(|s| (0..=253402289999).contains(s))
                .ok_or(BAD)?;
            Ok(Some(format!("@{seconds}")))
        };
        let (from,to):(String,String)=query_as("WITH args AS (SELECT $1::text a,$2::text b,(now() AT TIME ZONE 'Europe/Moscow')::date today)
 SELECT CASE WHEN a LIKE '@%' THEN to_char(to_timestamp(substr(a,2)::bigint) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') ELSE coalesce(a,to_char(today-29,'YYYY-MM-DD')) END,
 CASE WHEN b LIKE '@%' THEN to_char(to_timestamp(substr(b,2)::bigint) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') ELSE coalesce(b,to_char(today,'YYYY-MM-DD')) END FROM args")
 .bind(day(arg("from"))?).bind(day(arg("to"))?).fetch_one(&mut *self.tx).await?;
        self.check_period(&from, &to).await?;
        let mut settings = self.report_options().await?;
        if !arg("abandon_days").is_empty() {
            settings["abandon_days"] = json!(number(arg("abandon_days"))?.min(365))
        }
        let input = json!({"settings":settings,"new":tab=="reaction"||tab=="report"&&arg("scope")!="all","offset":0,"limit":50,"mode":"both","details":arg("with")=="deals"});
        let part = match tab {
            "compare" => include_str!("../reports/compare.sql"),
            "report" => include_str!("../reports/rop.sql"),
            "reaction" => include_str!("reaction.sql"),
            "stage_times" => include_str!("stage_times.sql"),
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
        data["work_hours"] = json!({"days":settings["work_days"],"start":settings["work_start"],"end":settings["work_end"]});
        if tab == "stage_times" {
            data["pipeline_id"] = json!(pipes[0]);
            data["from"] = json!(from);
            data["to"] = json!(to)
        } else {
            data["pipeline_id"] = json!(pipes);
            data["period"]["from"] = json!(from);
            data["period"]["to"] = json!(to);
        }
        if tab == "compare" {
            data["metrics"] = serde_json::from_str(crm_core::report_values::METRICS)?;
        }
        Ok((200, data))
    }
}
