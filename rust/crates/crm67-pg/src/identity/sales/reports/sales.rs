// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use std::collections::HashMap;
type Params = HashMap<String, String>;
const BAD: &str = "Проверьте отчёт";
impl Request {
    pub async fn report_rows(&mut self, q: &Params) -> Result<Value> {
        // Cursor contains only filters. Recheck the caller's current rights on every page.
        let filters: Params = serde_json::from_str(q.get("token").ok_or(BAD)?).map_err(|_| BAD)?;
        let tab = match q.get("list").map(String::as_str) {
            Some("control") => "control",
            Some("reason" | "abandoned") => "rop",
            _ => return Err(BAD.into()),
        };
        self.sales_report(&filters, tab, Some(q)).await
    }
    pub async fn sales_report(
        &mut self,
        q: &Params,
        tab: &str,
        page: Option<&Params>,
    ) -> Result<Value> {
        let get = |k: &str| q.get(k).map_or("", String::as_str);
        let u = self.user().ok_or("Нет прав")?;
        let right = match tab {
            "control" => REPORTS_CONTROL,
            "compare" => REPORTS_COMPARE,
            "rop" => REPORTS_ROP,
            _ => return Err(BAD.into()),
        };
        if !can(u, right) {
            return Err("Нет прав".into());
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        let (from, to) = (get("from"), get("to"));
        self.check_period(from, to).await?;
        let pipes = self.report_pipes(get("pipeline_ids")).await?;
        let mut people = self.people().await?;
        if !get("owner_ids").is_empty() {
            let ids = get("owner_ids")
                .split(',')
                .map(str::parse)
                .collect::<std::result::Result<Vec<i64>, _>>()
                .map_err(|_| BAD)?;
            if people
                .as_ref()
                .is_some_and(|set| ids.iter().any(|n| !set.contains(n)))
            {
                return Err("Нет прав".into());
            }
            people = Some(ids)
        }
        let options = self.report_rules(&pipes).await?;
        let mut filters = json!({"settings":options,"compare":tab=="compare","new":get("scope")=="new","mode":"both","offset":0,"limit":50});
        if let Some(page) = page {
            for k in ["mode", "list", "reason"] {
                if let Some(v) = page.get(k) {
                    filters[k] = json!(v)
                }
            }
            for (k, max) in [("offset", i64::MAX), ("limit", 200), ("stage", i64::MAX)] {
                if let Some(s) = page.get(k) {
                    filters[k] = json!(s.parse::<i64>().map_err(|_| BAD)?.clamp(0, max))
                }
            }
        }
        let mut sql = include_str!("facts.sql").to_string();
        if let Some(drill) = q.get("drill") {
            let parts = drill.split('.').collect::<Vec<_>>();
            let ["funnel", metric @ ("now" | "reached"), stage] = parts.as_slice() else {
                return Err(BAD.into());
            };
            if tab != "rop" {
                return Err(BAD.into());
            }
            filters["drill"] = json!(drill);
            filters["metric"] = json!(metric);
            filters["stage"] = json!(stage.parse::<i64>().map_err(|_| BAD)?);
            sql.push_str(include_str!("drill.sql"));
            let raw: String = query_scalar(&sql)
                .bind(from)
                .bind(to)
                .bind(pipes)
                .bind(people)
                .bind(filters.to_string())
                .fetch_optional(&mut *self.tx)
                .await?
                .ok_or(BAD)?;
            let mut result = serde_json::from_str(&raw)?;
            if !details {
                mask(&mut result);
            }
            return Ok(result);
        }
        sql.push_str(match tab {
            "control" => include_str!("control.sql"),
            "compare" => include_str!("compare.sql"),
            _ => include_str!("rop.sql"),
        });
        let raw: String = query_scalar(&sql)
            .bind(from)
            .bind(to)
            .bind(pipes)
            .bind(people)
            .bind(filters.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        let mut data: Value = serde_json::from_str(&raw)?;
        if page.is_some() {
            data = data["page"].take()
        } else {
            let obj = data.as_object_mut().ok_or(BAD)?;
            obj.remove("page");
            if tab == "compare" {
                data["metrics"] = serde_json::from_str(crm_core::report_values::METRICS)?;
            } else {
                let cursor = ["from", "to", "pipeline_ids", "owner_ids", "scope"]
                    .map(|k| (k, get(k)))
                    .into_iter()
                    .collect::<HashMap<_, _>>();
                data["rows_token"] = json!(serde_json::to_string(&cursor)?);
            }
            data["settings"] = json!({"work_start":options["work_start"],"work_end":options["work_end"],"abandon_days":options["abandon_days"]});
        }
        if !details {
            mask(&mut data)
        }
        Ok(data)
    }
}
fn mask(v: &mut Value) {
    match v {
        Value::Array(rows) => rows.iter_mut().for_each(mask),
        Value::Object(row) => {
            for (k, v) in row {
                if let Some(s) = v.as_str()
                    && matches!(
                        k.as_str(),
                        "name" | "source" | "reason" | "owner" | "stage" | "overdue_type"
                    )
                {
                    *v = json!(crm_core::sql::mask(s))
                } else {
                    mask(v)
                }
            }
        }
        _ => {}
    }
}
