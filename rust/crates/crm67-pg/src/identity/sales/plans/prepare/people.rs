// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
#[derive(Default)]
pub(super) struct Directory {
    known: HashMap<String, i64>,
    next: i64,
}
impl Request {
    pub(super) async fn plan_field(
        &mut self,
        kind: &str,
        name: &str,
        v: &str,
    ) -> Result<(String, String)> {
        if !can(self.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS) {
            return Err("Нет прав".into());
        }
        let fields:Vec<(i64,String,String)>=query_as("SELECT id,field_type,options_json::text FROM custom_fields WHERE entity_type=$1 AND crm67_lower(name)=crm67_lower($2) AND api_only=0 LIMIT 2").bind(kind).bind(name).fetch_all(&mut *self.tx).await?;
        let [(id, ty, opts)] = fields.as_slice() else {
            return Err("Проверьте название своего поля".into());
        };
        let value = sheet::normalize(v, ty, name);
        if let Some(e) =
            crm_core::sales_values::validate(&json!({"field_type":ty,"options_json":opts}), &value)
        {
            return Err(e.into());
        }
        Ok((id.to_string(), value))
    }
}
impl Sheet<'_> {
    async fn person_data(
        &self,
        r: &mut Request,
        row: &Row,
        kind: Kind,
        conf: &Value,
    ) -> Result<Value> {
        let mut data = json!({});
        for (key, col) in conf.as_object().into_iter().flatten() {
            if matches!(key.as_str(), "match_field" | "inn_field") {
                continue;
            }
            let v = self.cell(row, col)?;
            if v.is_empty() {
                continue;
            }
            if let Some(name) = key
                .strip_prefix("field:")
                .or_else(|| (key == "inn").then_some(conf["inn_field"].as_str().unwrap_or("ИНН")))
            {
                let (id, value) = r.plan_field(kind.names().1, name, &v).await?;
                data["fields"][id] = json!(value);
            } else if matches!(
                key.as_str(),
                "name" | "position" | "email" | "email2" | "email3" | "phone" | "work_phone"
            ) {
                data[key] = json!(match key.as_str() {
                    "phone" | "work_phone" => sheet::format_phone(&v),
                    "email" | "email2" | "email3" => sheet::clean_email(&v),
                    _ => v,
                })
            } else {
                return Err(BAD.into());
            }
        }
        Ok(data)
    }
    pub(super) async fn plan_people(
        &mut self,
        r: &mut Request,
        row: &Row,
        action: &mut Value,
    ) -> Result<()> {
        for kind in [Kind::Company, Kind::Contact] {
            let (table, key) = kind.names();
            let conf = &self.cfg[key];
            if conf.is_null() {
                continue;
            }
            let u = r.user().ok_or("Нет прав")?;
            if !can(u, SEE_CONTACT_DETAILS) || !can(u, SECTION_BASE) || !can(u, CONTACTS_IMPORT) {
                return Err("Нет прав".into());
            }
            let mut data = self.person_data(r, row, kind, conf).await?;
            let name = text(&data["name"]).to_string();
            if name.is_empty() && data == json!({}) {
                continue;
            }
            let company = action["company"]["id"].as_i64();
            let keys = crm_core::sales_values::dup_keys(
                key,
                text(&data["phone"]),
                text(&data["work_phone"]),
                text(&data["email"]),
                "",
            );
            let mut identity = keys
                .first()
                .cloned()
                .unwrap_or_else(|| format!("{}:{}", company.unwrap_or(0), sheet::lower(&name)));
            let mut criterion = None;
            if let Some(field) = conf["match_field"].as_str().or_else(|| {
                (kind == Kind::Company && !conf["inn"].is_null())
                    .then_some(conf["inn_field"].as_str().unwrap_or("ИНН"))
            }) {
                let fid:Option<i64>=query_scalar("SELECT id FROM custom_fields WHERE entity_type=$1 AND api_only=0 AND crm67_lower(name)=crm67_lower($2) ORDER BY id LIMIT 1").bind(key).bind(field).fetch_optional(&mut *r.tx).await?;
                if let Some(fid) = fid
                    && let Some(v) = data["fields"][fid.to_string()].as_str()
                {
                    identity = format!("field:{fid}:{}", sheet::match_key(v));
                    criterion = Some((fid, v.to_string()));
                }
            }
            let identity = format!("{key}:{identity}");
            if let Some(id) = self.people.known.get(&identity) {
                action[key] = json!({"id":id});
                continue;
            }
            let hits: Vec<i64> = if let Some((fid, value)) = criterion {
                query_scalar(&format!("SELECT t.id FROM {table} t JOIN custom_field_values f ON f.entity_id=t.id AND field_id=$1 WHERE t.deleted_at IS NULL AND crm67_lower(f.value)=crm67_lower($2) LIMIT 2")).bind(fid).bind(value).fetch_all(&mut *r.tx).await?
            } else if !keys.is_empty() {
                query_scalar(&format!("SELECT DISTINCT t.id FROM {table} t JOIN entity_keys e ON e.entity_id=t.id AND e.kind=$1 WHERE t.deleted_at IS NULL AND e.key=ANY($2) LIMIT 2")).bind(key).bind(keys).fetch_all(&mut *r.tx).await?
            } else if kind == Kind::Contact {
                query_scalar("SELECT id FROM contacts WHERE deleted_at IS NULL AND company_id IS NOT DISTINCT FROM $1 AND crm67_lower(name)=crm67_lower($2) LIMIT 2").bind(company).bind(&name).fetch_all(&mut *r.tx).await?
            } else {
                query_scalar("SELECT id FROM companies WHERE deleted_at IS NULL AND crm67_lower(name)=crm67_lower($1) LIMIT 2").bind(&name).fetch_all(&mut *r.tx).await?
            };
            let id = match hits.as_slice() {
                [n] => {
                    r.require_visible(kind, *n).await?;
                    action[key] = json!({"id":n});
                    *n
                }
                [] => {
                    if name.is_empty() {
                        return Err("Укажите имя контакта или компании".into());
                    }
                    self.people.next -= 1;
                    data["owner_id"] = json!(self.owner);
                    action[key] = json!({"id":self.people.next,"create":data});
                    self.people.next
                }
                _ => return Err("Найдено несколько совпадений в базе".into()),
            };
            self.people.known.insert(identity, id);
        }
        Ok(())
    }
    pub(super) async fn fill_contact(
        &mut self,
        r: &mut Request,
        row: &Row,
        d: &Value,
        action: &mut Value,
    ) -> Result<()> {
        let u = r.user().ok_or("Нет прав")?;
        if !can(u, CONTACTS_EDIT) || !can(u, SEE_CONTACT_DETAILS) || !can(u, SECTION_BASE) {
            return Err("Нет прав".into());
        }
        let conf = &self.cfg["contact"];
        let mut data = self
            .person_data(r, row, Kind::Contact, &conf["fill"])
            .await?;
        if let Some(cid) = d["contact_id"].as_i64() {
            r.require_visible(Kind::Contact, cid).await?;
            let raw:String=query_scalar("SELECT (to_jsonb(c)||jsonb_build_object('fields',(SELECT jsonb_object_agg(field_id,value) FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id WHERE v.entity_id=c.id AND f.entity_type='contact' AND f.api_only=0)))::text FROM contacts c WHERE id=$1").bind(cid).fetch_one(&mut *r.tx).await?;
            let old: Value = serde_json::from_str(&raw)?;
            data.as_object_mut().ok_or(BAD)?.retain(|k, v| {
                if k == "fields" {
                    if let Some(map) = v.as_object_mut() {
                        map.retain(|key, _| text(&old["fields"][key]).is_empty());
                        !map.is_empty()
                    } else {
                        false
                    }
                } else {
                    text(&old[k]).is_empty()
                }
            });
            if data != json!({}) {
                action["contact"] = json!({"id":cid,"patch":data,"version":auth::hash(&raw)})
            }
        } else {
            let name = self.cell(row, &conf["create_name"])?;
            if !name.is_empty() {
                if !can(r.user().ok_or("Нет прав")?, CONTACTS_CREATE) {
                    return Err("Нет прав".into());
                }
                self.people.next -= 1;
                data["name"] = json!(name);
                data["owner_id"] = json!(self.owner);
                action["contact"] = json!({"id":self.people.next,"create":data})
            }
        }
        Ok(())
    }
}
