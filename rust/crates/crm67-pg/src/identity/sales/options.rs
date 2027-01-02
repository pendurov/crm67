// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub async fn deal_facets(&mut self, pipeline: Option<i64>) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_CONTACT_DETAILS) {
            return Ok(json!({"sources":[],"tags":[],"sourceCounts":[]}));
        }
        let raw:String=query_scalar(
 "WITH visible AS (SELECT d.id,trim(d.source) source,d.tags FROM deals d JOIN stages s ON s.id=d.stage_id
 JOIN pipelines p ON p.id=s.pipeline_id WHERE d.deleted_at IS NULL
 AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR p.id=ANY($2))
 AND CASE WHEN $3::bigint IS NULL THEN p.archived_at IS NULL ELSE p.id=$3 END),
 sources AS (SELECT source,count(*) n FROM visible GROUP BY source),
 tags AS (SELECT min(trim(tag)) tag,count(DISTINCT id) n FROM visible CROSS JOIN LATERAL unnest(string_to_array(tags,',')) tag WHERE trim(tag)<>'' GROUP BY crm67_lower(trim(tag)))
 SELECT jsonb_build_object('sources',coalesce((SELECT jsonb_agg(source ORDER BY source) FROM sources WHERE source<>''),'[]'),
 'sourceCounts',coalesce((SELECT jsonb_agg(jsonb_build_array(source,n) ORDER BY n DESC,source) FROM sources),'[]'),
 'tags',coalesce((SELECT jsonb_agg(jsonb_build_array(tag,n) ORDER BY n DESC,tag) FROM tags),'[]'))::text")
 .bind(people).bind(u.pipeline_ids.clone()).bind(pipeline).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
    pub async fn deal_columns(&mut self, body: Option<&Value>) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        let me = u.id;
        let owner = u.role_kind == "owner";
        let raw:Option<String>=query_scalar("SELECT jsonb_build_object('columns',columns_json,'widths',widths_json)::text FROM deal_list_columns WHERE user_id=$1").bind(me).fetch_optional(&mut *self.tx).await?;
        let saved: Value = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
        let custom:Vec<String>=query_scalar("SELECT 'field:'||id FROM custom_fields WHERE entity_type='deal' AND (api_only=0 OR $1)").bind(owner).fetch_all(&mut *self.tx).await?;
        let valid = |s: &str| {
            matches!(
                s,
                "name"
                    | "contact"
                    | "company"
                    | "stage"
                    | "loss_reason"
                    | "price"
                    | "owner"
                    | "source"
                    | "tags"
                    | "created"
                    | "updated"
                    | "pipeline"
            ) || custom.iter().any(|k| k == s)
        };
        let mut columns = Vec::new();
        if let Some(items) = body.unwrap_or(&saved)["columns"].as_array() {
            for item in items.iter().take(100) {
                if let Some(key) = item.as_str().filter(|k| valid(k) && !columns.contains(k)) {
                    columns.push(key)
                }
            }
        }
        if let Some(b) = body
            && b["columns"]
                .as_array()
                .is_none_or(|a| a.len() != columns.len())
        {
            return Err("Проверьте столбцы".into());
        }
        if !columns.contains(&"name") {
            if body.is_some() {
                return Err("Укажите колонку названия".into());
            }
            columns = vec!["name", "contact", "company", "stage", "price"];
        }
        let mut widths = json!({});
        if let Some(map) = body
            .and_then(|b| b.get("widths"))
            .unwrap_or(&saved["widths"])
            .as_object()
        {
            for (k, v) in map.iter().take(100) {
                if valid(k)
                    && let Some(w) = v.as_f64()
                {
                    widths[k] = json!(w.clamp(70., 900.).round() as i64)
                }
            }
        }
        if body.is_some() {
            query("INSERT INTO deal_list_columns(user_id,columns_json,widths_json) VALUES($1,$2::jsonb,$3::jsonb) ON CONFLICT(user_id) DO UPDATE SET columns_json=excluded.columns_json,widths_json=excluded.widths_json").bind(me).bind(json!(columns).to_string()).bind(widths.to_string()).execute(&mut *self.tx).await?;
        }
        Ok(json!({"columns":columns,"widths":widths}))
    }
}

impl Accounts {
    pub async fn set_columns(&self, h: &HeaderMap, b: &Value) -> Result<Value> {
        let (mut r, _) = self.personal_write(h).await?;
        let out = r.deal_columns(Some(b)).await?;
        r.tx.commit().await?;
        Ok(out)
    }
    pub async fn color_tag(&self, h: &HeaderMap, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[DEALS_EDIT]).with_handler(());
        let mut r = self
            .request(h, &Method::PUT, "/api/tag-colors", "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        let tag = b["tag"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains(',') && s.encode_utf16().count() <= 100)
            .ok_or("Укажите тег")?
            .to_lowercase();
        if b["color"].is_null() || b["color"] == "" {
            query("DELETE FROM tag_colors WHERE tag_key=$1")
                .bind(tag)
                .execute(&mut *r.tx)
                .await?;
        } else {
            let color = b["color"]
                .as_str()
                .filter(|s| settings::valid_color(s))
                .ok_or("Проверьте цвет")?;
            query("INSERT INTO tag_colors(tag_key,color) VALUES($1,$2) ON CONFLICT(tag_key) DO UPDATE SET color=excluded.color").bind(tag).bind(color.to_ascii_lowercase()).execute(&mut *r.tx).await?;
        }
        let out = r.preferences("tag-colors").await?;
        r.tx.commit().await?;
        Ok(out)
    }
}

