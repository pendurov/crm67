// CRM 67 — изменённая версия today CRM, 2027-01-02.
// Employee keys must never fall through to the global integration queries.
use super::*;

impl Request {
    pub(super) async fn employee_leads(&mut self, args: &[(String, String)]) -> Result<Reply> {
        let owners = self.people().await?;
        let user = self.user().ok_or("Нет прав")?;
        let pipelines = user.pipeline_ids.clone();
        let details = can(user, SEE_CONTACT_DETAILS);
        let notes = can(user, SEE_NOTES);
        let (mut page, mut limit) = (1, 50);
        let mut selected = Vec::new();
        let mut ids = Vec::new();
        let mut managers = Vec::new();
        let mut statuses = Vec::new();
        let mut total = false;
        let mut order = "d.id ASC".to_owned();
        for (k, v) in args {
            match k.trim_end_matches("[]") {
                "page" => page = number(v)?,
                "limit" => limit = number(v)?.min(250),
                "with_total" => total = v == "1",
                "filter[pipeline_id]" => selected.push(number(v)?),
                "filter[id]" => ids.push(number(v)?),
                "filter[responsible_user_id]" => managers.push(number(v)?),
                "filter[status_id]" => statuses.push(number(v)?),
                key if key.starts_with("order[") && key.ends_with(']') => {
                    let direction = match v.as_str() {
                        "asc" => "ASC",
                        "desc" => "DESC",
                        _ => return Err(BAD.into()),
                    };
                    let col = match key {
                        "order[created_at]" => "d.created_at",
                        "order[updated_at]" => "d.updated_at",
                        "order[price]" => "d.price",
                        "order[status_id]" => "d.stage_id",
                        "order[pipeline_id]" => "s.pipeline_id",
                        "order[responsible_user_id]" => "d.owner_id",
                        "order[name]" if details => "crm67_lower(d.name)",
                        "order[source]" if details => "crm67_lower(d.source)",
                        "order[tags]" if details => "crm67_lower(d.tags)",
                        "order[loss_reason]" if details => "crm67_lower(d.loss_reason)",
                        "order[contact]" => "crm67_lower(c.name)",
                        "order[company]" => "crm67_lower(co.name)",
                        _ => "d.id",
                    };
                    let by = if !details && matches!(key, "order[contact]" | "order[company]") {
                        format!(
                            "CASE WHEN {col} LIKE '%@%' OR length(regexp_replace({col},'[^0-9]','','g'))>=7 THEN 'скрыто' ELSE {col} END"
                        )
                    } else {
                        col.to_owned()
                    };
                    order = format!("{by} {direction} NULLS LAST,d.updated_at DESC,d.id DESC");
                }
                _ => return Err(BAD.into()),
            }
        }
        let offset = (page - 1).checked_mul(limit).ok_or(BAD)?;
        let count = if total {
            "count(*) OVER()"
        } else {
            "0::bigint"
        };
        let sql=format!("SELECT to_jsonb(x)::text FROM (
            SELECT d.id,d.name,d.tags,d.owner_id,d.price,d.stage_id,d.source,d.loss_reason,
            CASE WHEN $9 THEN d.description END description,s.pipeline_id,s.kind stage_kind,co.id company,
            floor(extract(epoch FROM d.created_at))::bigint created,
            floor(extract(epoch FROM d.updated_at))::bigint modified,{count} full_count
            FROM deals d JOIN stages s ON s.id=d.stage_id
            LEFT JOIN contacts c ON c.id=d.contact_id AND c.deleted_at IS NULL
            LEFT JOIN companies co ON co.id=d.company_id AND co.deleted_at IS NULL
            WHERE d.deleted_at IS NULL AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1))
            AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
            AND (cardinality($3::bigint[])=0 OR s.pipeline_id=ANY($3))
            AND (cardinality($4::bigint[])=0 OR d.id=ANY($4))
            AND (cardinality($5::bigint[])=0 OR d.owner_id=ANY($5))
            AND (cardinality($6::bigint[])=0 OR d.stage_id=ANY($6))
            ORDER BY {order} LIMIT $7 OFFSET $8) x");
        let raw: Vec<String> = query_scalar(&sql)
            .bind(owners)
            .bind(pipelines)
            .bind(selected)
            .bind(ids)
            .bind(managers)
            .bind(statuses)
            .bind(limit + 1)
            .bind(offset)
            .bind(notes)
            .fetch_all(&mut *self.tx)
            .await?;
        if raw.is_empty() {
            return Ok((204, Value::Null));
        }
        let mut rows = Vec::new();
        let mut n = Value::Null;
        for data in raw.iter().take(limit as usize) {
            let mut row: Value = serde_json::from_str(data)?;
            if !details {
                for key in ["name", "tags", "source", "loss_reason", "description"] {
                    if let Some(text) = row[key].as_str() {
                        row[key] = json!(crm_core::sql::mask(text));
                    }
                }
            }
            n = row["full_count"].clone();
            rows.push(records::basic(&row, "leads", &[]));
        }
        let link = |p: i64| {
            let mut s = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in args {
                if k != "page" && k != "limit" {
                    s.append_pair(k, v);
                }
            }
            s.append_pair("page", &p.to_string())
                .append_pair("limit", &limit.to_string());
            json!({"href":format!("/api/v4/leads?{}",s.finish())})
        };
        let mut out = json!({"_page":page,"_links":{"self":link(page)},"_embedded":{"leads":rows}});
        if total {
            out["_total_items"] = n;
        }
        if raw.len() > limit as usize {
            out["_links"]["next"] = link(page + 1);
        }
        if page > 1 {
            out["_links"]["prev"] = link(page - 1);
        }
        Ok((200, out))
    }
}
