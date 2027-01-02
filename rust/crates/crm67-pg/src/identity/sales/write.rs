// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! All identifiers are fixed here. Input values are bound, including partial updates.
use super::*;
use crm_core::sales_values as values;
use std::collections::BTreeSet;

pub(super) const CONTACT: &[&str] = &[
    "name",
    "first_name",
    "last_name",
    "company_id",
    "owner_id",
    "phone",
    "work_phone",
    "email",
    "email2",
    "email3",
    "position",
    "notes",
    "tags",
];
pub(super) const COMPANY: &[&str] = &[
    "name", "owner_id", "website", "address", "phone", "email", "email2", "email3", "notes", "tags",
];
const DEAL: &[&str] = &[
    "name",
    "owner_id",
    "stage_id",
    "price",
    "contact_id",
    "company_id",
    "source",
    "description",
    "tags",
    "loss_reason",
];

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn positive(v: &Value) -> Result<i64> {
    v.as_i64()
        .filter(|n| (1..9_007_199_254_740_992).contains(n))
        .ok_or_else(|| "Некорректный идентификатор".into())
}
fn clean(v: &Value, max: usize) -> Result<&str> {
    let s = v
        .as_str()
        .ok_or("Ожидается строка")?
        .trim_matches(crm_core::space);
    if s.encode_utf16().count() > max || s.contains('\0') {
        return Err("Недопустимое значение поля".into());
    }
    Ok(s)
}
fn limit(key: &str) -> usize {
    match key {
        "first_name" | "last_name" | "loss_reason" => 120,
        "phone" | "work_phone" => 80,
        "email" | "email2" => 254,
        "email3" | "address" => 500,
        "tags" => 1000,
        "notes" => 5000,
        "description" => 10000,
        _ => 255,
    }
}

impl Accounts {
    /// Browser-only create or patch. Omitted properties are never cleared.
    pub async fn reuse_company(&self, h: &HeaderMap, b: &Value) -> Result<(bool, Value)> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[CONTACTS_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/companies", "local", &route)
            .await?;
        let u = r.user().ok_or("Нет прав")?;
        let me = u.id;
        let base = can(u, SECTION_BASE);
        let name = clean(&b["name"], 255)?;
        query("SELECT pg_advisory_xact_lock(hashtextextended(crm67_lower($1),67))")
            .bind(name)
            .execute(&mut *r.tx)
            .await?;
        let existing:Option<(i64,String)>=query_as("SELECT id,name FROM companies WHERE deleted_at IS NULL AND crm67_lower(name)=crm67_lower($1) AND ($2 OR owner_id=$3) ORDER BY id LIMIT 1").bind(name).bind(base).bind(me).fetch_optional(&mut *r.tx).await?;
        if let Some((id, name)) = existing {
            return Ok((false, json!({"id":id,"name":name,"existing":true})));
        }
        let mut input = b.clone();
        input
            .as_object_mut()
            .ok_or("Проверьте компанию")?
            .remove("reuse");
        let id = r.save(Kind::Company, None, &input).await?;
        r.tx.commit().await?;
        Ok((true, json!({"id":id,"name":name})))
    }
    pub async fn save_sales(
        &self,
        h: &HeaderMap,
        kind: Kind,
        id: Option<i64>,
        body: &Value,
    ) -> Result<i64> {
        Ok(self.save_sales_action(h, kind, id, body).await?.0)
    }
    pub async fn save_sales_action(
        &self,
        h: &HeaderMap,
        kind: Kind,
        id: Option<i64>,
        body: &Value,
    ) -> Result<(i64, Value)> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нужен вход через браузер".into());
        }
        let right = match (kind, id) {
            (Kind::Deal, None) => DEALS_CREATE,
            (Kind::Deal, Some(_)) => DEALS_EDIT,
            (_, None) => CONTACTS_CREATE,
            (_, Some(_)) => CONTACTS_EDIT,
        };
        let route = Declaration::need(&[right]).with_handler(());
        let path = format!("/api/{}", kind.names().0);
        let method = if id.is_some() {
            Method::PATCH
        } else {
            Method::POST
        };
        for attempt in 0..3 {
            let result = async {
                let mut req = self.request(h, &method, &path, "local", &route).await?;
                let table = kind.names().0;
                let before = if let Some(n) = id {
                    req.watch(table, n).await?
                } else {
                    Value::Null
                };
                let saved = if kind == Kind::Deal && id.is_none() {
                    req.create_deal(body).await?
                } else {
                    req.save(kind, id, body).await?
                };
                let undo = req.single_undo(table, before, "Карточка изменена").await?;
                req.tx.commit().await?;
                Ok((saved, undo))
            }
            .await;
            if attempt == 2 || !retryable(&result) {
                return result;
            }
        }
        unreachable!()
    }
}

