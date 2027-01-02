// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use crm_core::import_input::sheet::{cut, lower};
type ImportedFields = BTreeMap<(String, String), Value>;
impl Request {
    async fn import_fields(
        &mut self,
        job: i64,
        specs: &[amo::RemoteField],
    ) -> Result<ImportedFields> {
        let mut fields = ImportedFields::new();
        if specs.is_empty() {
            return Ok(fields);
        }
        query("LOCK TABLE custom_fields IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *self.tx)
            .await?;
        for field in specs {
            let existing:Option<(i64,String,String)>=query_as("SELECT id,field_type,options_json::text FROM custom_fields WHERE entity_type=$1 AND crm67_lower(name)=crm67_lower($2) AND api_only=0 ORDER BY id LIMIT 1")
                .bind(&field.kind).bind(&field.name).fetch_optional(&mut *self.tx).await?;
            let (id, ty, options) = if let Some(row) = existing {
                row
            } else {
                let options = serde_json::to_string(&field.options)?;
                let id:i64=query_scalar("INSERT INTO custom_fields(entity_type,name,field_type,options_json,sort_order)
                   SELECT $1,$2,$3,$4::jsonb,coalesce(max(sort_order),-1)+1 FROM custom_fields WHERE entity_type=$1
                   HAVING count(*) FILTER(WHERE crm67_lower(name)=crm67_lower($2))=0 RETURNING id")
                  .bind(&field.kind).bind(&field.name).bind(&field.ty).bind(&options).fetch_optional(&mut *self.tx).await?.ok_or("Проверьте название поля")?;
                (id, field.ty.clone(), options)
            };
            let spec = json!({"field_type":ty,"options_json":options});
            self.link_source(job, "field", &field.source, id).await?;
            for (record, value) in &field.values {
                if crm_core::sales_values::validate(&spec, value).is_some()
                    || value.encode_utf16().count() > 1000
                {
                    return Err("Проверьте тип и значения пользовательских полей".into());
                }
                let values = fields
                    .entry((field.kind.clone(), record.clone()))
                    .or_insert_with(|| json!({}));
                if !values[&id.to_string()].is_null() {
                    return Err("Проверьте название поля".into());
                }
                values[id.to_string()] = json!(value);
            }
        }
        Ok(fields)
    }
}

struct Cards<'a> {
    cfg: &'a Value,
    me: i64,
    job: i64,
    companies: Directory,
    contacts: Directory,
}
type Directory = BTreeMap<String, i64>;
fn owner(cfg: &Value, who: &Option<String>, me: i64) -> i64 {
    who.as_deref()
        .and_then(|k| cfg["users"][k]["userId"].as_i64())
        .unwrap_or(me)
}
fn selected<'a>(
    model: &'a amo::Model,
    cfg: &'a Value,
) -> impl Iterator<Item = (&'a Value, &'a amo::PipelineRows)> {
    cfg["pipelines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            model
                .pipelines
                .iter()
                .find(|v| p["id"] == v.source_id)
                .map(|v| (p, v))
        })
}
fn card(name: &str, phones: &[(String, bool)], emails: &[String], user: i64) -> Value {
    let mut list = phones.to_vec();
    list.sort_by_key(|(_, mobile)| !*mobile);
    let primary = list.first().map_or("", |t| t.0.as_str());
    let name = if name.is_empty() {
        emails.first().map_or(primary, |v| v.as_str())
    } else {
        name
    };
    let mut body = json!({"name":name,"owner_id":user,"phone":crm_core::import_input::sheet::format_phone(primary)});
    if let Some((phone, _)) = list.get(1) {
        body["work_phone"] = json!(phone)
    }
    let more = list
        .iter()
        .skip(2)
        .map(|p| p.0.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if !more.is_empty() {
        body["notes"] = json!(more)
    }
    for (i, key) in ["email", "email2", "email3"].iter().enumerate() {
        if let Some(email) = emails.get(i) {
            body[*key] = json!(if i == 2 {
                emails[2..].join(", ")
            } else {
                email.clone()
            })
        }
    }
    body
}

struct Candidate<'a> {
    pipeline: &'a Value,
    name: &'a str,
    keys: Vec<String>,
    office: Option<i64>,
}

