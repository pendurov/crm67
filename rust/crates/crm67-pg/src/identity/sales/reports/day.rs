// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use std::collections::HashMap;
impl Request {
    pub async fn workday(&mut self, q: &HashMap<String, String>, team: bool) -> Result<Value> {
        let get = |k: &str| q.get(k).map_or("", String::as_str);
        let u = self.user().ok_or("Нет прав")?;
        let me = u.id;
        let owner = if get("owner_id").is_empty() {
            me
        } else {
            get("owner_id")
                .parse()
                .map_err(|_| "Проверьте сотрудника")?
        };
        if !can(u, REPORTS_DAY)
            || ((team || owner != me) && (!can(u, REPORTS_COMPARE) || !can(u, SEE_NOTES)))
            || u.role_kind == "guest"
        {
            return Err("Нет прав".into());
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        let notes = can(u, SEE_NOTES);
        let inbox = can(u, SECTION_INBOX);
        let unrestricted = u.pipeline_ids.is_none();
        let people = self.people().await?;
        if people.as_ref().is_some_and(|ids| !ids.contains(&owner)) {
            return Err("Нет прав".into());
        }
        let pipes = self.report_pipes(get("pipeline_ids")).await?;
        let all = unrestricted && self.pipelines().await?.len() == pipes.len();
        let kind = match get("period") {
            "" | "day" => "day",
            other @ ("week" | "range" | "month") => other,
            _ => return Err("Проверьте период".into()),
        };
        let anchor = get("date");
        if !anchor.is_empty() || kind == "range" {
            self.check_period(anchor, anchor).await?
        }
        if kind == "range" {
            self.check_period(get("to"), get("to")).await?
        }
        let mut sql = include_str!("work.sql").to_owned();
        sql.push_str(if team {
            include_str!("team.sql")
        } else {
            include_str!("day.sql")
        });
        let raw: String = query_scalar(&sql)
            .bind(kind)
            .bind(anchor)
            .bind(if kind == "range" { get("to") } else { "" })
            .bind(pipes)
            .bind(people)
            .bind(if team { None } else { Some(owner) })
            .bind(all)
            .bind(notes)
            .bind(inbox)
            .fetch_one(&mut *self.tx)
            .await?;
        let mut result: Value = serde_json::from_str(&raw)?;
        if !team && result["owner"].is_null() {
            return Err("Запись не найдена".into());
        }
        if !details {
            mask_day(&mut result);
        }
        Ok(result)
    }
}
fn mask_day(v: &mut Value) {
    match v {
        Value::Array(rows) => rows.iter_mut().for_each(mask_day),
        Value::Object(row) => {
            for (k, v) in row {
                if let Some(s) = v.as_str()
                    && matches!(
                        k.as_str(),
                        "name"
                            | "title"
                            | "deal_name"
                            | "event"
                            | "contact_name"
                            | "company_name"
                            | "contact_phone"
                            | "source"
                            | "stage"
                    )
                {
                    *v = json!(crm_core::sql::mask(s))
                } else {
                    mask_day(v)
                }
            }
        }
        _ => {}
    }
}