pub(super) fn retryable<T>(result: &Result<T>) -> bool {
    matches!(result.as_ref().err().and_then(|e|e.downcast_ref::<sqlx_core::error::Error>()),
        Some(sqlx_core::error::Error::Database(db)) if matches!(db.code().as_deref(),Some("40001"|"40P01")))
}

impl Request {
    async fn create_deal(&mut self, body: &Value) -> Result<i64> {
        let mut data = body.clone();
        let fields = data.as_object_mut().ok_or("Проверьте сделку")?;
        let mut take = |key: &str, max: usize| -> Result<String> {
            match fields.remove(key) {
                Some(value) => Ok(clean(&value, max)?.to_string()),
                None => Ok(String::new()),
            }
        };
        let company = take("company_name", 255)?;
        let address = take("company_address", 500)?;
        let name = take("contact_name", 255)?;
        let (phone, work) = values::placed_phone(&json!(take("contact_phone", 80)?));
        let email = take("contact_email", 254)?;
        if company.is_empty() && !address.is_empty() {
            return Err("Укажите компанию".into());
        }
        let make_contact =
            !name.is_empty() || !phone.is_empty() || !work.is_empty() || !email.is_empty();
        if !company.is_empty() || make_contact {
            let u = self.user().ok_or("Нет прав")?;
            if !can(u, CONTACTS_CREATE) {
                return Err("Нет прав".into());
            }
            let owner = data["owner_id"].as_i64().unwrap_or(u.id);
            self.check_owner(Kind::Contact, Some(owner)).await?;
            if !company.is_empty() {
                if !data["company_id"].is_null() {
                    return Err("Проверьте компанию".into());
                }
                let id = self
                    .save(
                        Kind::Company,
                        None,
                        &json!({"name":company,"address":address,"owner_id":owner}),
                    )
                    .await?;
                data["company_id"] = id.into();
            }
            if make_contact {
                if !data["contact_id"].is_null() {
                    return Err("Проверьте контакт".into());
                }
                let id = self
                    .save(
                        Kind::Contact,
                        None,
                        &json!({"name":name,"phone":phone,"work_phone":work,"email":email,
                    "company_id":data["company_id"],"owner_id":owner}),
                    )
                    .await?;
                data["contact_id"] = id.into();
            }
        }
        self.save(Kind::Deal, None, &data).await
    }