fn keys(kind: &str, phones: &[(String, bool)], emails: &[String], site: &str) -> Vec<String> {
    let phones = phones
        .iter()
        .map(|p| p.0.as_str())
        .collect::<Vec<_>>()
        .join(",");
    crm_core::sales_values::dup_keys(kind, &phones, "", &emails.join(","), site)
}

impl Request {
    // Resolve only unequivocal matches, preserving the office phone exception used by index_entity.
    async fn match_csv(
        &mut self,
        kind: Kind,
        candidates: BTreeMap<&str, Candidate<'_>>,
        known: &mut Directory,
        merges: &mut Vec<Value>,
    ) -> Result<()> {
        let (table, label) = kind.names();
        let wanted = candidates
            .iter()
            .filter(|(id, _)| !known.contains_key(**id))
            .flat_map(|(_, c)| c.keys.iter().map(String::as_str))
            .collect::<BTreeSet<_>>();
        if wanted.is_empty() {
            return Ok(());
        }
        let hits:Vec<(String,i64,Option<i64>,String)>=query_as(&format!("SELECT k.key,k.entity_id,k.company_id,k.person FROM entity_keys k JOIN {table} t ON t.id=k.entity_id WHERE k.kind=$1 AND k.key=ANY($2) AND t.deleted_at IS NULL"))
            .bind(label).bind(wanted.into_iter().collect::<Vec<_>>()).fetch_all(&mut *self.tx).await?;
        let mut by_key = BTreeMap::new();
        for (key, id, office, person) in hits {
            by_key
                .entry(key)
                .or_insert_with(Vec::new)
                .push((id, office, person));
        }
        for (src, c) in candidates {
            if known.contains_key(src) {
                continue;
            }
            let person = crm_core::sales_values::person_key(c.name);
            let mut found = None;
            for key in &c.keys {
                for (id, office, other) in by_key.get(key).into_iter().flatten() {
                    if c.office.is_some() && c.office == *office && *other != person {
                        continue;
                    }
                    if let Some((prior, _)) = found {
                        if prior != *id {
                            return Err(
                                "Найдено несколько совпадений. Проверьте дубли перед переносом"
                                    .into(),
                            );
                        }
                    } else {
                        found = Some((*id, key.split(':').next().ok_or(BAD)?));
                    }
                }
            }
            if let Some((id, reason)) = found {
                known.insert(src.to_owned(), id);
                merges.push(json!({"pipeline":c.pipeline,"kind":label,"crmId":id,"srcIds":[src],"names":[c.name],"reason":reason}));
            }
        }
        Ok(())
    }
}

impl Request {
    // Match by source id first. Never overwrite an already imported record.
    async fn mapped(&mut self, kind: Kind, keys: BTreeSet<&str>) -> Result<Directory> {
        let (table, key) = kind.names();
        let rows:Vec<(String,i64)>=query_as(&format!("SELECT m.src_id,t.id FROM migration_map m JOIN {table} t ON t.id=m.crm_id WHERE m.kind=$1 AND m.src_id=ANY($2) AND t.deleted_at IS NULL"))
            .bind(key).bind(keys.into_iter().collect::<Vec<_>>()).fetch_all(&mut *self.tx).await?;
        Ok(rows.into_iter().collect())
    }

