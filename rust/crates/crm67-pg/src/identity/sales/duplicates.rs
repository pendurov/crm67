// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::sales_values as values;
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn kind_for(label: &str) -> Result<Kind> {
    match label {
        "contact" => Ok(Kind::Contact),
        "company" => Ok(Kind::Company),
        _ => Err("Проверьте тип записи".into()),
    }
}
fn reason(key: &str) -> &'static str {
    match key.split(':').next().unwrap_or("") {
        "phone" => "тот же телефон",
        "email" => "та же почта",
        "inn" => "тот же ИНН",
        "site" => "тот же сайт",
        "person" => "то же имя в той же компании",
        _ => "похожее название",
    }
}
impl Request {
    pub async fn duplicates(&mut self, path: &str, q: &HashMap<String, String>) -> Result<Value> {
        let get = |key: &str| q.get(key).map_or("", String::as_str);
        let kind = kind_for(get("kind"))?;
        let (table, label) = kind.names();
        let u = self.user().ok_or("Нет прав")?;
        let similar = path == "duplicates/similar";
        if !similar && !can(u, CONTACTS_EDIT) {
            return Err("Нет прав".into());
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        if !similar
            && (!details
                || !can(u, SEE_NOTES)
                || u.pipeline_ids.is_some()
                || u.deal_scope != "all"
                || !can(u, SECTION_BASE))
        {
            return Err("Нет прав".into());
        }
        let mut out = Vec::new();
        if path == "merges" {
            let rows:Vec<(i64,String)>=query_as("SELECT target_id,jsonb_build_object('id',m.id,'kind',kind,'target_id',target_id,'label',label,'created_at',m.created_at,'undone_at',undone_at,'user_name',u.name,'source_ids',source_ids_json)::text FROM entity_merges m LEFT JOIN users u ON u.id=m.user_id WHERE m.kind=$1 ORDER BY m.id DESC LIMIT 50").bind(label).fetch_all(&mut *self.tx).await?;
            for (id, raw) in rows {
                if !self.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
                    out.push(serde_json::from_str::<Value>(&raw)?)
                }
            }
            return Ok(Value::Array(out));
        }
        let mut wanted = Vec::new();
        if similar {
            if details {
                wanted = values::dup_keys(label, get("phone"), "", get("email"), get("website"));
                let inn = values::inn(get("inn"));
                if !inn.is_empty() {
                    wanted.push(format!("inn:{inn}"))
                }
            }
            let name = values::company(get("name"));
            if kind == Kind::Company && !name.is_empty() {
                wanted.push(format!("name:{name}"))
            }
            if kind == Kind::Contact
                && let Ok(id) = get("company_id").parse::<i64>()
                && !self
                    .sales_rows(Kind::Company, 0, 1, Some(id))
                    .await?
                    .is_empty()
            {
                let name = values::person_key(get("name"));
                if !name.is_empty() {
                    wanted.push(format!("person:{id}:{name}"))
                }
            }
            if wanted.is_empty() {
                return Ok(json!([]));
            }
        }
        let sql=format!("WITH keys(id,key) AS (SELECT entity_id,key FROM entity_keys WHERE kind=$1 AND ($2 OR key LIKE 'name:%')),
        matches AS (SELECT key FROM keys WHERE NOT $3 GROUP BY key HAVING count(*)>1)
        SELECT k.id,k.key FROM keys k JOIN {table} e ON e.id=k.id WHERE e.deleted_at IS NULL AND
        (CASE WHEN $3 THEN k.key=ANY($4) ELSE k.key IN(SELECT key FROM matches) END) ORDER BY k.id,k.key LIMIT 5001");
        let mut rows: Vec<(i64, String)> = query_as(&sql)
            .bind(label)
            .bind(details)
            .bind(similar)
            .bind(&wanted)
            .fetch_all(&mut *self.tx)
            .await?;
        if kind == Kind::Contact && (!similar || wanted.iter().any(|k| k.starts_with("person:"))) {
            let company = get("company_id").parse::<i64>().ok().filter(|_| similar);
            let names:Vec<(i64,i64,String)>=query_as("SELECT id,company_id,name FROM contacts WHERE deleted_at IS NULL AND company_id IS NOT NULL AND (CASE WHEN $1::bigint IS NULL THEN company_id IN (SELECT company_id FROM contacts WHERE deleted_at IS NULL GROUP BY company_id HAVING count(*)>1) ELSE company_id=$1 END) ORDER BY id LIMIT 50001").bind(company).fetch_all(&mut *self.tx).await?;
            if names.len() > 50000 {
                return Err("Проверьте количество контактов".into());
            }
            let mut groups = BTreeMap::<String, Vec<i64>>::new();
            for (id, org, name) in names {
                let person = values::person_key(&name);
                if !person.is_empty() {
                    groups
                        .entry(format!("person:{org}:{person}"))
                        .or_default()
                        .push(id);
                }
            }
            for (key, ids) in groups {
                if (similar && wanted.contains(&key)) || (!similar && ids.len() > 1) {
                    rows.extend(ids.into_iter().map(|id| (id, key.clone())));
                }
            }
        }
        if rows.len() > 5000 {
            return Err("Проверьте количество совпадений".into());
        }
        let except = get("except").parse().ok();
        let mut keys = BTreeMap::<i64, Vec<String>>::new();
        for (id, key) in rows {
            if !similar || Some(id) != except {
                keys.entry(id).or_default().push(key);
            }
        }
        let mut by_key = BTreeMap::<String, Vec<i64>>::new();
        let mut items = BTreeMap::new();
        for (id, matches) in keys {
            let Some(mut row) = self.sales_rows(kind, 0, 1, Some(id)).await?.pop() else {
                continue;
            };
            if similar {
                let reasons: BTreeSet<_> = matches.iter().map(|s| reason(s)).collect();
                out.push(json!({"id":id,"name":row["name"],"phone":row["phone"],"email":row["email"],"reasons":reasons}));
                if out.len() == 5 {
                    break;
                }
                continue;
            }
            for key in matches {
                by_key.entry(key).or_default().push(id);
            }
            let extra = if kind == Kind::Company {
                "(SELECT count(*) FROM contacts WHERE company_id=$1 AND deleted_at IS NULL)"
            } else {
                "0"
            };
            let meta:String=query_scalar(&format!("SELECT jsonb_build_object('owner_name',(SELECT name FROM users WHERE id=$3),'contacts_count',{extra},
            'deals_count',(SELECT count(*) FROM deals WHERE {label}_id=$1 AND deleted_at IS NULL),
            'tasks_count',(SELECT count(*) FROM tasks WHERE {label}_id=$1 AND deleted_at IS NULL),
            'files_count',(SELECT count(*) FROM attachments WHERE entity_type=$2 AND entity_id=$1),
            'notes_count',(SELECT count(*) FROM entity_notes WHERE entity_type=$2 AND entity_id=$1),
            'custom',coalesce((SELECT jsonb_object_agg(v.field_id,v.value) FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id WHERE f.entity_type=$2 AND v.entity_id=$1 AND f.api_only=0 AND $4),'{{}}'))::text")).bind(id).bind(label).bind(row["owner_id"].as_i64()).bind(details).fetch_one(&mut *self.tx).await?;
            row.as_object_mut()
                .ok_or("Проверьте запись")?
                .extend(serde_json::from_str::<serde_json::Map<String, Value>>(
                    &meta,
                )?);
            items.insert(id, row);
        }
        if similar {
            return Ok(Value::Array(out));
        }
        let dismissed: Vec<(i64, i64)> =
            query_as("SELECT a_id,b_id FROM duplicate_dismissals WHERE kind=$1 AND a_id=ANY($2)")
                .bind(label)
                .bind(items.keys().copied().collect::<Vec<_>>())
                .fetch_all(&mut *self.tx)
                .await?;
        let skip: BTreeSet<_> = dismissed.into_iter().collect();
        let mut edges = BTreeMap::<i64, Vec<(i64, &str)>>::new();
        for (key, ids) in by_key {
            if ids.len() > 200 {
                return Err("Проверьте количество совпадений".into());
            }
            for (i, &a) in ids.iter().enumerate() {
                for &b in &ids[i + 1..] {
                    if !skip.contains(&(a, b)) {
                        edges.entry(a).or_default().push((b, reason(&key)));
                        edges.entry(b).or_default().push((a, reason(&key)));
                    }
                }
            }
        }
        while let Some(&first) = edges.keys().next() {
            let mut stack = vec![first];
            let mut group = BTreeSet::new();
            let mut reasons = BTreeSet::new();
            while let Some(n) = stack.pop() {
                if let Some(links) = edges.remove(&n) {
                    group.insert(n);
                    for (other, why) in links {
                        reasons.insert(why);
                        stack.push(other);
                    }
                }
            }
            let cards: Vec<_> = group.iter().filter_map(|n| items.remove(n)).collect();
            out.push(json!({"ids":group,"items":cards,"reasons":reasons}));
        }
        Ok(Value::Array(out))
    }
}
impl Accounts {
    pub async fn dismiss_duplicates(&self, h: &HeaderMap, b: &Value) -> Result<()> {
        let kind = kind_for(b["kind"].as_str().unwrap_or(""))?;
        let ids: BTreeSet<i64> =
            serde_json::from_value(b["ids"].clone()).map_err(|_| "Проверьте записи")?;
        if !(2..=200).contains(&ids.len()) {
            return Err("Проверьте записи".into());
        }
        let route = Declaration::need(&[CONTACTS_EDIT]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/duplicates/dismiss", "local", &route)
            .await?;
        let me = r.user().ok_or("Нет прав")?.id;
        for &id in &ids {
            if r.sales_rows(kind, 0, 1, Some(id)).await?.is_empty() {
                return Err("Запись не найдена".into());
            }
        }
        query("WITH ids AS (SELECT unnest($1::bigint[]) id) INSERT INTO duplicate_dismissals(kind,a_id,b_id,user_id) SELECT $2,a.id,b.id,$3 FROM ids a JOIN ids b ON a.id<b.id ON CONFLICT DO NOTHING").bind(ids.into_iter().collect::<Vec<_>>()).bind(kind.names().1).bind(me).execute(&mut *r.tx).await?;
        r.tx.commit().await?;
        Ok(())
    }
}
mod merge;