    pub(super) async fn save(&mut self, kind: Kind, id: Option<i64>, body: &Value) -> Result<i64> {
        self.save_card(kind, id, body, true).await
    }
    pub(super) async fn save_card(
        &mut self,
        kind: Kind,
        id: Option<i64>,
        body: &Value,
        run_rules: bool,
    ) -> Result<i64> {
        let actor = self.user().ok_or("Недостаточно прав")?.id;
        let (table, label) = kind.names();
        let columns = match kind {
            Kind::Company => COMPANY,
            Kind::Contact => CONTACT,
            Kind::Deal => DEAL,
        };
        let old = if let Some(n) = id {
            self.require_visible(kind, n).await?;
            let sql = format!(
                "SELECT to_jsonb(e)::text FROM {table} e WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"
            );
            let raw: String = query_scalar(&sql).bind(n).fetch_one(&mut *self.tx).await?;
            serde_json::from_str(&raw)?
        } else {
            json!({})
        };
        let mut row = self.patch(kind, columns, &old, body).await?;
        if kind == Kind::Deal {
            self.validate_deal(&old, &mut row, body).await?;
        }
        let contacts = if let Some(list) = body.get("contact_ids") {
            Some(
                self.checked_contacts(list, row["contact_id"].as_i64())
                    .await?,
            )
        } else {
            None
        };
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *self.tx)
            .await?;
        let mut cols = columns.join(",");
        if kind == Kind::Deal
            && let Some(position) = body.get("board_position")
        {
            let n = position
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("Проверьте позицию")?;
            row["board_position"] = json!(n);
            cols.push_str(",board_position");
        }
        if kind == Kind::Deal && id.is_none() && row["name"] == "" {
            let number: i64 = query_scalar("SELECT nextval(pg_get_serial_sequence('deals','id'))")
                .fetch_one(&mut *self.tx)
                .await?;
            cols.insert_str(0, "id,");
            row["id"] = number.into();
            row["name"] = format!("#{number}").into();
        }
        let select = format!("SELECT {cols} FROM jsonb_populate_record(NULL::{table},$1::jsonb)");
        let saved = if let Some(n) = id {
            let reset = if kind == Kind::Deal
                && old["stage_id"] != row["stage_id"]
                && body.get("board_position").is_none()
            {
                ",board_position=NULL"
            } else {
                ""
            };
            let sql =
                format!("UPDATE {table} SET ({cols})=({select}){reset} WHERE id=$2 RETURNING id");
            query_scalar(&sql)
                .bind(row.to_string())
                .bind(n)
                .fetch_one(&mut *self.tx)
                .await?
        } else {
            let sql = format!("INSERT INTO {table} ({cols}) {select} RETURNING id");
            query_scalar(&sql)
                .bind(row.to_string())
                .fetch_one(&mut *self.tx)
                .await?
        };
        self.fields(kind, saved, body.get("fields")).await?;
        let events = self.changes(kind, id.map(|_| &old), &row).await?;
        if kind == Kind::Deal {
            if run_rules && old["stage_id"] != row["stage_id"] {
                let stage = positive(&row["stage_id"])?;
                super::rules::enter(&mut self.tx, saved, stage, Some(actor)).await?;
            }
            if let Some(ids) = contacts {
                self.replace_contacts(saved, ids).await?;
            } else if row["contact_id"].is_null()
                && let Some(previous) = old["contact_id"].as_i64()
            {
                query("DELETE FROM deal_contacts WHERE deal_id=$1 AND contact_id=$2")
                    .bind(saved)
                    .bind(previous)
                    .execute(&mut *self.tx)
                    .await?;
                query("UPDATE deals SET contact_id=(SELECT dc.contact_id FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id AND c.deleted_at IS NULL WHERE dc.deal_id=$1 ORDER BY dc.created_at,dc.contact_id LIMIT 1) WHERE id=$1").bind(saved).execute(&mut *self.tx).await?;
            }
            query("INSERT INTO activity(deal_id,user_id,event) SELECT $1,$2,unnest($3::text[])")
                .bind(saved)
                .bind(actor)
                .bind(events)
                .execute(&mut *self.tx)
                .await?;
        } else {
            self.index_entity(kind, saved, &row).await?;
            query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) SELECT $1,$2,$3,unnest($4::text[])")
                .bind(label).bind(saved).bind(actor).bind(events).execute(&mut *self.tx).await?;
        }
        Ok(saved)
    }

    pub(super) async fn require_visible(&mut self, kind: Kind, id: i64) -> Result<()> {
        if self.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
            return Err("Запись не найдена".into());
        }
        Ok(())
    }

    async fn patch(
        &mut self,
        kind: Kind,
        columns: &[&str],
        old: &Value,
        body: &Value,
    ) -> Result<Value> {
        let input = body.as_object().ok_or("Ожидается карточка")?;
        if input.is_empty()
            || input.keys().any(|k| {
                !columns.contains(&k.as_str())
                    && k != "fields"
                    && !(kind == Kind::Deal
                        && matches!(k.as_str(), "contact_ids" | "board_position"))
            })
        {
            return Err("Проверьте поля карточки".into());
        }
        let u = self.user().ok_or("Нет доступа")?;
        let creating = old.get("id").is_none();
        let mut row = json!({});
        for &key in columns {
            let raw = body.get(key).unwrap_or(&old[key]);
            if key.ends_with("_id") {
                row[key] = if raw.is_null() {
                    Value::Null
                } else {
                    json!(positive(raw)?)
                };
                continue;
            }
            if key == "price" {
                let price = if creating && !input.contains_key(key) {
                    0
                } else {
                    raw.as_i64().ok_or("Проверьте бюджет")?
                };
                if !(0..9_007_199_254_740_992).contains(&price) {
                    return Err("Проверьте бюджет".into());
                }
                row[key] = price.into();
                continue;
            }
            if !input.contains_key(key) {
                row[key] = text(raw).into();
                continue;
            }
            let value = clean(raw, limit(key))?;
            if !creating {
                if key == "notes" && !can(u, SEE_NOTES) {
                    row[key] = old[key].clone();
                    continue;
                }
                if !can(u, SEE_CONTACT_DETAILS) {
                    let before = text(&old[key]);
                    if matches!(key, "phone" | "work_phone" | "email" | "email2" | "email3")
                        || crm_core::sql::mask(before) != before
                    {
                        row[key] = old[key].clone();
                        continue;
                    }
                }
            }
            row[key] = match (kind, key) {
                (Kind::Contact, "phone" | "work_phone") => values::phone(raw).into(),
                (Kind::Contact, "email" | "email2" | "email3") => {
                    values::mail(raw, key == "email3")
                        .ok_or("Проверьте почту")?
                        .into()
                }
                _ => value.into(),
            };
        }
        if kind == Kind::Contact {
            // The three name fields represent one value. A partial edit must
            // never overwrite a masked component through a different alias.
            let names = ["name", "first_name", "last_name"];
            if !creating
                && !can(u, SEE_CONTACT_DETAILS)
                && names.iter().any(|k| {
                    let v = text(&old[*k]);
                    crm_core::sql::mask(v) != v
                })
            {
                for key in names {
                    row[key] = old[key].clone();
                }
            } else if input.contains_key("first_name") || input.contains_key("last_name") {
                let (name, first, last) = values::person(&row, old);
                row["name"] = name.into();
                row["first_name"] = first.into();
                row["last_name"] = last.into();
            } else if input.contains_key("name") {
                let (name, first, last) = values::person(&json!({"name":row["name"]}), old);
                row["name"] = name.into();
                row["first_name"] = first.into();
                row["last_name"] = last.into();
            }
            if creating
                && row["name"] == ""
                && let Some(name) = ["phone", "work_phone", "email", "position"]
                    .iter()
                    .map(|k| text(&row[*k]))
                    .find(|v| !v.is_empty())
                    .map(str::to_owned)
            {
                row["name"] = name.clone().into();
                row["first_name"] = name.into();
            }
        }
        if kind != Kind::Deal && row["name"] == "" {
            return Err(if kind == Kind::Contact {
                "Заполните хотя бы одно поле контакта"
            } else {
                "Укажите название или имя"
            }
            .into());
        }
        if creating && row["owner_id"].is_null() {
            row["owner_id"] = u.id.into()
        }
        if creating || row["owner_id"] != old["owner_id"] {
            self.check_owner(kind, row["owner_id"].as_i64()).await?;
        } else if let Some(id) = body.get("owner_id").and_then(Value::as_i64) {
            let guest:bool=query_scalar("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND r.kind='guest')").bind(id).fetch_one(&mut *self.tx).await?;
            if guest {
                return Err("Ответственный недоступен".into());
            }
        }
        for (key, target) in [("company_id", Kind::Company), ("contact_id", Kind::Contact)] {
            if row[key] != old[key]
                && let Some(n) = row[key].as_i64()
                && self.sales_rows(target, 0, 1, Some(n)).await?.is_empty()
            {
                return Err("Проверьте связь".into());
            }
        }
        Ok(row)
    }

    pub(super) async fn check_owner(&mut self, kind: Kind, owner: Option<i64>) -> Result<()> {
        let allowed = if kind == Kind::Deal {
            self.people()
                .await?
                .is_none_or(|ids| owner.is_some_and(|id| ids.contains(&id)))
        } else {
            let u = self.user().ok_or("Нет доступа")?;
            can(u, SECTION_BASE) || owner == Some(u.id)
        };
        if !allowed {
            let u = self.user().ok_or("Нет прав")?;
            return Err(
                if kind == Kind::Deal && u.deal_scope == "group" && u.group_id.is_some() {
                    "Можно назначать только сотрудникам своего отдела"
                } else {
                    "Можно назначать только себе"
                }
                .into(),
            );
        }
        if let Some(n) = owner {
            let active:bool=query_scalar("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id
                WHERE u.id=$1 AND r.kind<>'guest' AND u.disabled_at IS NULL
                AND (u.access_until IS NULL OR u.access_until>floor(extract(epoch FROM clock_timestamp()))))")
                .bind(n).fetch_one(&mut *self.tx).await?;
            if !active {
                return Err("Ответственный недоступен".into());
            }
        }
        Ok(())
    }
}

