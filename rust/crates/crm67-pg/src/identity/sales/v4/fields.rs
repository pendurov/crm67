// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
fn failure(status: u16, detail: &str) -> Reply {
    (status, json!({"status":status,"detail":detail}))
}

impl Request {
    pub(super) async fn write_fields(
        &mut self,
        area: &str,
        id: Option<i64>,
        b: &Value,
        label: &str,
    ) -> Result<Reply> {
        let (table, entity) = kind(area)?.names();
        let items = if id.is_some() {
            std::slice::from_ref(b)
        } else {
            b.as_array()
                .filter(|a| !a.is_empty() && a.len() <= 250)
                .ok_or(BAD)?
                .as_slice()
        };
        let mut out = vec![];
        for item in items {
            let n = id
                .or_else(|| item["id"].as_i64())
                .filter(|n| *n > 0)
                .ok_or(BAD)?;
            if query(&format!(
                "SELECT id FROM {table} WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"
            ))
            .bind(n)
            .fetch_optional(&mut *self.tx)
            .await?
            .is_none()
            {
                return Ok(failure(404, MISSING));
            }
            let Some(changes) = item["custom_fields_values"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 100)
            else {
                return Ok(failure(400, "Укажите от 1 до 100 полей"));
            };
            for cell in changes {
                let field = cell["field_id"].as_i64().ok_or(BAD)?;
                let Some((name,ty,opts))=query_as::<_,(String,String,String)>("SELECT name,field_type,options_json::text FROM custom_fields WHERE id=$1 AND entity_type=$2 FOR SHARE").bind(field).bind(entity).fetch_optional(&mut *self.tx).await? else{return Ok(failure(400,"Поле не найдено"))};
                let raw = match cell.get("values") {
                    Some(Value::Null) => &Value::Null,
                    Some(Value::Array(a)) if a.is_empty() => &Value::Null,
                    Some(Value::Array(a)) if a.len() == 1 => a[0].get("value").ok_or(BAD)?,
                    _ => return Ok(failure(400, "Проверьте значение поля")),
                };
                let value = match raw {
                    Value::Null => String::new(),
                    Value::String(s) => s.trim().to_owned(),
                    Value::Number(_) | Value::Bool(_) => raw.to_string(),
                    _ => return Err(BAD.into()),
                };
                if value.encode_utf16().count() > 5000 {
                    return Ok(failure(400, "Слишком длинное значение"));
                }
                if let Some(error) = crm_core::sales_values::validate(
                    &json!({"field_type":ty,"options_json":opts}),
                    &value,
                ) {
                    return Ok(failure(400, error));
                }
                let changed = if value.is_empty() {
                    query("DELETE FROM custom_field_values WHERE field_id=$1 AND entity_id=$2")
                        .bind(field)
                        .bind(n)
                        .execute(&mut *self.tx)
                        .await?
                } else {
                    query("INSERT INTO custom_field_values(field_id,entity_id,value) VALUES($1,$2,$3) ON CONFLICT(field_id,entity_id) DO UPDATE SET value=excluded.value WHERE custom_field_values.value IS DISTINCT FROM excluded.value").bind(field).bind(n).bind(value).execute(&mut *self.tx).await?
                };
                if changed.rows_affected() == 0 {
                    continue;
                }
                let event = format!("Поле «{name}» изменено через API («{label}»)");
                if entity == "deal" {
                    query("UPDATE deals SET updated_at=now() WHERE id=$1")
                        .bind(n)
                        .execute(&mut *self.tx)
                        .await?;
                    query("INSERT INTO activity(deal_id,event) VALUES($1,$2)")
                        .bind(n)
                        .bind(event)
                        .execute(&mut *self.tx)
                        .await?;
                } else {
                    query(
                        "INSERT INTO entity_activity(entity_type,entity_id,event) VALUES($1,$2,$3)",
                    )
                    .bind(entity)
                    .bind(n)
                    .bind(event)
                    .execute(&mut *self.tx)
                    .await?;
                }
            }
            out.push(json!({"id":n,"updated_at":SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs()}));
        }
        Ok((
            200,
            if id.is_some() {
                out.remove(0)
            } else {
                json!({"_embedded":{(area):out}})
            },
        ))
    }
}
