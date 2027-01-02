// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
impl Accounts {
    pub(super) async fn personal_write(&self, h: &HeaderMap) -> Result<(Request, i64)> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::signed_in().with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/me", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(me)
            .execute(&mut *r.tx)
            .await?;
        Ok((r, me))
    }
    pub async fn favorites(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        delete: bool,
        b: &Value,
    ) -> Result<Value> {
        let (mut r, me) = self.personal_write(h).await?;
        let visible: Vec<i64> = r.pipelines().await?.into_iter().map(|p| p.0).collect();
        let mut ids:Vec<i64>=query_scalar("SELECT pipeline_id FROM pipeline_favorites WHERE user_id=$1 AND pipeline_id=ANY($2) ORDER BY sort_order,pipeline_id").bind(me).bind(&visible).fetch_all(&mut *r.tx).await?;
        if let Some(n) = id {
            if !visible.contains(&n) {
                return Err("Запись не найдена".into());
            }
            if delete {
                ids.retain(|v| *v != n)
            } else if !ids.contains(&n) {
                ids.push(n)
            }
        } else {
            let next: Vec<i64> =
                serde_json::from_value(b["ids"].clone()).map_err(|_| "Проверьте воронки")?;
            let mut check = next.clone();
            check.sort_unstable();
            ids.sort_unstable();
            if check.windows(2).any(|w| w[0] == w[1]) {
                return Err("Проверьте воронки".into());
            }
            if check != ids {
                return Err("Список воронок изменился".into());
            }
            ids = next;
        }
        query("DELETE FROM pipeline_favorites WHERE user_id=$1 AND pipeline_id=ANY($2)")
            .bind(me)
            .bind(visible)
            .execute(&mut *r.tx)
            .await?;
        query("INSERT INTO pipeline_favorites(user_id,pipeline_id,sort_order) SELECT $1,id,n FROM unnest($2::bigint[]) WITH ORDINALITY AS t(id,n)").bind(me).bind(&ids).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(json!(ids))
    }
    pub async fn saved_view(
        &self,
        h: &HeaderMap,
        report: bool,
        id: Option<i64>,
        delete: bool,
        b: &Value,
    ) -> Result<Value> {
        let (mut r, me) = self.personal_write(h).await?;
        let table = if report {
            "saved_reports"
        } else {
            "deal_saved_filters"
        };
        let db = &mut *r.tx;
        let rows: Vec<(i64, String)> =
            query_as(&format!("SELECT id,name FROM {table} WHERE user_id=$1"))
                .bind(me)
                .fetch_all(&mut *db)
                .await?;
        if id.is_some_and(|n| !rows.iter().any(|v| v.0 == n)) {
            return Err("Запись не найдена".into());
        }
        if delete {
            query(&format!("DELETE FROM {table} WHERE user_id=$1 AND id=$2"))
                .bind(me)
                .bind(id)
                .execute(&mut *db)
                .await?;
            r.tx.commit().await?;
            return Ok(json!({"ok":true}));
        }
        let raw = b["name"]
            .as_str()
            .unwrap_or("")
            .trim_matches(crm_core::space);
        let name = if report {
            raw.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            raw.to_owned()
        };
        if name.is_empty() || name.encode_utf16().count() > if report { 120 } else { 80 } {
            return Err("Проверьте название".into());
        }
        let existing = rows.iter().find(|(n, s)| {
            Some(*n) != id
                && if report {
                    *s == name
                } else {
                    s.to_lowercase() == name.to_lowercase()
                }
        });
        if existing.is_some() && (report || id.is_some()) {
            return Err("Название уже занято".into());
        }
        if existing.is_none() && id.is_none() && rows.len() >= if report { 200 } else { 30 } {
            return Err("Проверьте количество сохранённых записей".into());
        }
        let key = if let Some(n) = id {
            query(&format!(
                "UPDATE {table} SET name=$1 WHERE id=$2 AND user_id=$3"
            ))
            .bind(name)
            .bind(n)
            .bind(me)
            .execute(&mut *db)
            .await?;
            n
        } else if report {
            let tab = b["tab"].as_str().unwrap_or("");
            let filters = b["filters"].to_string();
            if !matches!(
                tab,
                "day" | "ceo" | "rop" | "compare" | "control" | "journal"
            ) || !b["filters"].is_object()
                || filters.encode_utf16().count() > 20000
            {
                return Err("Проверьте отчёт".into());
            }
            query_scalar("INSERT INTO saved_reports(user_id,name,tab,filters_json) VALUES($1,$2,$3,$4::jsonb) RETURNING id").bind(me).bind(name).bind(tab).bind(filters).fetch_one(&mut *db).await?
        } else {
            if !crm_core::view_filter::valid(&b["filter"]) {
                return Err("Проверьте фильтр".into());
            }
            let raw = b["filter"].to_string();
            if let Some((n, _)) = existing {
                query("UPDATE deal_saved_filters SET name=$1,filter_json=$2::jsonb WHERE id=$3 AND user_id=$4").bind(name).bind(raw).bind(n).bind(me).execute(&mut *db).await?;
                *n
            } else {
                query_scalar("INSERT INTO deal_saved_filters(user_id,name,filter_json) VALUES($1,$2,$3::jsonb) RETURNING id").bind(me).bind(name).bind(raw).fetch_one(&mut *db).await?
            }
        };
        let raw:String=query_scalar(if report{"SELECT jsonb_build_object('id',id,'name',name,'tab',tab,'filters',filters_json,'created_at',created_at)::text FROM saved_reports WHERE id=$1 AND user_id=$2"}else{"SELECT jsonb_build_object('id',id,'name',name,'filter',filter_json,'created_at',created_at)::text FROM deal_saved_filters WHERE id=$1 AND user_id=$2"}).bind(key).bind(me).fetch_one(&mut *db).await?;
        r.tx.commit().await?;
        Ok(serde_json::from_str(&raw)?)
    }
}
