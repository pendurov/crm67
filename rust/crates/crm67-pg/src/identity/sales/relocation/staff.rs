// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use crm_core::{access::Role, import_input::sheet::cut};

const INVALID: &str = "Проверьте почту и роль новых сотрудников";
pub(super) struct NewStaff {
    source: String,
    name: String,
    email: String,
    role: i64,
    role_name: String,
    revision: i64,
}

impl Accounts {
    // Do expensive password hashing outside the write transaction. Each password
    // is independently random and discarded. No invitation or password is sent.
    pub(super) async fn staff_passwords(
        &self,
        h: &HeaderMap,
        path: &str,
    ) -> Result<(Option<i64>, Vec<String>)> {
        if path != "/api/migration/start" {
            return Ok((None, vec![]));
        }
        let Some(view) = self.remote_job(h, &Method::POST, path).await? else {
            return Ok((None, vec![]));
        };
        if view["status"] != "planned" {
            return Err(CONFLICT.into());
        }
        let n = view["settings"]["users"]
            .as_object()
            .ok_or(BAD)?
            .values()
            .filter(|v| v["mode"] == "create")
            .count();
        let mut hashes = Vec::with_capacity(n);
        for _ in 0..n {
            let _slot = self.passwords.acquire().await?;
            hashes.push(
                tokio::task::spawn_blocking(|| auth::encode_password(&auth::session_token()?))
                    .await??,
            );
        }
        Ok((view["id"].as_i64(), hashes))
    }
}
impl Request {
    pub(super) async fn new_staff(&mut self, cfg: &Value, ov: &Value) -> Result<Vec<NewStaff>> {
        let users = cfg["users"].as_object().ok_or(BAD)?;
        if !users.values().any(|v| v["mode"] == "create") {
            return Ok(Vec::new());
        }
        if ov["direct"] != true {
            return Err(BAD.into());
        }
        let mut roles = BTreeMap::new();
        let mut manager = None;
        let mut member = None;
        for row in query("SELECT id,name,builtin,rights_json::text rights,deal_scope,pipeline_scope,updated_at FROM roles WHERE kind='staff' ORDER BY id FOR SHARE").fetch_all(&mut *self.tx).await?{
            let id:i64=row.try_get("id")?;
            let role=Role::from_row(id,"staff",row.try_get("rights")?,row.try_get("deal_scope")?,row.try_get("pipeline_scope")?);
            let name:String=row.try_get("name")?;
            if row.try_get::<Option<&str>,_>("builtin")?==Some("manager"){manager=Some(id);}
            if name=="Сотрудник"{member=Some(id);}
            if role.assignable(){roles.insert(id,(name,row.try_get::<i64,_>("updated_at")?));}
        }
        let mut emails = BTreeSet::new();
        let mut add = vec![];
        for person in ov["users"].as_array().ok_or(BAD)? {
            let key = person["id"].as_str().ok_or(BAD)?;
            let choice = &cfg["users"][key];
            if choice["mode"] != "create" {
                continue;
            }
            let email = person["email"]
                .as_str()
                .ok_or(INVALID)?
                .trim()
                .to_lowercase();
            if !email.contains('@')
                || email.encode_utf16().count() > 254
                || !emails.insert(email.clone())
            {
                return Err(INVALID.into());
            }
            let role = if choice["roleId"].is_null() {
                manager.or(member)
            } else {
                choice["roleId"].as_i64()
            }
            .ok_or(INVALID)?;
            let (role_name, revision) = roles.get(&role).ok_or(INVALID)?;
            let name = person["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(&email);
            add.push(NewStaff {
                source: key.into(),
                name: cut(name, 120),
                email,
                role,
                role_name: role_name.clone(),
                revision: *revision,
            });
        }
        if query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM users WHERE lower(email)=ANY($1))")
            .bind(emails.into_iter().collect::<Vec<_>>())
            .fetch_one(&mut *self.tx)
            .await?
        {
            return Err("Email уже используется".into());
        }
        Ok(add)
    }
    pub(super) async fn insert_staff(
        &mut self,
        actor: i64,
        cfg: &mut Value,
        staff: Vec<NewStaff>,
        hashes: Vec<String>,
    ) -> Result<()> {
        if staff.len() != hashes.len() {
            return Err(STALE.into());
        }
        for (u, hash) in staff.into_iter().zip(hashes) {
            let id:i64=query_scalar("INSERT INTO users(name,email,password_hash,role_id) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING RETURNING id")
                .bind(&u.name).bind(&u.email).bind(hash).bind(u.role).fetch_optional(&mut *self.tx).await?.ok_or("Email уже используется")?;
            let source = if u.source.contains(":user:") {
                "Битрикс24"
            } else {
                "ОМА"
            };
            let event = format!(
                "{}: добавлен в CRM с ролью «{}» при переезде из {source}",
                u.name, u.role_name
            );
            query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) VALUES('user',$1,$2,$3,$4)")
                .bind(id).bind(u.name).bind(actor).bind(event).execute(&mut *self.tx).await?;
            cfg["users"][&u.source] = json!({"mode":"user","userId":id});
        }
        Ok(())
    }
}

pub(super) fn include(plan: &mut Value, staff: &[NewStaff]) -> Result<()> {
    if !staff.is_empty() {
        let inputs = staff
            .iter()
            .map(|u| (&u.source, &u.email, u.role, u.revision))
            .collect::<Vec<_>>();
        plan["staffDigest"] = json!(auth::hash(&serde_json::to_string(&inputs)?));
        plan["counts"]["users"] = json!(staff.len());
    }
    Ok(())
}
