// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

fn dimension(area: &str, name: &str, tz: i64) -> Result<String> {
    let direct = match (area, name) {
        ("leads", "status_id") => "x.stage_id",
        ("leads", "status_kind") => "x.stage_kind",
        ("leads" | "unsorted", "pipeline_id") => "x.pipeline_id",
        ("leads" | "unsorted", "source") => "trim(x.source)",
        ("leads", "updated_by") => "coalesce(x.updated_by,0)",
        ("leads", "loss_reason") => "trim(x.loss_reason)",
        ("leads" | "contacts", "company_id") => "x.company_id",
        ("leads", "contact_id") => "x.contact_id",
        ("leads" | "tasks", "created_by") => "coalesce(x.created_by,0)",
        ("leads" | "tasks" | "companies" | "contacts", "responsible_user_id") => "x.owner_id",
        ("tasks", "task_type") => "x.task_type",
        ("tasks", "is_completed") => "(x.completed_at IS NOT NULL)",
        ("tasks", "is_important") => "(x.important=1)",
        ("tasks", "entity_type") => "x.entity_type",
        ("tasks", "is_overdue") => {
            "(x.completed_at IS NULL AND coalesce(crm67_due(x.due_at)<now(),false))"
        }
        ("unsorted", "status") => "x.status",
        ("unsorted", "resolved_by") => "coalesce(x.resolved_by,0)",
        ("unsorted", "lead_id") => "x.deal_id",
        _ => "",
    };
    if !direct.is_empty() {
        return Ok(direct.into());
    }
    let (k, unit) = name.rsplit_once('_').ok_or(BAD)?;
    let date = match (area, k) {
        ("tasks" | "unsorted", "created") => "crm67_due(x.created_at)",
        (_, "created") => "x.created_at",
        ("leads", "updated") => "x.updated_at",
        ("leads", "closed") => "(CASE WHEN x.stage_kind<>'active' THEN x.entered END)",
        ("tasks", "completed") => "crm67_due(x.completed_at)",
        ("tasks", "due") => "crm67_due(x.due_at)",
        ("unsorted", "resolved") => "crm67_due(x.resolved_at)",
        _ => return Err(BAD.into()),
    };
    let format = match unit {
        "year" => "YYYY",
        "month" => "YYYY-MM",
        "quarter" => "YYYY-\"Q\"Q",
        "week" | "day" => "YYYY-MM-DD",
        _ => return Err(BAD.into()),
    };
    let local = format!("({date} AT TIME ZONE 'UTC')+({tz})*interval '1 minute'");
    let value = if unit == "week" {
        format!("date_trunc('week',{local})")
    } else {
        local
    };
    Ok(format!("to_char({value},'{format}')"))
}

pub(super) fn grouped_sql(
    area: &str,
    source: &str,
    predicate: &str,
    args: &[(String, String)],
) -> Result<String> {
    let mut tz = 180;
    let mut keys = std::collections::BTreeSet::new();
    for (k, v) in args {
        if k == "tz_offset" {
            tz = v
                .parse::<i64>()
                .ok()
                .filter(|n| (-840..=840).contains(n))
                .ok_or(BAD)?
        }
        if matches!(k.as_str(), "group_by" | "group_by[]") {
            keys.insert(v.as_str());
        }
    }
    if keys.len() > 3 {
        return Err(BAD.into());
    }
    // Only names that have been fully matched by dimension() are SQL literals.
    let dimensions = keys
        .into_iter()
        .map(|k| {
            let value = dimension(area, k, tz)?;
            Ok(format!("'{k}',{value}"))
        })
        .collect::<Result<Vec<_>>>()?
        .join(",");
    let (amount, measures) = if area == "leads" {
        (
            "x.price",
            ",coalesce(sum(price),0) price_sum,avg(price) price_avg,min(price) price_min,max(price) price_max",
        )
    } else {
        ("0", "")
    };
    Ok(format!("WITH args AS (SELECT $1::text,$2::bigint,$5::text,$6::bigint),
 selected AS (SELECT jsonb_build_object({dimensions}) keys,{amount} price FROM ({source}) x WHERE {predicate}),
 totals AS (SELECT count(*) AS count{measures} FROM selected),
 groups AS (SELECT keys,count(*) AS count{measures} FROM selected GROUP BY keys),
 windowed AS (SELECT * FROM groups ORDER BY count DESC,keys LIMIT $3 OFFSET $4)
 SELECT jsonb_build_object('_total',(SELECT to_jsonb(totals) FROM totals),'tz_offset',{tz},'_total_groups',(SELECT count(*) FROM groups),
 '_has_more',(SELECT count(*) FROM groups)>$3::bigint+$4::bigint,'_embedded',jsonb_build_object('groups',coalesce((SELECT jsonb_agg(to_jsonb(w) ORDER BY count DESC,keys) FROM windowed w),'[]')))::text"))
}