    pub(super) async fn csv_plan(&mut self, model: &amo::Model, cfg: &Value) -> Result<Value> {
        let mut deals = BTreeSet::new();
        let mut contacts = BTreeSet::new();
        let mut companies = BTreeSet::new();
        let mut conflicts = vec![];
        let mut targets = json!({});
        let mut used: BTreeSet<String> = query_scalar::<_, String>("SELECT name FROM pipelines")
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(|s| lower(s))
            .collect();
        for (p, pipe) in selected(model, cfg) {
            let existing:Option<(i64,String)>=query_as("SELECT p.id,p.name FROM crm67_csv_pipelines m JOIN pipelines p ON p.id=m.pipeline_id WHERE m.source_key=$1")
                .bind(&pipe.key).fetch_optional(&mut *self.tx).await?;
            let mut name = p["targetName"].as_str().unwrap_or(&pipe.name).to_owned();
            let id = if let Some((id, current)) = existing {
                name = current;
                Some(id)
            } else {
                if used.contains(&lower(&name)) {
                    if p["targetName"].is_string() {
                        return Err("Проверьте название воронки, оно уже занято".into());
                    }
                    let base = cut(&name, 75);
                    for i in 1.. {
                        name = format!("{base} (ОМА {i})");
                        if !used.contains(&lower(&name)) {
                            break;
                        }
                    }
                    conflicts.push(json!({"id":p["id"],"name":pipe.name,"suggest":name}));
                }
                used.insert(lower(&name));
                None
            };
            targets[&pipe.key] = json!({"id":id,"name":name});
            for row in &pipe.deals {
                deals.insert(row.id.as_str());
            }
        }
        let found = self.mapped(Kind::Deal, deals.clone()).await?;
        let mut notes = 0;
        let mut calls = 0;
        let mut tasks = 0;
        for (_, pipe) in selected(model, cfg) {
            for d in &pipe.deals {
                if found.contains_key(&d.id) {
                    continue;
                }
                for c in d.contacts() {
                    contacts.insert(c.id.as_str());
                }
                for c in &d.companies {
                    companies.insert(c.id.as_str());
                }
                for (key, _) in &d.notes {
                    let channel = d
                        .extra
                        .as_ref()
                        .and_then(|e| e.note_meta.get(key))
                        .and_then(amo::RemoteNote::communication);
                    if matches!(channel, Some(("call", _))) {
                        calls += 1;
                    } else {
                        notes += 1;
                    }
                }
                tasks += d.extra.as_ref().map_or(0, |x| x.tasks.len());
            }
        }
        let loose = json!("loose");
        if let Some(rows) = &model.loose {
            contacts.extend(rows.contacts.iter().map(|c| c.id.as_str()));
            companies.extend(rows.companies.iter().map(|c| c.id.as_str()));
        }
        // Existing deals can gain customer notes or attachments on a later pass.
        // Include only mapped cards, without recreating a previously deleted client.
        if !found.is_empty() && (!model.activity.is_empty() || !model.files.is_empty()) {
            let skipped = || {
                selected(model, cfg)
                    .flat_map(|(_, p)| &p.deals)
                    .filter(|d| found.contains_key(&d.id))
            };
            let ids: BTreeSet<_> = skipped()
                .flat_map(|d| d.contacts())
                .map(|c| c.id.as_str())
                .collect();
            let known = self.mapped(Kind::Contact, ids.clone()).await?;
            contacts.extend(ids.into_iter().filter(|id| known.contains_key(*id)));
            let ids: BTreeSet<_> = skipped()
                .flat_map(|d| &d.companies)
                .map(|c| c.id.as_str())
                .collect();
            let known = self.mapped(Kind::Company, ids.clone()).await?;
            companies.extend(ids.into_iter().filter(|id| known.contains_key(*id)));
        }
        let mut pending = Vec::new();
        if !model.activity.is_empty() {
            let existing: BTreeSet<String> = query_scalar::<_, String>(
                "SELECT src_id FROM migration_map WHERE kind IN ('note','task') AND src_id=ANY($1)",
            )
            .bind(model.activity.keys().collect::<Vec<_>>())
            .fetch_all(&mut *self.tx)
            .await?
            .into_iter()
            .collect();
            for (key, row) in &model.activity {
                let targets = if row.company { &companies } else { &contacts };
                if existing.contains(key) || !targets.contains(row.target.as_str()) {
                    continue;
                }
                pending.push(key);
                match row.event {
                    amo::CardEvent::Task(_) => tasks += 1,
                    amo::CardEvent::Note { .. } => notes += 1,
                }
            }
        }
        let attachments = media::pending(self, model, &contacts, &companies, &deals).await?;
        let file_bytes: usize = attachments.iter().map(|key| model.files[key].bytes).sum();
        let n = contacts.len();
        let m = companies.len();
        let mut people = self.mapped(Kind::Contact, contacts).await?;
        let mut firms = self.mapped(Kind::Company, companies).await?;
        let mut merges = Vec::new();
        let mut candidates = BTreeMap::new();
        for (pipeline, c) in selected(model, cfg)
            .flat_map(|(p, pipe)| {
                pipe.deals
                    .iter()
                    .filter(|d| !found.contains_key(&d.id))
                    .flat_map(|d| &d.companies)
                    .map(move |c| (&p["id"], c))
            })
            .chain(
                model
                    .loose
                    .iter()
                    .flat_map(|rows| &rows.companies)
                    .map(|c| (&loose, c)),
            )
        {
            candidates
                .entry(c.id.as_str())
                .or_insert_with(|| Candidate {
                    pipeline,
                    name: &c.name,
                    keys: keys("company", &c.phones, &c.emails, &c.website),
                    office: None,
                });
        }
        self.match_csv(Kind::Company, candidates, &mut firms, &mut merges)
            .await?;
        let mut candidates = BTreeMap::new();
        for (pipeline, c) in selected(model, cfg)
            .flat_map(|(p, pipe)| {
                pipe.deals
                    .iter()
                    .filter(|d| !found.contains_key(&d.id))
                    .flat_map(|d| d.contacts())
                    .map(move |c| (&p["id"], c))
            })
            .chain(
                model
                    .loose
                    .iter()
                    .flat_map(|rows| &rows.contacts)
                    .map(|c| (&loose, c)),
            )
        {
            candidates
                .entry(c.id.as_str())
                .or_insert_with(|| Candidate {
                    pipeline,
                    name: &c.name,
                    keys: keys("contact", &c.phones, &c.emails, ""),
                    office: c.company.as_ref().and_then(|k| firms.get(k)).copied(),
                });
        }
        self.match_csv(Kind::Contact, candidates, &mut people, &mut merges)
            .await?;
        let mut counts = json!({"deals":deals.len()-found.len(),"contacts":n-people.len(),"companies":m-firms.len(),"notes":notes,"files":attachments.len(),"fileBytes":file_bytes,"tasks":tasks});
        let digest = auth::hash(&serde_json::to_string(&(&found, &people, &firms))?);
        if calls > 0 {
            counts["calls"] = json!(calls);
        }
        let mut plan = json!({"counts":counts,"digest":digest,"targets":targets,"skipped":found.len(),"merges":merges,"nameConflicts":conflicts,"unmappedUsers":[],"diskNeeded":0,"diskFree":0});
        if !attachments.is_empty() {
            plan["attachments"] = json!(attachments);
        }
        if !pending.is_empty() {
            plan["activity"] = json!(pending);
        }
        Ok(plan)
    }
    async fn link_source(&mut self, job: i64, kind: &str, key: &str, id: i64) -> Result<()> {
        query("INSERT INTO migration_map(kind,src_id,crm_id,job_id) VALUES($1,$2,$3,$4)
         ON CONFLICT(kind,src_id) DO UPDATE SET crm_id=excluded.crm_id,job_id=excluded.job_id,merged=0,reason=NULL")
        .bind(kind).bind(key).bind(id).bind(job).execute(&mut *self.tx).await?;
        Ok(())
    }
    async fn csv_stages(&mut self, pipe: &amo::PipelineRows, id: i64) -> Result<Directory> {
        let existing: Vec<(i64, String, String)> =
            query_as("SELECT id,name,kind FROM stages WHERE pipeline_id=$1 ORDER BY sort_order,id")
                .bind(id)
                .fetch_all(&mut *self.tx)
                .await?;
        let mut result = Directory::new();
        for stage in amo::stages(pipe) {
            let key = stage["id"].as_str().ok_or(BAD)?;
            let kind = stage["kind"].as_str().ok_or(BAD)?;
            let sid = if let Some((id, _, _)) = existing
                .iter()
                .find(|(_, name, k)| k == kind && (kind != "active" || lower(name) == key))
            {
                *id
            } else {
                query_scalar("INSERT INTO stages(pipeline_id,name,kind,color,sort_order) VALUES($1,$2,$3,$4,$5) RETURNING id")
                .bind(id).bind(stage["name"].as_str()).bind(kind).bind(stage["color"].as_str()).bind(stage["sort"].as_i64()).fetch_one(&mut *self.tx).await?
            };
            if kind == "active" {
                result.entry(String::new()).or_insert(sid);
            }
            result.insert(key.to_owned(), sid);
        }
        Ok(result)
    }
    async fn import_task(
        &mut self,
        cards: &Cards<'_>,
        kind: Kind,
        target: i64,
        key: &str,
        t: &amo::RemoteTask,
    ) -> Result<()> {
        let all_day = t.due.is_some_and(|ts| (ts + 10800) % 86400 == 86399);
        let tid:i64=query_scalar("INSERT INTO tasks(title,deal_id,owner_id,created_by,due_at,created_at,completed_at,completion_result,contact_id,company_id,task_type,duration_minutes,all_day)
            VALUES($1,$2,$3,$4,to_char(to_timestamp($5::bigint) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),
            to_char(coalesce(to_timestamp($6::bigint),now()) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),
            to_char(to_timestamp($7::bigint) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),$8,$9,$10,$11,$12,$13) RETURNING id")
            .bind(if t.text.is_empty(){"Задача"}else{&t.text}).bind((kind==Kind::Deal).then_some(target))
            .bind(owner(cards.cfg,&t.owner,cards.me)).bind(owner(cards.cfg,&t.by,cards.me))
            .bind(t.due).bind(t.created).bind(t.completed).bind(&t.result)
            .bind((kind==Kind::Contact).then_some(target)).bind((kind==Kind::Company).then_some(target))
            .bind(if t.task_type.is_empty(){"Связаться"}else{&t.task_type})
            .bind(if all_day{0}else{t.minutes}).bind(i64::from(all_day)).fetch_one(&mut *self.tx).await?;
        self.link_source(cards.job, "task", key, tid).await
    }
    async fn import_cards<'a>(
        &mut self,
        cards: &mut Cards<'_>,
        fields: &mut ImportedFields,
        firms: &[amo::CompanyCard],
        people: impl Iterator<Item = &'a amo::ContactCard>,
    ) -> Result<Vec<i64>> {
        let (me, job, cfg) = (cards.me, cards.job, cards.cfg);
        let companies = &mut cards.companies;
        let contacts = &mut cards.contacts;
        for c in firms {
            if companies.contains_key(&c.id) {
                continue;
            }
            let mut data = card(&c.name, &c.phones, &c.emails, owner(cfg, &c.owner, me));
            if let Some(phone) = data.as_object_mut().ok_or(BAD)?.remove("work_phone") {
                data["notes"] = json!(
                    format!(
                        "{} {}",
                        phone.as_str().unwrap_or_default(),
                        data["notes"].as_str().unwrap_or_default()
                    )
                    .trim()
                )
            }
            if let Some(f) = fields.remove(&("company".into(), c.id.clone())) {
                data["fields"] = f;
            }
            data["website"] = json!(c.website);
            data["address"] = json!(c.address);
            let id = self.save(Kind::Company, None, &data).await?;
            self.link_source(job, "company", &c.id, id).await?;
            companies.insert(c.id.clone(), id);
        }
        let company = |c: &Option<String>| c.as_ref().and_then(|key| companies.get(key)).copied();
        let mut linked = Vec::new();
        for c in people {
            let id = if let Some(id) = contacts.get(&c.id) {
                *id
            } else {
                let mut data = card(&c.name, &c.phones, &c.emails, owner(cfg, &c.owner, me));
                if let Some(f) = fields.remove(&("contact".into(), c.id.clone())) {
                    data["fields"] = f;
                }
                data["position"] = json!(c.position);
                data["company_id"] = json!(company(&c.company));
                let id = self.save(Kind::Contact, None, &data).await?;
                self.link_source(job, "contact", &c.id, id).await?;
                contacts.insert(c.id.clone(), id);
                id
            };
            linked.push(id);
        }

        Ok(linked)
    }
    pub(super) async fn csv_apply(
        &mut self,
        job: i64,
        me: i64,
        model: &amo::Model,
        cfg: &Value,
        plan: &Value,
        saved: &media::Saved,
    ) -> Result<Value> {
        query("SET LOCAL crm67.importing='yes'")
            .execute(&mut *self.tx)
            .await?;
        let rows = || selected(model, cfg).flat_map(|(_, p)| p.deals.iter());
        let mut known = self
            .mapped(Kind::Deal, rows().map(|d| d.id.as_str()).collect())
            .await?;
        let mut contacts = self
            .mapped(
                Kind::Contact,
                rows()
                    .flat_map(|d| d.contacts().map(|c| c.id.as_str()))
                    .chain(
                        model
                            .loose
                            .iter()
                            .flat_map(|r| &r.contacts)
                            .map(|c| c.id.as_str()),
                    )
                    .collect(),
            )
            .await?;
        let mut companies = self
            .mapped(
                Kind::Company,
                rows()
                    .flat_map(|d| d.companies.iter().map(|c| c.id.as_str()))
                    .chain(
                        model
                            .loose
                            .iter()
                            .flat_map(|r| &r.companies)
                            .map(|c| c.id.as_str()),
                    )
                    .chain(
                        model
                            .loose
                            .iter()
                            .flat_map(|r| &r.contacts)
                            .filter_map(|c| c.company.as_deref()),
                    )
                    .collect(),
            )
            .await?;
        let merges = plan["merges"].as_array().ok_or(BAD)?;
        for item in merges {
            let kind = item["kind"].as_str().ok_or(BAD)?;
            let id = item["crmId"].as_i64().ok_or(BAD)?;
            let src = item["srcIds"][0].as_str().ok_or(BAD)?;
            self.link_source(job, kind, src, id).await?;
            query("UPDATE migration_map SET merged=1,reason=$3 WHERE kind=$1 AND src_id=$2")
                .bind(kind)
                .bind(src)
                .bind(item["reason"].as_str())
                .execute(&mut *self.tx)
                .await?;
            let map = if kind == "contact" {
                &mut contacts
            } else {
                &mut companies
            };
            map.insert(src.to_owned(), id);
        }
        let mut cards = Cards {
            me,
            job,
            cfg,
            contacts,
            companies,
        };
        let mut progress = json!({});
        let mut entries = vec![];
        for (p, pipe) in selected(model, cfg) {
            let target = &plan["targets"][&pipe.key];
            let pipeline = if let Some(id) = target["id"].as_i64() {
                id
            } else {
                let id:i64=query_scalar("INSERT INTO pipelines(name,sort_order,archived_at) SELECT $1,coalesce(max(sort_order),0)+1,CASE WHEN $2 THEN now() END FROM pipelines RETURNING id")
                .bind(target["name"].as_str()).bind(p["archive"]==true).fetch_one(&mut *self.tx).await?;
                query("INSERT INTO crm67_csv_pipelines(source_key,pipeline_id) VALUES($1,$2)")
                    .bind(&pipe.key)
                    .bind(id)
                    .execute(&mut *self.tx)
                    .await?;
                id
            };
            let mut fields = self.import_fields(job, &pipe.fields).await?;
            let stages = self.csv_stages(pipe, pipeline).await?;
            let mut skipped = 0;
            for d in &pipe.deals {
                if known.contains_key(&d.id) {
                    skipped += 1;
                    continue;
                }
                let linked = self
                    .import_cards(&mut cards, &mut fields, &d.companies, d.contacts())
                    .await?;
                let company = |c: &Option<String>| {
                    c.as_ref().and_then(|key| cards.companies.get(key)).copied()
                };
                let stage = stages.get(d.stage.as_deref().unwrap_or("")).ok_or(BAD)?;
                let id:i64=query_scalar("INSERT INTO deals(name,price,owner_id,stage_id,contact_id,company_id,tags,created_at,updated_at,description,source)
                    VALUES ($1,$2,$3,$4,$5,$6,$7,coalesce(to_timestamp($8::bigint),now()),coalesce(to_timestamp($9::bigint),now()),$10,$11) RETURNING id")
                    .bind(&d.name).bind(d.price).bind(owner(cfg,&d.owner,me)).bind(stage).bind(linked.first().copied()).bind(company(&d.company)).bind(d.tags.join(", ")).bind(d.created).bind(d.updated).bind(d.extra.as_ref().map_or("",|x|x.description.as_str())).bind(d.extra.as_ref().map_or("",|x|x.source.as_str())).fetch_one(&mut *self.tx).await?;
                if linked.len() > 1 {
                    query("INSERT INTO deal_contacts(deal_id,contact_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT DO NOTHING")
                        .bind(id).bind(&linked[1..]).execute(&mut *self.tx).await?;
                }
                self.link_source(job, "deal", &d.id, id).await?;
                known.insert(d.id.clone(), id);
                if let Some(extra) = &d.extra {
                    self.fields(Kind::Deal, id, fields.get(&("deal".into(), d.id.clone())))
                        .await?;
                    if !extra.history.is_empty() {
                        let mut changes = Vec::new();
                        for step in &extra.history {
                            let stage = stages.get(&step.stage).ok_or(BAD)?;
                            let author = step.by.as_ref().map(|_| owner(cfg, &step.by, me));
                            changes.push(json!({"stage":stage,"author":author,"at":step.at}));
                        }
                        query("DELETE FROM deal_stage_history WHERE deal_id=$1")
                            .bind(id)
                            .execute(&mut *self.tx)
                            .await?;
                        query("WITH transitions AS (
                          SELECT pos,(v->>'stage')::bigint stage,lag((v->>'stage')::bigint) OVER(ORDER BY pos) prev,
                           (v->>'author')::bigint author,to_timestamp((v->>'at')::bigint) stamp
                          FROM jsonb_array_elements($2::text::jsonb) WITH ORDINALITY AS rows(v,pos))
                          INSERT INTO deal_stage_history(deal_id,from_pipeline_id,from_stage_id,from_stage_name,to_pipeline_id,to_stage_id,to_stage_name,user_id,created_at)
                          SELECT $1,f.pipeline_id,f.id,f.name,t.pipeline_id,t.id,t.name,author,coalesce(stamp,now())
                          FROM transitions tr JOIN stages t ON t.id=tr.stage LEFT JOIN stages f ON f.id=tr.prev ORDER BY tr.pos")
                          .bind(id).bind(serde_json::to_string(&changes)?).execute(&mut *self.tx).await?;
                    }
                    for t in &extra.tasks {
                        self.import_task(&cards, Kind::Deal, id, &t.id, t).await?;
                    }
                }
                for (key, note) in &d.notes {
                    let meta = d.extra.as_ref().and_then(|e| e.note_meta.get(key));
                    let author = meta.map_or(me, |m| owner(cfg, &m.by, me));
                    let at = meta.and_then(|m| m.at);
                    let nid: i64 = if let Some(m) = meta
                        && let Some((kind, dir)) = m.communication()
                    {
                        // Historical messages must not trigger unread badges or delivery.
                        query_scalar("INSERT INTO deal_communications(deal_id,user_id,body,kind,direction,subject,duration_sec,created_at,seen_at)
                        SELECT $1,$2,$3,$4,$5,$6,$7,stamp,stamp FROM
                        (SELECT to_char(coalesce(to_timestamp($8::bigint),now()) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS') stamp) t RETURNING id")
                        .bind(id).bind(author).bind(note).bind(kind).bind(dir).bind(&m.subject)
                        .bind(if kind=="call"{m.duration}else{None}).bind(at).fetch_one(&mut *self.tx).await?
                    } else {
                        query_scalar("INSERT INTO notes(deal_id,user_id,body,created_at) VALUES($1,$2,$3,coalesce(to_timestamp($4::bigint),now())) RETURNING id")
                        .bind(id).bind(author).bind(note).bind(at).fetch_one(&mut *self.tx).await?
                    };
                    self.link_source(job, "note", key, nid).await?;
                }
                query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                    .bind(id)
                    .bind(me)
                    .bind(if pipe.key.contains(".bitrix24.") {
                        "Перенос из Битрикс24"
                    } else {
                        "Перенос из ОМА"
                    })
                    .execute(&mut *self.tx)
                    .await?;
            }
            let count:i64=query_scalar("SELECT count(*) FROM migration_map m JOIN deals d ON d.id=m.crm_id JOIN stages s ON s.id=d.stage_id WHERE m.job_id=$1 AND m.kind='deal' AND s.pipeline_id=$2").bind(job).bind(pipeline).fetch_one(&mut *self.tx).await?;
            if count + skipped != pipe.deals.len() as i64 {
                return Err(STALE.into());
            }
            let matched = merges
                .iter()
                .filter(|v| v["pipeline"] == p["id"])
                .collect::<Vec<_>>();
            // Only owners of deals added by this job. Replaying a skipped deal
            // must not undo a later manual revocation.
            let added:Vec<i64>=query_scalar("INSERT INTO user_pipelines(user_id,pipeline_id)
                SELECT DISTINCT u.id,$2 FROM migration_map m
                JOIN deals d ON d.id=m.crm_id JOIN stages s ON s.id=d.stage_id
                JOIN users u ON u.id=d.owner_id JOIN roles r ON r.id=u.role_id
                WHERE m.job_id=$1 AND m.kind='deal' AND s.pipeline_id=$2
                AND r.pipeline_scope='assigned' AND r.kind<>'guest'
                AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now()))
                ORDER BY u.id ON CONFLICT DO NOTHING RETURNING user_id")
                .bind(job).bind(pipeline).fetch_all(&mut *self.tx).await?;
            let mut opened = vec![];
            for user in added {
                let source = if pipe.key.contains(".bitrix24.") {
                    "Битрикс24"
                } else {
                    "ОМА"
                };
                query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event)
                    SELECT 'user',u.id,u.name,$1,u.name || ': воронки: + ' || p.name || ' (перенос из ' || $4::text || ')'
                    FROM users u CROSS JOIN pipelines p WHERE u.id=$2 AND p.id=$3")
                    .bind(me).bind(user).bind(pipeline).bind(source).execute(&mut *self.tx).await?;
                opened.push(json!({"userId":user,"pipelineId":pipeline}));
            }
            let item = json!({"opened":opened,"merges":matched,"name":pipe.name,"state":"done","pipelineId":pipeline,"crmName":target["name"],"dealsReused":skipped,
                "verify":{"rows":[{"what":"Сделки","amo":pipe.deals.len(),"crm":count,"skipped":skipped,"ok":true}]}});
            progress[p["id"].to_string()] = item.clone();
            entries.push(item);
        }
        let mut loose = Value::Null;
        if let Some(rows) = &model.loose {
            let mut fields = self.import_fields(job, &rows.fields).await?;
            self.import_cards(
                &mut cards,
                &mut fields,
                &rows.companies,
                rows.contacts.iter(),
            )
            .await?;
            let matched = merges
                .iter()
                .filter(|v| v["pipeline"] == "loose")
                .collect::<Vec<_>>();
            let people = rows
                .contacts
                .iter()
                .filter(|c| cards.contacts.contains_key(&c.id))
                .count();
            let firms = rows
                .companies
                .iter()
                .filter(|c| cards.companies.contains_key(&c.id))
                .count();
            if people != rows.contacts.len() || firms != rows.companies.len() {
                return Err(STALE.into());
            }
            loose = json!({"state":"done","merges":matched,"verify":{"rows":[
                {"what":"Контакты","amo":rows.contacts.len(),"crm":people,"skipped":0,"ok":true},
                {"what":"Компании","amo":rows.companies.len(),"crm":firms,"skipped":0,"ok":true}
            ]}});
        }
        for key in plan["activity"].as_array().into_iter().flatten() {
            let key = key.as_str().ok_or(BAD)?;
            let row = model.activity.get(key).ok_or(STALE)?;
            let (kind, map) = if row.company {
                (Kind::Company, &cards.companies)
            } else {
                (Kind::Contact, &cards.contacts)
            };
            let target = *map.get(&row.target).ok_or(STALE)?;
            match &row.event {
                amo::CardEvent::Task(t) => self.import_task(&cards, kind, target, key, t).await?,
                amo::CardEvent::Note { body, by, created } => {
                    let nid: i64 = query_scalar(
                        "INSERT INTO entity_notes(entity_type,entity_id,user_id,body,created_at)
                        VALUES($1,$2,$3,$4,coalesce(to_timestamp($5::bigint),now())) RETURNING id",
                    )
                    .bind(kind.names().1)
                    .bind(target)
                    .bind(owner(cfg, by, me))
                    .bind(body)
                    .bind(created)
                    .fetch_one(&mut *self.tx)
                    .await?;
                    self.link_source(job, "note", key, nid).await?;
                }
            }
        }
        for (key, stored) in &saved.names {
            let f = model.files.get(key).ok_or(STALE)?;
            let map = match f.kind.as_str() {
                "deal" => &known,
                "company" => &cards.companies,
                "contact" => &cards.contacts,
                _ => return Err(BAD.into()),
            };
            let target = map.get(&f.target).ok_or(STALE)?;
            let id:i64=query_scalar("INSERT INTO attachments(entity_type,entity_id,user_id,filename,mime_type,byte_size,stored_name,created_at)
                VALUES($1,$2,$3,$4,$5,$6,$7,coalesce(to_timestamp($8::bigint),now())) RETURNING id")
                .bind(&f.kind).bind(target).bind(owner(cfg,&f.author,me)).bind(&f.name).bind(&f.mime).bind(f.bytes as i64).bind(stored).bind(f.created)
                .fetch_one(&mut *self.tx).await?;
            self.link_source(job, "note", key, id).await?;
        }
        let mut totals = plan["counts"].clone();
        totals["merged"] = json!(merges.len());
        totals["failed"] = json!(0);
        totals["skipped"] = plan["skipped"].clone();
        totals["dealsReused"] = plan["skipped"].clone();
        Ok(json!({"ok":true,"totals":totals,"pipelines":entries,"progress":progress,"loose":loose}))
    }
}
