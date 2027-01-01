// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::sales_values::{NEW_STAGES, field_options};

fn title(b: &Value) -> Result<&str> {
    b["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| (1..=120).contains(&s.encode_utf16().count()))
        .ok_or_else(|| "Укажите название".into())
}
impl Accounts {
    pub async fn update_settings(&self, h: &HeaderMap, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let mut r = self
            .request(h, &Method::PATCH, "/api/settings", "local", &route)
            .await?;
        for (key, v) in b.as_object().ok_or("Проверьте настройки")? {
            let value = v.as_str().unwrap_or("").trim();
            match (key.as_str(), value) {
                ("name", _) => {
                    title(b)?;
                }
                ("currency", "RUB" | "USD" | "EUR" | "RSD") | ("lang", "ru" | "en" | "sr") => {}
                _ => return Err("Проверьте настройки".into()),
            }
            query("INSERT INTO app_settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value").bind(key).bind(value).execute(&mut *r.tx).await?;
        }
        let result = r.preferences("settings").await?;
        r.tx.commit().await?;
        Ok(result)
    }

    pub async fn configure(
        &self,
        h: &HeaderMap,
        area: &str,
        id: Option<i64>,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/pipelines", "local", &route)
            .await?;
        if r.user().is_none_or(|u| u.pipeline_ids.is_some()) {
            return Err("Нет прав".into());
        }
        let db = &mut *r.tx;
        let result = match (area, id) {
            ("pipelines", None) => {
                let name = title(b)?;
                let n:i64=query_scalar("INSERT INTO pipelines(name,sort_order) SELECT $1,coalesce(max(sort_order),-1)+1 FROM pipelines RETURNING id")
                    .bind(name).fetch_one(&mut *db).await?;
                for (i, (stage, color, kind)) in NEW_STAGES.iter().enumerate() {
                    query("INSERT INTO stages(pipeline_id,name,color,kind,sort_order) VALUES($1,$2,$3,$4,$5)").bind(n).bind(stage).bind(color).bind(kind).bind(i as i64).execute(&mut *db).await?;
                }
                json!({"id":n,"name":name})
            }
            ("pipelines", Some(n)) => {
                let name = b.get("name").map(|_| title(b)).transpose()?;
                let archived = b
                    .get("archived")
                    .map(|v| v.as_bool().ok_or("Проверьте архив"))
                    .transpose()?;
                if name.is_none() && archived.is_none() {
                    return Err("Проверьте воронку".into());
                }
                let raw:String=query_scalar("UPDATE pipelines p SET name=coalesce($1,name),archived_at=CASE WHEN $2::boolean IS NULL THEN archived_at WHEN $2 THEN now() ELSE NULL END WHERE id=$3 RETURNING to_jsonb(p)::text")
                    .bind(name).bind(archived).bind(n).fetch_optional(&mut *db).await?.ok_or("Запись не найдена")?;
                serde_json::from_str(&raw)?
            }
            ("stages", Some(n)) => {
                let name = title(b)?;
                let color = b["color"].as_str().unwrap_or("#cbd9ee");
                if !valid_color(color) {
                    return Err("Проверьте цвет".into());
                }
                if query("UPDATE stages SET name=$1,color=$2 WHERE id=$3")
                    .bind(name)
                    .bind(color)
                    .bind(n)
                    .execute(&mut *db)
                    .await?
                    .rows_affected()
                    != 1
                {
                    return Err("Запись не найдена".into());
                }
                json!({"id":n})
            }
            ("stages", None) | ("stage-order", Some(_)) => {
                let pipe = id
                    .or_else(|| b["pipeline_id"].as_i64())
                    .ok_or("Проверьте воронку")?;
                query_scalar::<_, i64>("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
                    .bind(pipe)
                    .fetch_optional(&mut *db)
                    .await?
                    .ok_or("Запись не найдена")?;
                let mut ids:Vec<i64>=query_scalar("SELECT id FROM stages WHERE pipeline_id=$1 AND kind='active' ORDER BY sort_order,id FOR UPDATE")
                    .bind(pipe).fetch_all(&mut *db).await?;
                let result = if area == "stages" {
                    let color = b["color"].as_str().unwrap_or("#cbd9ee");
                    if !valid_color(color) {
                        return Err("Проверьте цвет".into());
                    }
                    let pos = b
                        .get("position")
                        .map(|v| v.as_u64().ok_or("Проверьте позицию"))
                        .transpose()?
                        .unwrap_or(ids.len() as u64);
                    if pos > ids.len() as u64 {
                        return Err("Проверьте позицию".into());
                    }
                    let n: i64 = query_scalar(
                        "INSERT INTO stages(pipeline_id,name,color) VALUES($1,$2,$3) RETURNING id",
                    )
                    .bind(pipe)
                    .bind(title(b)?)
                    .bind(color)
                    .fetch_one(&mut *db)
                    .await?;
                    ids.insert(pos as usize, n);
                    json!({"id":n})
                } else {
                    let list: Vec<i64> = serde_json::from_value(b["ids"].clone())
                        .map_err(|_| "Проверьте порядок")?;
                    let mut check = list.clone();
                    check.sort_unstable();
                    ids.sort_unstable();
                    if ids != check {
                        return Err("Проверьте порядок".into());
                    }
                    ids = list;
                    json!({"ok":true})
                };
                query("WITH ordered AS (SELECT id,row_number() OVER(ORDER BY CASE kind WHEN 'active' THEN 0 WHEN 'won' THEN 1 ELSE 2 END,array_position($1::bigint[],id),id)-1 AS pos FROM stages WHERE pipeline_id=$2)
                    UPDATE stages SET sort_order=ordered.pos FROM ordered WHERE stages.id=ordered.id").bind(ids).bind(pipe).execute(&mut *db).await?;
                result
            }
            ("custom-fields", None) => {
                let name = title(b)?;
                let kind = b["entity_type"]
                    .as_str()
                    .filter(|t| matches!(*t, "contact" | "company" | "deal"))
                    .ok_or("Проверьте карточку")?;
                let ty = b["field_type"]
                    .as_str()
                    .filter(|t| matches!(*t, "text" | "number" | "date" | "select" | "url"))
                    .ok_or("Проверьте тип")?;
                let options = if ty == "select" {
                    field_options(&b["options"]).ok_or("Проверьте варианты")?
                } else {
                    vec![]
                };
                let n:i64=query_scalar("INSERT INTO custom_fields(name,entity_type,field_type,options_json,api_only,sort_order)
                    SELECT $1,$2,$3,$4::jsonb,$5,coalesce(max(sort_order),-1)+1 FROM custom_fields WHERE entity_type=$2
                    HAVING count(*) FILTER(WHERE lower(name)=lower($1))=0 RETURNING id")
                    .bind(name).bind(kind).bind(ty).bind(serde_json::to_string(&options)?).bind(i64::from(b["api_only"]==true))
                    .fetch_optional(&mut *db).await?.ok_or("Проверьте название поля")?;
                json!({"id":n})
            }
            _ => return Err("Проверьте настройку".into()),
        };
        r.tx.commit().await?;
        Ok(result)
    }
}
pub(super) fn valid_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

impl Request {
    pub async fn field_kind(&mut self, id: i64) -> Result<Kind> {
        match query_scalar::<_, String>(
            "SELECT entity_type FROM custom_fields WHERE id=$1 AND api_only=0",
        )
        .bind(id)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_deref()
        {
            Some("deal") => Ok(Kind::Deal),
            Some("contact") => Ok(Kind::Contact),
            Some("company") => Ok(Kind::Company),
            _ => Err("Запись не найдена".into()),
        }
    }
}
