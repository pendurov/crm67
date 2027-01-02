// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! Indexed status pairs are OR'ed per side. Different sides and fields intersect.
use super::*;
use std::collections::BTreeMap;
#[derive(Default)]
struct Pair {
    stage: Option<i64>,
    pipeline: Option<i64>,
}
#[derive(Default)]
pub(super) struct Nested {
    contacts: Vec<i64>,
    companies: Vec<i64>,
    stages: BTreeMap<(&'static str, i64), Pair>,
    fields: serde_json::Map<String, Value>,
}
// Normalize only known list parameters. Preserve commas inside explicit array items.
pub(super) fn lists(args: &[(String, String)]) -> Vec<(String, String)> {
    let mut result = Vec::with_capacity(args.len());
    for (key, value) in args {
        let base = key
            .strip_suffix(']')
            .and_then(|k| k.rsplit_once('['))
            .filter(|(_, index)| index.is_empty() || index.parse::<u32>().is_ok())
            .map_or(key.as_str(), |(stem, _)| stem);
        if matches!(
            base,
            "group_by"
                | "filter[id]"
                | "filter[responsible_user_id]"
                | "filter[created_by]"
                | "filter[updated_by]"
                | "filter[contact_id]"
                | "filter[company_id]"
                | "filter[entity_id]"
                | "filter[pipeline_id]"
                | "filter[status_id]"
                | "filter[sources]"
                | "filter[tags]"
                | "filter[type]"
                | "filter[note_type]"
                | "filter[task_type]"
        ) {
            if key == base && value.contains(',') {
                result.extend(
                    value
                        .split(',')
                        .map(|v| (base.to_owned(), v.trim().to_owned())),
                );
            } else {
                result.push((base.to_owned(), value.clone()));
            }
        } else {
            result.push((key.clone(), value.clone()));
        }
    }
    result
}
impl Nested {
    pub(super) fn take(&mut self, area: &str, key: &str, v: &str) -> Result<bool> {
        if area == "leads" && matches!(key, "filter[contact_id]" | "filter[company_id]") {
            let ids = if key == "filter[contact_id]" {
                &mut self.contacts
            } else {
                &mut self.companies
            };
            ids.push(number(v)?);
            return Ok(true);
        }
        if area == "leads"
            && let Some(s) = key.strip_prefix("filter[custom_fields][")
        {
            let (id, tail) = s.split_once(']').ok_or(BAD)?;
            let id = number(id)?.to_string();
            match tail {
                "" => {
                    self.fields.insert(id, json!(v));
                }
                "[]" => self
                    .fields
                    .entry(id)
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or(BAD)?
                    .push(json!(v)),
                _ => return Err(BAD.into()),
            }
            return Ok(true);
        }
        let (side, s) = match area {
            "leads" if key.starts_with("filter[statuses][") => {
                ("current", key.trim_start_matches("filter[statuses]["))
            }
            "events" if key.starts_with("filter[value_after][leads_statuses][") => (
                "value_after",
                key.trim_start_matches("filter[value_after][leads_statuses]["),
            ),
            "events" if key.starts_with("filter[value_before][leads_statuses][") => (
                "value_before",
                key.trim_start_matches("filter[value_before][leads_statuses]["),
            ),
            _ => return Ok(false),
        };
        let (idx, attr) = s.split_once("][").ok_or(BAD)?;
        let idx = idx.parse::<i64>().ok().filter(|n| *n >= 0).ok_or(BAD)?;
        let pair = self.stages.entry((side, idx)).or_default();
        match attr {
            "status_id]" => pair.stage = Some(number(v)?),
            "pipeline_id]" => pair.pipeline = Some(number(v)?),
            _ => return Err(BAD.into()),
        }
        Ok(true)
    }
    pub(super) fn apply(self, data: &mut Value, conditions: &mut Vec<String>) {
        if !self.contacts.is_empty() {
            data["linked_contacts"] = json!(self.contacts);
            let ids = "SELECT value::bigint FROM jsonb_array_elements_text($1::text::jsonb->'linked_contacts')";
            conditions.push(format!("(x.contact_id IN ({ids}) OR x.id IN (SELECT deal_id FROM deal_contacts WHERE contact_id IN ({ids})))"));
        }
        if !self.companies.is_empty() {
            data["linked_companies"] = json!(self.companies);
            conditions.push("x.company_id IN (SELECT value::bigint FROM jsonb_array_elements_text($1::text::jsonb->'linked_companies'))".into());
        }
        for side in ["current", "value_after", "value_before"] {
            let mut ids = Vec::new();
            let mut pipes = Vec::new();
            for ((part, _), pair) in &self.stages {
                if *part == side {
                    if let Some(id) = pair.stage {
                        ids.push(id)
                    } else if let Some(id) = pair.pipeline {
                        pipes.push(id)
                    }
                }
            }
            if ids.is_empty() && pipes.is_empty() {
                continue;
            }
            data[side] = json!({"ids":ids,"pipes":pipes});
            let (id, pipe) = if side == "current" {
                ("x.stage_id::text".into(), "x.pipeline_id::text".into())
            } else {
                (
                    format!("x.{side}#>>'{{0,lead_status,id}}'"),
                    format!("x.{side}#>>'{{0,lead_status,pipeline_id}}'"),
                )
            };
            conditions.push(format!("(({id}) IN (SELECT jsonb_array_elements_text($1::text::jsonb->'{side}'->'ids')) OR ({pipe}) IN (SELECT jsonb_array_elements_text($1::text::jsonb->'{side}'->'pipes')))"));
        }
        if !self.fields.is_empty() {
            data["fields"] = Value::Object(self.fields);
            conditions.push("NOT EXISTS(SELECT FROM jsonb_each($1::text::jsonb->'fields') a LEFT JOIN LATERAL
                (SELECT v.value FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id AND f.entity_type='deal' WHERE v.entity_id=x.id AND v.field_id::text=a.key) cell ON true
                WHERE CASE WHEN jsonb_typeof(a.value)='array' THEN NOT (a.value @> jsonb_build_array(coalesce(cell.value,'')))
                ELSE strpos(crm67_lower(coalesce(cell.value,'')),crm67_lower(trim(a.value#>>'{}')))=0 END)".into());
        }
    }
}

pub(super) fn people_preset(area: &str, preset: &str) -> Result<String> {
    let (link, field) = match area {
        "contacts" => (
            "(d.contact_id=x.id OR EXISTS(SELECT FROM deal_contacts dc WHERE dc.deal_id=d.id AND dc.contact_id=x.id))",
            "contact_id",
        ),
        "companies" => ("d.company_id=x.id", "company_id"),
        _ => return Err(BAD.into()),
    };
    let deals = format!("SELECT d.id FROM deals d WHERE d.deleted_at IS NULL AND {link}");
    match preset {
        "no_deals" => Ok(format!("NOT EXISTS({deals})")),
        "no_tasks" | "overdue" => {
            let (neg, due) = if preset == "overdue" {
                ("", " AND crm67_due(t.due_at)<now()")
            } else {
                ("NOT ", "")
            };
            Ok(format!(
                "{neg}EXISTS(SELECT FROM tasks t WHERE t.deleted_at IS NULL AND t.completed_at IS NULL{due} AND (t.{field}=x.id OR t.deal_id IN ({deals})))"
            ))
        }
        _ => Err(BAD.into()),
    }
}