impl Accounts {
    pub async fn loss_reason(
        &self,
        h: &HeaderMap,
        m: &Method,
        target: Option<&str>,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, m, "/api/loss-reasons", "local", &route)
            .await?;
        let u = r.user().ok_or("Нет прав")?;
        if u.pipeline_ids.is_some() || u.deal_scope != "all" {
            return Err("Нет прав".into());
        }
        let me = u.id;
        query("LOCK TABLE loss_reasons IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *r.tx)
            .await?;
        let mut changed = 0;
        let id = if m == Method::PUT {
            let ids: Vec<i64> =
                serde_json::from_value(b["ids"].clone()).map_err(|_| "Проверьте порядок")?;
            let existing: Vec<i64> = query_scalar("SELECT id FROM loss_reasons ORDER BY id")
                .fetch_all(&mut *r.tx)
                .await?;
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            if sorted != existing {
                return Err("Проверьте порядок".into());
            }
            query("UPDATE loss_reasons SET position=a.pos FROM unnest($1::bigint[]) WITH ORDINALITY a(id,pos) WHERE loss_reasons.id=a.id").bind(ids).execute(&mut *r.tx).await?;
            None
        } else {
            let id = target
                .map(str::parse::<i64>)
                .transpose()
                .map_err(|_| "Проверьте номер")?;
            let name = if m == Method::POST || b.get("name").is_some() {
                let s = b["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty()
                            && *s != "Без причины"
                            && !s.contains(['\n', '\r'])
                            && s.encode_utf16().count() <= 120
                    })
                    .ok_or("Укажите причину отказа")?;
                let others: Vec<String> =
                    query_scalar("SELECT name FROM loss_reasons WHERE id IS DISTINCT FROM $1")
                        .bind(id)
                        .fetch_all(&mut *r.tx)
                        .await?;
                if others.iter().any(|v| v.to_lowercase() == s.to_lowercase()) {
                    return Err("Такая причина уже есть".into());
                }
                Some(s)
            } else {
                None
            };
            if let Some(id) = id {
                let old: String = query_scalar("SELECT name FROM loss_reasons WHERE id=$1")
                    .bind(id)
                    .fetch_optional(&mut *r.tx)
                    .await?
                    .ok_or("Запись не найдена")?;
                if m == Method::DELETE {
                    if query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT FROM deals WHERE crm67_lower(loss_reason)=crm67_lower($1))",
                    )
                    .bind(&old)
                    .fetch_one(&mut *r.tx)
                    .await?
                    {
                        return Err("Причина уже стоит в сделках".into());
                    }
                    query("DELETE FROM loss_reasons WHERE id=$1")
                        .bind(id)
                        .execute(&mut *r.tx)
                        .await?;
                } else {
                    let hidden = b.get("hidden").map(|v| i64::from(v == true || v == 1));
                    query("UPDATE loss_reasons SET name=coalesce($2,name),hidden=coalesce($3,hidden) WHERE id=$1").bind(id).bind(name).bind(hidden).execute(&mut *r.tx).await?;
                    if let Some(name) = name
                        && name != old
                        && b["rename_deals"] != false
                    {
                        changed=query("WITH changed AS (UPDATE deals SET loss_reason=$1 WHERE crm67_lower(loss_reason)=crm67_lower($2) RETURNING id)
 INSERT INTO activity(deal_id,user_id,event) SELECT id,$3,$4 FROM changed").bind(name).bind(&old).bind(me).bind(format!("Причина отказа переименована с «{old}» на «{name}»")).execute(&mut *r.tx).await?.rows_affected();
                    }
                }
                Some(id)
            } else {
                Some(query_scalar("INSERT INTO loss_reasons(name,position) SELECT $1,coalesce(max(position),0)+1 FROM loss_reasons RETURNING id").bind(name).fetch_one(&mut *r.tx).await?)
            }
        };
        let out = if m == Method::DELETE {
            json!({"ok":true})
        } else {
            let rows = r
                .directory("loss-reasons", None)
                .await?
                .ok_or("Запись не найдена")?;
            if let Some(id) = id {
                let item = rows
                    .as_array()
                    .and_then(|a| a.iter().find(|v| v["id"] == id))
                    .ok_or("Запись не найдена")?;
                if m == Method::POST {
                    item.clone()
                } else {
                    json!({"reason":item,"changed":changed})
                }
            } else {
                rows
            }
        };
        r.tx.commit().await?;
        Ok(out)
    }
}