impl Request {
    async fn validate_deal(&mut self, old: &Value, row: &mut Value, body: &Value) -> Result<()> {
        let stage = positive(&row["stage_id"])?;
        let pipes = self.user().ok_or("Нет доступа")?.pipeline_ids.clone();
        let kind:String=query_scalar("SELECT s.kind FROM stages s JOIN pipelines p ON s.pipeline_id=p.id
             WHERE s.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2)) FOR SHARE OF s,p")
            .bind(stage).bind(pipes).fetch_optional(&mut *self.tx).await?.ok_or("Этап не найден")?;
        if kind == "lost" {
            if (old["stage_id"] != stage && body.get("loss_reason").is_none())
                || matches!(text(&row["loss_reason"]), "" | "Без причины")
            {
                return Err("Укажите причину отказа".into());
            }
        } else {
            row["loss_reason"] = "".into()
        }
        if old.get("id").is_some() && row["name"] == "" {
            row["name"] = json!(format!("#{}", old["id"]));
        }
        Ok(())
    }

    async fn checked_contacts(&mut self, contacts: &Value, main: Option<i64>) -> Result<Vec<i64>> {
        let list = contacts.as_array().ok_or("Ожидается список контактов")?;
        let mut ids = list.iter().map(positive).collect::<Result<BTreeSet<_>>>()?;
        ids.extend(main);
        let ids = ids.into_iter().collect::<Vec<_>>();
        let user = self.user().ok_or("Нет доступа")?;
        // Never grant visibility through the link that is currently being inserted.
        let all = can(user, SECTION_BASE);
        let visible: Vec<i64> = if all {
            query_scalar("SELECT id FROM contacts WHERE id=ANY($1) AND deleted_at IS NULL")
                .bind(&ids)
                .fetch_all(&mut *self.tx)
                .await?
        } else {
            let mut found = Vec::new();
            for id in &ids {
                if self
                    .sales_rows(Kind::Contact, 0, 1, Some(*id))
                    .await?
                    .is_empty()
                {
                    return Err("Контакт не найден".into());
                }
                found.push(*id);
            }
            found
        };
        if visible.len() != ids.len() {
            return Err("Контакт не найден".into());
        }
        Ok(ids)
    }

    async fn replace_contacts(&mut self, deal: i64, ids: Vec<i64>) -> Result<()> {
        query("DELETE FROM deal_contacts WHERE deal_id=$1 AND NOT(contact_id=ANY($2))")
            .bind(deal)
            .bind(&ids)
            .execute(&mut *self.tx)
            .await?;
        query("INSERT INTO deal_contacts(deal_id,contact_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT DO NOTHING")
            .bind(deal).bind(&ids).execute(&mut *self.tx).await?;
        Ok(())
    }

    pub(super) async fn fields(
        &mut self,
        kind: Kind,
        id: i64,
        input: Option<&Value>,
    ) -> Result<()> {
        let Some(input) = input else { return Ok(()) };
        let details = can(self.user().ok_or("Нет доступа")?, SEE_CONTACT_DETAILS);
        for (key, value) in input.as_object().ok_or("Ожидаются значения полей")?
        {
            let field = key.parse::<i64>()?;
            if field <= 0 || key != &field.to_string() {
                return Err("Некорректный номер поля".into());
            }
            let raw = clean(value, 1000)?;
            let (name, ty, options): (String, String, String) = query_as(
                "SELECT name,field_type,options_json::text FROM custom_fields
                 WHERE id=$1 AND entity_type=$2 AND api_only=0 FOR SHARE",
            )
            .bind(field)
            .bind(kind.names().1)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or("Поле недоступно")?;
            if !details && crm_core::access::messenger(&name) {
                return Err("Поле недоступно".into());
            }
            if !details {
                let before: Option<String> = query_scalar(
                    "SELECT value FROM custom_field_values WHERE field_id=$1 AND entity_id=$2",
                )
                .bind(field)
                .bind(id)
                .fetch_optional(&mut *self.tx)
                .await?;
                if before.is_some_and(|s| crm_core::sql::mask(&s) != s) {
                    return Err("Поле недоступно".into());
                }
            }
            if let Some(msg) =
                values::validate(&json!({"field_type":ty,"options_json":options}), raw)
            {
                return Err(msg.into());
            }
            let changed = query(
                "INSERT INTO custom_field_values(field_id,entity_id,value) VALUES($1,$2,$3)
                ON CONFLICT(field_id,entity_id) DO UPDATE SET value=excluded.value
                WHERE custom_field_values.value IS DISTINCT FROM excluded.value",
            )
            .bind(field)
            .bind(id)
            .bind(raw)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
            if changed > 0 && kind != Kind::Deal {
                let actor = self.user().ok_or("Нет прав")?.id;
                query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) VALUES($1,$2,$3,$4)")
                  .bind(kind.names().1).bind(id).bind(actor).bind(format!("Поле «{name}»: {raw}")).execute(&mut *self.tx).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn index_entity(&mut self, kind: Kind, id: i64, row: &Value) -> Result<()> {
        let label = kind.names().1;
        let mail = ["email", "email2", "email3"]
            .map(|k| text(&row[k]))
            .join(",");
        let office = row["company_id"].as_i64();
        let person = if kind == Kind::Contact {
            values::person_key(text(&row["name"]))
        } else {
            String::new()
        };
        let mut keys = values::dup_keys(
            label,
            text(&row["phone"]),
            text(&row["work_phone"]),
            &mail,
            text(&row["website"]),
        );
        let fields: Vec<(String, String)> = query_as(
            "SELECT f.name,v.value FROM custom_field_values v
            JOIN custom_fields f ON f.id=v.field_id WHERE f.entity_type=$1 AND v.entity_id=$2",
        )
        .bind(label)
        .bind(id)
        .fetch_all(&mut *self.tx)
        .await?;
        for (name, value) in fields {
            if values::inn_field(&name) {
                let inn = values::inn(&value);
                if !inn.is_empty() {
                    keys.push(format!("inn:{inn}"))
                }
            }
        }
        keys.sort();
        keys.dedup();
        // Keep previously acknowledged collisions, but never exempt a new key.
        // A shared office is only an exception for distinct people, never for a tax id.
        let duplicate: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM entity_keys k WHERE k.kind=$1 AND k.key=ANY($2)
              AND k.entity_id<>$3
              AND NOT ($4::bigint IS NOT NULL AND k.company_id IS NOT DISTINCT FROM $4
                       AND k.person<>$5 AND k.key NOT LIKE 'inn:%')
              AND NOT EXISTS(SELECT FROM entity_keys prev
                  WHERE prev.kind=$1 AND prev.entity_id=$3 AND prev.key=k.key
                    AND (k.key LIKE 'inn:%' OR prev.company_id IS DISTINCT FROM k.company_id
                         OR prev.company_id IS NULL OR prev.person=k.person)))",
        )
        .bind(label)
        .bind(&keys)
        .bind(id)
        .bind(office)
        .bind(&person)
        .fetch_one(&mut *self.tx)
        .await?;
        if duplicate {
            return Err("Запись с такими реквизитами уже существует".into());
        }
        if kind == Kind::Company {
            let name = values::company(text(&row["name"]));
            if !name.is_empty() {
                keys.push(format!("name:{name}"))
            }
        }
        query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=$2")
            .bind(label)
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        query(
            "INSERT INTO entity_keys(kind,key,entity_id,company_id,person)
            SELECT $1,unnest($2::text[]),$3,$4,$5",
        )
        .bind(label)
        .bind(keys)
        .bind(id)
        .bind(office)
        .bind(person)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
}
