// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

pub struct Upload<'a> {
    pub name: &'a str,
    pub mime: &'a str,
    pub bytes: i64,
    pub stored: &'a str,
}
fn parent(s: &str) -> Result<Kind> {
    Ok(match s {
        "deal" => Kind::Deal,
        "contact" => Kind::Contact,
        "company" => Kind::Company,
        _ => return Err("Запись не найдена".into()),
    })
}
impl Accounts {
    // Preflight before reading the body, repeat under a fresh authorization snapshot after disk I/O.
    pub async fn upload(
        &self,
        h: &HeaderMap,
        entity: &str,
        id: i64,
        file: Option<Upload<'_>>,
    ) -> Result<i64> {
        let kind = parent(entity)?;
        let route = Declaration::need(&[
            FILES_UPLOAD,
            if kind == Kind::Deal {
                DEALS_EDIT
            } else {
                CONTACTS_EDIT
            },
        ])
        .with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/attachments", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        if r.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        let Some(f) = file else { return Ok(0) };
        let n=query_scalar("INSERT INTO attachments(entity_type,entity_id,user_id,filename,mime_type,byte_size,stored_name) VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id")
            .bind(entity).bind(id).bind(me).bind(f.name).bind(f.mime).bind(f.bytes).bind(f.stored).fetch_one(&mut *r.tx).await?;
        let event = format!("Прикреплён файл «{}»", f.name);
        if kind == Kind::Deal {
            query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                .bind(id)
                .bind(me)
                .bind(event)
                .execute(&mut *r.tx)
                .await?;
        } else {
            query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) VALUES($1,$2,$3,$4)").bind(entity).bind(id).bind(me).bind(event).execute(&mut *r.tx).await?;
        }
        r.tx.commit().await?;
        Ok(n)
    }
    pub async fn download(&self, h: &HeaderMap, id: i64) -> Result<(String, String, String)> {
        let route = Declaration::need(&[SEE_FILES]).with_handler(());
        let mut r = self
            .request(h, &Method::GET, "/api/attachments", "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        let (entity,n,name,mime,stored):(String,i64,String,String,String)=query_as("SELECT entity_type,entity_id,filename,mime_type,stored_name FROM attachments WHERE id=$1")
            .bind(id).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
        if r.sales_rows(parent(&entity)?, 0, 1, Some(n))
            .await?
            .is_empty()
        {
            return Err("Запись не найдена".into());
        }
        Ok((name, mime, stored))
    }
}
impl Request {
    pub(super) async fn files(&mut self, kind: Kind, id: i64) -> Result<Value> {
        if !self.user().is_some_and(|u| can(u, SEE_FILES)) {
            return Ok(json!([]));
        }
        let raw:String=query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(a)-'stored_name' ORDER BY id DESC),'[]')::text FROM attachments a WHERE entity_type=$1 AND entity_id=$2").bind(kind.names().1).bind(id).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
    pub(super) async fn attachment_ids(
        &mut self,
        parent: Option<(Kind, i64)>,
        list: &Value,
    ) -> Result<Value> {
        let err = "Проверьте вложения";
        if list.is_null() {
            return Ok(json!([]));
        }
        let mut ids = Vec::new();
        for v in list.as_array().filter(|a| a.len() <= 10).ok_or(err)? {
            let id = v.as_i64().ok_or(err)?;
            if !ids.contains(&id) {
                ids.push(id)
            }
        }
        if !ids.is_empty() {
            let (kind, id) = parent.ok_or(err)?;
            if !self.user().is_some_and(|u| can(u, SEE_FILES))
                || self.sales_rows(kind, 0, 1, Some(id)).await?.is_empty()
            {
                return Err("Нет прав".into());
            }
            let count:i64=query_scalar("SELECT count(*) FROM attachments WHERE entity_type=$1 AND entity_id=$2 AND id=ANY($3)").bind(kind.names().1).bind(id).bind(&ids).fetch_one(&mut *self.tx).await?;
            if count != ids.len() as i64 {
                return Err(err.into());
            }
        }
        Ok(json!(ids))
    }
}
pub(super) fn expand(row: &mut Value, files: &Value) {
    let ids = row
        .as_object_mut()
        .and_then(|r| r.remove("attachments_json"))
        .unwrap_or_default();
    row["attachments"] = Value::Array(
        ids.as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| files.as_array()?.iter().find(|f| f["id"] == *id).cloned())
            .collect(),
    );
}
