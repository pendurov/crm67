// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::csv_input::{COMPANIES, CONTACTS, DEALS, Records, money};

impl Accounts {
    pub async fn import_csv(&self, h: &HeaderMap, file: &str, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let (kind, aliases, right) = match file {
            "deals.csv" => (Kind::Deal, DEALS, DEALS_IMPORT),
            "contacts.csv" => (Kind::Contact, CONTACTS, CONTACTS_IMPORT),
            "companies.csv" => (Kind::Company, COMPANIES, CONTACTS_IMPORT),
            _ => return Err("Запись не найдена".into()),
        };
        let route = Declaration::need(&[right]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/import", "local", &route)
            .await?;
        let user = r.user().ok_or("Нет прав")?;
        let me = user.id;
        let pipes = user.pipeline_ids.clone();
        let csv = b["csv"]
            .as_str()
            .filter(|s| s.encode_utf16().count() <= 900000)
            .ok_or("Проверьте размер CSV")?;
        let mut rows = Records::new(csv);
        let header = rows
            .next()
            .ok_or("Проверьте CSV")?
            .map_err(|_| "Проверьте кавычки CSV")?
            .into_iter()
            .map(|s| s.trim().to_lowercase())
            .collect::<Vec<_>>();
        let columns: Vec<_> = aliases
            .iter()
            .filter_map(|(key, names)| {
                header
                    .iter()
                    .position(|s| names.contains(&s.as_str()))
                    .map(|i| (*key, i))
            })
            .collect();
        if !columns
            .iter()
            .any(|(key, _)| matches!(*key, "name" | "first_name"))
        {
            return Err("В CSV нужна колонка name или название записи".into());
        }
        let mut stages: Vec<(i64, String)> = vec![];
        if kind == Kind::Deal {
            let pipe = b["pipeline_id"]
                .as_i64()
                .or_else(|| b["pipeline_id"].as_str()?.parse().ok())
                .ok_or("Проверьте воронку")?;
            stages=query_as("SELECT s.id,s.name FROM stages s JOIN pipelines p ON p.id=s.pipeline_id WHERE p.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR p.id=ANY($2)) ORDER BY s.kind<>'active',s.sort_order,s.id")
                .bind(pipe).bind(pipes).fetch_all(&mut *r.tx).await?;
            if stages.is_empty() {
                return Err("Запись не найдена".into());
            }
        }
        let mut imported = 0;
        let mut skipped = 0;
        for row in rows {
            let row = row.map_err(|_| "Проверьте кавычки CSV")?;
            let mut data = json!({});
            for &(key, i) in &columns {
                if let Some(value) = row.get(i).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    data[key] = json!(value);
                }
            }
            if data["name"].is_null() && data["first_name"].is_null() {
                skipped += 1;
                continue;
            }
            let owner = if kind != Kind::Deal && !can(r.user().ok_or("Нет прав")?, SECTION_BASE)
            {
                me
            } else if let Some(name) = data["owner"].as_str() {
                query_scalar("SELECT id FROM users WHERE disabled_at IS NULL AND crm67_lower(name)=crm67_lower($1) ORDER BY id LIMIT 1").bind(name).fetch_optional(&mut *r.tx).await?.unwrap_or(me)
            } else {
                me
            };
            data["owner_id"] = json!(owner);
            if kind == Kind::Deal {
                let Some(price) = money(data["price"].as_str().unwrap_or("")) else {
                    skipped += 1;
                    continue;
                };
                data["price"] = json!(price as i64);
                let stage = data["stage"]
                    .as_str()
                    .and_then(|name| {
                        stages
                            .iter()
                            .find(|s| s.1.to_lowercase() == name.to_lowercase())
                    })
                    .unwrap_or(&stages[0]);
                data["stage_id"] = json!(stage.0);
                if !data["loss"].is_null() {
                    data["loss_reason"] = data["loss"].clone()
                }
            }
            query("SAVEPOINT csv_row").execute(&mut *r.tx).await?;
            let result = r.import_record(kind, data, owner).await;
            match result {
                Ok(()) => imported += 1,
                Err(e) if e.to_string() == "Запись с такими реквизитами уже существует" =>
                {
                    query("ROLLBACK TO SAVEPOINT csv_row")
                        .execute(&mut *r.tx)
                        .await?;
                    skipped += 1;
                }
                Err(e) => return Err(e),
            }
            query("RELEASE SAVEPOINT csv_row")
                .execute(&mut *r.tx)
                .await?;
        }
        if imported + skipped == 0 {
            return Err("Проверьте строки CSV".into());
        }
        r.tx.commit().await?;
        Ok(json!({"imported":imported,"skipped":skipped}))
    }
}

impl Request {
    async fn import_record(&mut self, kind: Kind, mut data: Value, owner: i64) -> Result<()> {
        let u = self.user().ok_or("Нет прав")?;
        let base = can(u, SECTION_BASE);
        let create = can(u, CONTACTS_CREATE);
        let me = u.id;
        let mut company = None;
        for (key, field, target) in [
            ("company", "company_id", Kind::Company),
            ("contact", "contact_id", Kind::Contact),
        ] {
            let Some(name) = data[key].as_str() else {
                continue;
            };
            let sql = match target {
                Kind::Company => {
                    "SELECT id FROM companies WHERE deleted_at IS NULL AND crm67_lower(name)=crm67_lower($1) AND ($2 OR owner_id=$3) ORDER BY id LIMIT 1"
                }
                _ => {
                    "SELECT id FROM contacts WHERE deleted_at IS NULL AND crm67_lower(name)=crm67_lower($1) AND ($2 OR owner_id=$3) AND company_id IS NOT DISTINCT FROM $4 ORDER BY id LIMIT 1"
                }
            };
            let mut lookup = query_scalar::<_, i64>(sql).bind(name).bind(base).bind(me);
            if target == Kind::Contact {
                lookup = lookup.bind(company)
            }
            let id = if let Some(id) = lookup.fetch_optional(&mut *self.tx).await? {
                id
            } else {
                if !create {
                    return Err("Нет прав".into());
                }
                let mut entity = json!({"name":name,"owner_id":owner});
                if target == Kind::Contact {
                    entity["company_id"] = json!(company)
                }
                self.save(target, None, &entity).await?
            };
            if target == Kind::Company {
                company = Some(id)
            }
            data[field] = json!(id);
        }
        if let Some(map) = data.as_object_mut() {
            for key in ["company", "contact", "stage", "owner", "loss"] {
                map.remove(key);
            }
        }
        self.save(kind, None, &data).await?;
        Ok(())
    }
}
