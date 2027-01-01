// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

fn table(replies: bool) -> (&'static str, &'static str) {
    if replies {
        (
            "autoreply_rules",
            "id,integration_id,kind,keywords_json keywords,text,enabled=1 enabled,sort_order",
        )
    } else {
        ("message_templates", "id,name,text,sort_order")
    }
}

impl Request {
    pub async fn templates(
        &mut self,
        area: &str,
        offset: i64,
        limit: i64,
        search: &str,
    ) -> Result<(Vec<Value>, i64)> {
        let u = self.user().ok_or("Нет прав")?;
        if !(if area == "message-templates" {
            can(u, DEALS_EDIT) && can(u, SEE_NOTES)
        } else {
            can(u, SETTINGS_INTEGRATIONS)
        }) {
            return Err("Нет прав".into());
        }
        let (source, fields) = table(area == "settings/auto-replies");
        let filter = if source == "message_templates" {
            "strpos(crm67_lower(concat_ws(' ',name,text)),crm67_lower($1))>0"
        } else {
            "strpos(crm67_lower(text),crm67_lower($1))>0"
        };
        let (n,raw):(i64,String)=query_as(&format!("WITH rows AS (SELECT {fields} FROM {source} WHERE {filter})
 SELECT (SELECT count(*) FROM rows),coalesce(jsonb_agg(to_jsonb(x) ORDER BY sort_order,id),'[]')::text FROM
 (SELECT * FROM rows ORDER BY sort_order,id LIMIT $2 OFFSET $3) x")).bind(search.trim()).bind(limit.clamp(1,200)).bind(offset.max(0)).fetch_one(&mut *self.tx).await?;
        Ok((serde_json::from_str(&raw)?, n))
    }
}

impl Accounts {
    pub async fn template_write(
        &self,
        h: &HeaderMap,
        auto: bool,
        id: Option<i64>,
        remove: bool,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_INTEGRATIONS]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/settings", "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        let (source, fields) = table(auto);
        let db = &mut *r.tx;
        let missing = "Запись не найдена";
        if remove {
            query(&format!("DELETE FROM {source} WHERE id=$1 RETURNING id"))
                .bind(id)
                .fetch_optional(db)
                .await?
                .ok_or(missing)?;
            r.tx.commit().await?;
            return Ok(json!({"ok":true}));
        }
        let bad = "Проверьте шаблон сообщения";
        let mut row: Value = if let Some(n) = id {
            let raw:String=query_scalar(&format!("SELECT to_jsonb(x)::text FROM (SELECT {fields} FROM {source} WHERE id=$1 FOR UPDATE) x")).bind(n).fetch_optional(&mut *db).await?.ok_or(missing)?;
            serde_json::from_str(&raw)?
        } else {
            json!({"sort_order":0,"enabled":true,"keywords":[]})
        };
        for (k, v) in b.as_object().ok_or(bad)? {
            row[k] = v.clone()
        }
        let order = row["sort_order"]
            .as_i64()
            .filter(|v| (0..9_007_199_254_740_992).contains(v))
            .ok_or(bad)?;
        let text = row["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 4096)
            .ok_or(bad)?;
        let n: i64 = if auto {
            let link = if row["integration_id"].is_null() {
                None
            } else {
                let n = row["integration_id"].as_i64().ok_or(bad)?;
                query(
                    "SELECT id FROM integration_links WHERE id=$1 AND kind='messaging' FOR SHARE",
                )
                .bind(n)
                .fetch_optional(&mut *db)
                .await?
                .ok_or(bad)?;
                Some(n)
            };
            let kind = row["kind"]
                .as_str()
                .filter(|k| matches!(*k, "first" | "keywords"))
                .ok_or(bad)?;
            let enabled = i64::from(row["enabled"].as_bool().ok_or(bad)?);
            let values = row["keywords"]
                .as_array()
                .filter(|a| a.len() <= 50 && (kind == "first") == a.is_empty())
                .ok_or(bad)?;
            let words = values
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| {
                            s.encode_utf16().count() <= 120 && s.chars().any(char::is_alphanumeric)
                        })
                        .ok_or(bad)
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let sql = if id.is_some() {
                "UPDATE autoreply_rules SET integration_id=$1,kind=$2,enabled=$3,keywords_json=$4::jsonb,text=$5,sort_order=$6 WHERE id=$7 RETURNING id"
            } else {
                "INSERT INTO autoreply_rules(integration_id,kind,enabled,keywords_json,text,sort_order) VALUES($1,$2,$3,$4::jsonb,$5,$6) RETURNING id"
            };
            let mut stmt = query_scalar(sql)
                .bind(link)
                .bind(kind)
                .bind(enabled)
                .bind(json!(words).to_string())
                .bind(text)
                .bind(order);
            if let Some(n) = id {
                stmt = stmt.bind(n)
            }
            stmt.fetch_one(&mut *db).await?
        } else {
            let name = row["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 120)
                .ok_or(bad)?;
            if let Some(n) = id {
                query_scalar("UPDATE message_templates SET name=$1,text=$2,sort_order=$3 WHERE id=$4 RETURNING id").bind(name).bind(text).bind(order).bind(n).fetch_one(&mut *db).await?
            } else {
                query_scalar("INSERT INTO message_templates(name,text,sort_order) VALUES($1,$2,$3) RETURNING id").bind(name).bind(text).bind(order).fetch_one(&mut *db).await?
            }
        };
        let raw: String = query_scalar(&format!(
            "SELECT to_jsonb(x)::text FROM (SELECT {fields} FROM {source} WHERE id=$1) x"
        ))
        .bind(n)
        .fetch_one(db)
        .await?;
        r.tx.commit().await?;
        Ok(serde_json::from_str(&raw)?)
    }
}
