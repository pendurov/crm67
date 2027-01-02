// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
pub(super) type Params = std::collections::HashMap<String, String>;

// Only closed sets of column names and operators enter SQL. Both views bind the same filter document.
pub(super) fn compile(q: &Params, u: &User) -> Result<(String, String)> {
    let bad = "Проверьте фильтр сделок";
    let mut f: Value = match q.get("filter") {
        None => json!({}),
        Some(s) if s.len() <= 80000 => serde_json::from_str(s).map_err(|_| bad)?,
        _ => return Err(bad.into()),
    };
    if !f.is_object() {
        return Err(bad.into());
    }
    f["me"] = json!(u.id);
    f["search"] = json!(q.get("q").map_or("", String::as_str).trim());
    let mut sql = String::new();
    if let Some(p) = q.get("pipeline_id") {
        if p == "all" {
            sql.push_str(" AND p.archived_at IS NULL")
        } else if p != "any" && !p.is_empty() {
            f["pipes"] = json!(
                p.split(',')
                    .map(str::parse::<i64>)
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|_| bad)?
            );
        }
    }
    if let Some(ids) = q.get("ids") {
        f["explicit"] = json!(ids.split(',').collect::<Vec<_>>());
    }
    let details = can(u, SEE_CONTACT_DETAILS);
    for (k, col) in [
        ("owners", "e.owner_id"),
        ("ids", "e.id"),
        ("explicit", "e.id"),
        ("stageIds", "e.stage_id"),
        ("pipelineIds", "st.pipeline_id"),
        ("pipes", "st.pipeline_id"),
        ("sources", "trim(e.source)"),
        ("createdBy", "coalesce(e.created_by,0)"),
        ("updatedBy", "coalesce(e.updated_by,0)"),
    ] {
        if f[k].as_array().is_some_and(|a| !a.is_empty() || k == "ids") {
            if !details && k == "sources" {
                sql.push_str(" AND false")
            }
            sql.push_str(&format!(
                " AND ({col})::text IN (SELECT jsonb_array_elements_text(FILTER_DOC->'{k}'))"
            ));
        }
    }
    if f["owner"].as_i64().is_some() || f["owner"].as_str().is_some_and(|v| !v.is_empty()) {
        sql.push_str(" AND e.owner_id::text=FILTER_DOC->>'owner'")
    }
    for (k, col) in [
        ("name", "e.name"),
        ("tag", "e.tags"),
        ("source", "e.source"),
        (
            "search",
            "concat_ws(' ',e.name,e.source,e.tags,e.id,c.name,co.name,c.phone,c.email,co.phone,co.email,(SELECT string_agg(cc.name,' ') FROM deal_contacts dc JOIN contacts cc ON cc.id=dc.contact_id AND cc.deleted_at IS NULL WHERE dc.deal_id=e.id))",
        ),
    ] {
        if f[k].as_str().is_some_and(|s| !s.trim().is_empty()) {
            if !details {
                sql.push_str(" AND false")
            }
            sql.push_str(&format!(
                " AND strpos(crm67_lower({col}),crm67_lower(trim(FILTER_DOC->>'{k}')))>0"
            ));
        }
    }
    if f["tags"].as_array().is_some_and(|a| !a.is_empty()) {
        if !details {
            sql.push_str(" AND false")
        }
        sql.push_str(" AND EXISTS(SELECT FROM unnest(string_to_array(e.tags,',')) tag WHERE crm67_lower(trim(tag)) IN (SELECT crm67_lower(trim(value)) FROM jsonb_array_elements_text(FILTER_DOC->'tags')))");
    }
    if f["fields"].is_object() {
        if !details {
            sql.push_str(" AND false")
        }
        sql.push_str(" AND NOT EXISTS(SELECT FROM jsonb_each(FILTER_DOC->'fields') a LEFT JOIN LATERAL
 (SELECT v.value FROM custom_field_values v JOIN custom_fields cf ON cf.id=v.field_id AND cf.entity_type='deal' WHERE v.entity_id=e.id AND v.field_id::text=a.key) cell ON true
 WHERE CASE WHEN jsonb_typeof(a.value)='array' THEN a.value<>'[]' AND NOT (a.value @> jsonb_build_array(coalesce(cell.value,'')))
 ELSE strpos(crm67_lower(coalesce(cell.value,'')),crm67_lower(trim(a.value#>>'{}')))=0 END)");
    }
    for (k, op) in [("priceFrom", ">="), ("priceTo", "<=")] {
        if !f[k].is_null() && f[k] != "" {
            let n = f[k]
                .as_f64()
                .or_else(|| f[k].as_str()?.parse().ok())
                .filter(|v| v.is_finite())
                .ok_or(bad)?;
            f[k] = json!(n);
            sql.push_str(&format!(
                " AND coalesce(e.price,0){op}(FILTER_DOC->>'{k}')::numeric"
            ));
        }
    }
    let date = if f["dateField"] == "updated" {
        "updated_at"
    } else {
        "created_at"
    };
    for (i, (k, op, time)) in [
        ("createdFrom", ">=", "00:00:00"),
        ("createdTo", "<=", "23:59:59.999999"),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(range) = q.get("range") {
            f[k] = json!(range.split('~').nth(i).unwrap_or_default())
        } else if let Some(day) = f[k].as_str().filter(|s| !s.is_empty()) {
            f[k] = json!(format!("{day}T{time}+03:00"))
        }
        if f[k].as_str().is_some_and(|s| !s.is_empty()) {
            sql.push_str(&format!(" AND e.{date}{op}crm67_due(FILTER_DOC->>'{k}')"))
        }
    }
    sql.push_str(match f["preset"].as_str() {
        Some("open") => " AND st.kind='active'",
        Some("mine") => " AND st.kind='active' AND e.owner_id=(FILTER_DOC->>'me')::bigint",
        Some("won") => " AND st.kind='won'",
        Some("lost") => " AND st.kind='lost'",
        _ => "",
    });
    let overdue = f["tasks"] == "overdue" || f["preset"] == "overdue";
    let none = f["tasks"] == "none" || f["preset"] == "noTasks";
    if overdue || none || f["tasks"] == "open" {
        if none {
            sql.push_str(" AND NOT")
        } else {
            sql.push_str(" AND")
        }
        sql.push_str(" EXISTS(SELECT FROM tasks t WHERE t.deal_id=e.id AND t.deleted_at IS NULL AND t.completed_at IS NULL");
        if overdue {
            sql.push_str(" AND crm67_due(t.due_at)<now()")
        }
        if !can(u, SEE_NOTES) {
            sql.push_str(if u.role_kind == "guest" {
                " AND false"
            } else {
                " AND t.owner_id=(FILTER_DOC->>'me')::bigint"
            })
        }
        sql.push(')');
    }
    Ok((sql, f.to_string()))
}

pub(super) fn order(q: &Params, details: bool) -> Option<String> {
    let col = match q.get("sort")?.as_str() {
        "price" => "e.price",
        "created" => "e.created_at",
        "updated" => "e.updated_at",
        "stage" => "st.name",
        "pipeline" => "p.name",
        "owner" => "u.name",
        "funnel" => {
            return Some(
                "p.sort_order,st.sort_order,coalesce(e.board_position,-e.id),e.id DESC".into(),
            );
        }
        "contact" if details => "c.name",
        "company" if details => "co.name",
        "name" if details => "e.name",
        "source" if details => "e.source",
        "tags" if details => "e.tags",
        "loss_reason" if details => "e.loss_reason",
        _ => return None,
    };
    let dir = if q.get("dir").is_some_and(|v| v == "desc") {
        "DESC"
    } else {
        "ASC"
    };
    Some(format!("{col} {dir} NULLS LAST,e.id DESC"))
}
