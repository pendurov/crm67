// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;

fn dimension(area: &str, name: &str, tz: i64) -> Result<String> {
    if let Some(raw) = name.strip_prefix("custom_field_") {
        let id = number(raw)?;
        if id.to_string() != raw {
            return Err(BAD.into());
        }
        let (_, entity) = kind(area).map_err(|_| BAD)?.names();
        return Ok(format!(
            "(SELECT v.value FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id AND f.entity_type='{entity}' WHERE v.entity_id=x.id AND v.field_id={id})"
        ));
    }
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
        ("tasks", "lead_id") => "x.deal_id",
        ("tasks", "pipeline_id") => {
            "(SELECT s.pipeline_id FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=x.deal_id)"
        }
        ("tasks", "status_id") => "(SELECT stage_id FROM deals WHERE id=x.deal_id)",
        ("tasks", "task_type") => "coalesce(nullif(x.task_type,''),'Связаться')",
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
        ("tasks", "due" | "complete_till") => "crm67_due(x.due_at)",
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
    let mut keys = Vec::new();
    for (k, v) in args {
        if k == "tz_offset" {
            tz = v
                .parse::<i64>()
                .ok()
                .filter(|n| (-840..=840).contains(n))
                .ok_or(BAD)?
        }
        if matches!(k.as_str(), "group_by" | "group_by[]") {
            keys.push(v.as_str());
        }
    }
    if keys.len() > 3 {
        return Err(BAD.into());
    }
    let by_tag = keys.contains(&"tag");
    if by_tag && !matches!(area, "leads" | "companies" | "contacts") {
        return Err(BAD.into());
    }
    // Only names that have been fully matched by dimension() are SQL literals.
    let dimensions = keys
        .iter()
        .copied()
        .filter(|k| *k != "tag")
        .map(|k| {
            let value = dimension(area, k, tz)?;
            Ok(format!("'{k}',{value}"))
        })
        .collect::<Result<Vec<_>>>()?
        .join(",");
    let order = if keys.is_empty() {
        "keys".to_owned()
    } else {
        keys.iter()
            .map(|k| format!("keys->'{k}'"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let (amount, measures) = if area == "leads" {
        (
            "x.price",
            ",coalesce(sum(price),0) price_sum,avg(price) price_avg,min(price) price_min,max(price) price_max",
        )
    } else {
        ("0", "")
    };
    // Aggregate totals before expanding tags. A record with no tag still has one group.
    let (tags, expanded) = if by_tag {
        (
            ",x.tags",
            "SELECT s.keys || jsonb_build_object('tag',coalesce(t.tag,'')) keys,s.price
         FROM selected s LEFT JOIN LATERAL (
          SELECT DISTINCT ON (crm67_lower(trim(v))) trim(v) tag
          FROM unnest(string_to_array(s.tags,',')) WITH ORDINALITY AS parts(v,pos)
          WHERE trim(v)<>'' ORDER BY crm67_lower(trim(v)),pos
         ) t ON true",
        )
    } else {
        ("", "SELECT keys,price FROM selected")
    };
    let grouped = if keys.is_empty() {
        "SELECT '{}'::jsonb AS keys,totals.* FROM totals".to_owned()
    } else {
        format!("SELECT keys,count(*) AS count{measures} FROM ({expanded}) expanded GROUP BY keys")
    };
    Ok(format!("WITH args AS (SELECT $1::text,$2::bigint,$5::text,$6::bigint),
 selected AS (SELECT jsonb_build_object({dimensions}) keys,{amount} price{tags} FROM ({source}) x WHERE {predicate}),
 totals AS (SELECT count(*) AS count{measures} FROM selected),
 groups AS ({grouped}),
 windowed AS (SELECT * FROM groups ORDER BY {order} LIMIT $3 OFFSET $4)
 SELECT jsonb_build_object('_total',(SELECT to_jsonb(totals) FROM totals),'tz_offset',{tz},'_total_groups',(SELECT count(*) FROM groups),
 '_has_more',(SELECT count(*) FROM groups)>$3::bigint+$4::bigint,'_embedded',jsonb_build_object('groups',coalesce((SELECT jsonb_agg(to_jsonb(w) ORDER BY {order}) FROM windowed w),'[]')))::text"))
}
