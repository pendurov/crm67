// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Check both current and requested assignments under the staff lock.
use super::*;
use crm_core::access::audit;
use crm_core::access::catalog::{Right, SETTINGS_ROLES, SETTINGS_USERS};

pub struct Staff<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub password: String,
    pub group_id: Option<i64>,
    pub role_id: i64,
    pub pipelines: &'a [i64],
}

#[derive(Default)]
pub struct StaffProfile<'a> {
    pub name: Option<&'a str>,
    pub email: Option<&'a str>,
    pub group_id: Option<Option<i64>>,
    pub access_until: Option<&'a serde_json::Value>,
    pub role_id: Option<i64>,
    pub pipelines: Option<&'a [i64]>,
}

impl StaffProfile<'_> {
    pub fn validate_fields(body: &serde_json::Value) -> Result<()> {
        if [
            "role",
            "deal_access",
            "task_access",
            "contact_access",
            "company_access",
            "permissions",
        ]
        .iter()
        .any(|key| body.get(*key).is_some())
        {
            return Err("Права задаёт роль".into());
        }
        Ok(())
    }
}

struct Edit {
    tx: Transaction<'static, Postgres>,
    actor: i64,
    authority: Role,
    group: Option<i64>,
    pipes: Option<Vec<i64>>,
}
impl Edit {
    fn assignment(&self, target: &Role, group: Option<i64>, pipes: &[i64]) -> Result<()> {
        if self.authority.owner() {
            return Ok(());
        }
        if target.owner()
            || target.deals > self.authority.deals
            || (target.all_pipelines && !self.authority.all_pipelines)
            || target
                .rights()
                .iter()
                .any(|r| !self.authority.rights().contains(r))
            || (self.authority.deals != Scope::All && group != self.group)
            || self
                .pipes
                .as_ref()
                .is_some_and(|mine| pipes.iter().any(|id| !mine.contains(id)))
        {
            return Err("Нет прав".into());
        }
        Ok(())
    }
    async fn manage(&mut self, id: i64) -> Result<()> {
        if self.authority.owner() {
            return Ok(());
        }
        if self.actor == id {
            return Err("Нет прав".into());
        }
        let (role,group,pipes):(i64,Option<i64>,Vec<i64>)=query_as("SELECT role_id,group_id,ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id) FROM users u WHERE id=$1").bind(id).fetch_optional(&mut *self.tx).await?.ok_or("Нет прав")?;
        let target = self.role(role).await?;
        self.assignment(&target, group, &pipes)
    }
    async fn change_role(&mut self, id: i64) -> Result<()> {
        if self.authority.owner() {
            return Ok(());
        }
        let old = self.role(id).await?;
        if self.authority.id == id {
            return Err("Нет прав".into());
        }
        self.assignment(&old, self.group, &[])?;
        let outside: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM users u WHERE role_id=$1 AND
            ((NOT $2 AND group_id IS DISTINCT FROM $3) OR ($4::bigint[] IS NOT NULL AND EXISTS(
              SELECT FROM user_pipelines WHERE user_id=u.id AND NOT pipeline_id=ANY($4)))))",
        )
        .bind(id)
        .bind(self.authority.deals == Scope::All)
        .bind(self.group)
        .bind(&self.pipes)
        .fetch_one(&mut *self.tx)
        .await?;
        if outside {
            return Err("Нет прав".into());
        }
        Ok(())
    }
    async fn staff_view(&mut self, id: i64) -> Result<serde_json::Value> {
        let row:String=query_scalar("SELECT jsonb_build_object('id',u.id,'name',name,'email',email,'group_id',group_id,'role_id',role_id,'disabled_at',disabled_at,'access_until',access_until,'pipeline_ids',ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id))::text FROM users u WHERE id=$1").bind(id).fetch_one(&mut *self.tx).await?;
        let mut v: serde_json::Value = serde_json::from_str(&row)?;
        if let Some(allowed) = &self.pipes
            && let Some(ids) = v["pipeline_ids"].as_array_mut()
        {
            let count = ids.len();
            ids.retain(|n| n.as_i64().is_some_and(|id| allowed.contains(&id)));
            if ids.len() != count {
                v["pipelines_hidden"] = true.into();
            }
        }
        Ok(v)
    }
    async fn finish(mut self, kind: &str, id: i64, name: &str, event: &str) -> Result<()> {
        query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) VALUES($1,$2,$3,$4,$5)")
            .bind(kind).bind(id).bind(name).bind(self.actor).bind(event).execute(&mut *self.tx).await?;
        self.tx.commit().await?;
        Ok(())
    }
    async fn role(&mut self, role: i64) -> Result<Role> {
        let row=query("SELECT kind,rights_json::text AS rights,deal_scope,pipeline_scope FROM roles WHERE id=$1 FOR SHARE")
            .bind(role).fetch_optional(&mut *self.tx).await?.ok_or("Запись не найдена")?;
        Ok(Role::from_row(
            role,
            row.try_get("kind")?,
            row.try_get("rights")?,
            row.try_get("deal_scope")?,
            row.try_get("pipeline_scope")?,
        ))
    }
    async fn assignment_role(&mut self, id: i64) -> Result<Role> {
        self.role(id).await.map_err(|e| {
            if e.to_string() == "Запись не найдена" {
                "Проверьте роль".into()
            } else {
                e
            }
        })
    }
    async fn protect_owner(&mut self, id: i64) -> Result<()> {
        let other:bool=query_scalar("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id
            WHERE r.kind='owner' AND u.id<>$1 AND u.disabled_at IS NULL
            AND (u.access_until IS NULL OR u.access_until>floor(extract(epoch FROM clock_timestamp()))))")
            .bind(id).fetch_one(&mut *self.tx).await?;
        if !other {
            return Err("Нужен хотя бы один действующий владелец".into());
        }
        Ok(())
    }
    async fn pipelines(&mut self, id: i64, pipes: &[i64]) -> Result<()> {
        if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM unnest($1::bigint[]) AS p(id) LEFT JOIN pipelines t USING(id) WHERE t.id IS NULL)").bind(pipes).fetch_one(&mut *self.tx).await?{return Err("Проверьте воронки".into())}
        query("DELETE FROM user_pipelines WHERE user_id=$1")
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        query("INSERT INTO user_pipelines(user_id,pipeline_id) SELECT DISTINCT $1,unnest($2::bigint[])")
            .bind(id).bind(pipes).execute(&mut *self.tx).await?;
        Ok(())
    }
}

impl Accounts {
    async fn administrator(&self, h: &HeaderMap, right: Right) -> Result<Edit> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нужен вход через браузер".into());
        }
        let hash = auth::session_digest(h).ok_or("Нужен вход в систему")?;
        let mut tx = self.pool.begin().await?;
        // Serialize owner changes before looking up the actor, including simultaneous demotions.
        query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let row=query("SELECT u.id,u.group_id,r.id AS rid,r.kind,r.rights_json::text AS rights,r.deal_scope,r.pipeline_scope,
              ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id) AS pipes
              FROM sessions s JOIN users u ON s.user_id=u.id JOIN roles r ON u.role_id=r.id
              WHERE s.token_hash=$1 AND s.expires_at>$2 AND u.disabled_at IS NULL
              AND (u.access_until IS NULL OR u.access_until>$3) FOR SHARE OF s,r")
            .bind(hash).bind(now()).bind(now()/1000).fetch_optional(&mut *tx).await?.ok_or("Нет прав")?;
        let authority = Role::from_row(
            row.try_get("rid")?,
            row.try_get("kind")?,
            row.try_get("rights")?,
            row.try_get("deal_scope")?,
            row.try_get("pipeline_scope")?,
        );
        if authority.guest() || !authority.rights().contains(&right) {
            return Err("Нет прав".into());
        }
        let pipes = if authority.all_pipelines {
            None
        } else {
            Some(row.try_get("pipes")?)
        };
        Ok(Edit {
            tx,
            actor: row.try_get("id")?,
            group: row.try_get("group_id")?,
            authority,
            pipes,
        })
    }

    pub async fn create_staff_role(
        &self,
        h: &HeaderMap,
        name: &str,
        rights: &[Right],
        deals: Scope,
        assigned: bool,
    ) -> Result<i64> {
        let row = self
            .save_role(h,None,&serde_json::json!({"name":name,"rights":rights,"deal_scope":deals,"pipeline_scope":if assigned{"assigned"}else{"all"}}))
            .await?;
        row["id"].as_i64().ok_or_else(|| "Нет номера роли".into())
    }

    pub async fn save_role(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let mut edit = self.administrator(h, SETTINGS_ROLES).await?;
        let mut before = None;
        let mut action = "создана".to_string();
        let mut data = if let Some(id) = id {
            edit.change_role(id).await?;
            let old = edit.role(id).await?;
            if old.owner() {
                return Err("Нет прав".into());
            }
            let raw:String=query_scalar("SELECT jsonb_build_object('name',name,'rights',rights_json,'kind',kind,'deal_scope',deal_scope,'pipeline_scope',pipeline_scope)::text FROM roles WHERE id=$1 FOR UPDATE").bind(id).fetch_one(&mut *edit.tx).await?;
            let current: serde_json::Value = serde_json::from_str(&raw)?;
            if body.get("kind").is_some_and(|k| k != &current["kind"]) {
                let builtin: bool =
                    query_scalar("SELECT builtin IS NOT NULL FROM roles WHERE id=$1")
                        .bind(id)
                        .fetch_one(&mut *edit.tx)
                        .await?;
                if builtin {
                    return Err("У встроенной роли вид не меняется".into());
                }
                let held:bool=query_scalar("SELECT EXISTS(SELECT FROM users WHERE role_id=$1) OR EXISTS(SELECT FROM invites WHERE role_id=$1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at>$2)").bind(id).bind(now()/1000).fetch_one(&mut *edit.tx).await?;
                if held {
                    return Err("Гостя нельзя перевести в сотрудники и обратно".into());
                }
            }
            before = Some((current["name"].as_str().unwrap_or_default().to_owned(), old));
            current
        } else if let Some(copy) = body.get("copy_of") {
            let from = copy.as_i64().ok_or("Роль для копии не найдена")?;
            let role = edit.role(from).await.map_err(|e| {
                if e.to_string() == "Запись не найдена" {
                    "Роль для копии не найдена".into()
                } else {
                    e
                }
            })?;
            let source: String = query_scalar("SELECT name FROM roles WHERE id=$1")
                .bind(from)
                .fetch_one(&mut *edit.tx)
                .await?;
            action = format!("скопирована из «{source}»");
            serde_json::json!({"name":format!("{source} (копия)"),"kind":if role.guest(){"guest"}else{"staff"},"deal_scope":role.deals,"pipeline_scope":if role.all_pipelines{"all"}else{"assigned"},"rights":role.rights()})
        } else {
            serde_json::json!({"kind":"staff","deal_scope":"own","pipeline_scope":"all","rights":[]})
        };
        for (key, value) in body.as_object().ok_or("Недопустимая роль")? {
            data[key] = value.clone();
        }
        let guest = match data["kind"].as_str() {
            Some("guest") => true,
            Some("staff") => false,
            _ => return Err("Недопустимая роль".into()),
        };
        let name = data["name"]
            .as_str()
            .unwrap_or_default()
            .trim_matches(crm_core::space);
        let rights = data["rights"]
            .as_array()
            .ok_or("Проверьте права")?
            .iter()
            .map(|s| {
                let code = s.as_str().ok_or("Проверьте права роли")?;
                Right::parse(code).map_err(|_| format!("Неизвестное право: {code}"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let deals = serde_json::from_value(data["deal_scope"].clone())
            .map_err(|_| "Проверьте видимость")?;
        let assigned = match data["pipeline_scope"].as_str() {
            Some("assigned") => true,
            Some("all") => false,
            _ => return Err("Проверьте воронки".into()),
        };
        let scope = match deals {
            Scope::Own => "own",
            Scope::Group => "group",
            Scope::All => "all",
        };
        let scope = if guest { "all" } else { scope };
        let pipes = if assigned || guest { "assigned" } else { "all" };
        let kind = if guest { "guest" } else { "staff" };
        let raw = serde_json::to_string(&rights)?;
        let role = Role::from_row(0, kind, &raw, scope, pipes);
        if name.is_empty() || name.encode_utf16().count() > 80 {
            return Err("Укажите название роли до 80 знаков".into());
        }
        if role.scope_conflict() || rights.iter().any(|r| !role.rights().contains(r)) {
            return Err("Недопустимая роль".into());
        }
        edit.assignment(&role, edit.group, &[])?;
        let codes = serde_json::to_string(role.rights())?;
        if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM roles WHERE crm67_lower(name)=crm67_lower($1) AND id IS DISTINCT FROM $2)",
        )
        .bind(name)
        .bind(id)
        .fetch_one(&mut *edit.tx)
        .await?
        {
            return Err("Роль с таким названием уже есть".into());
        }
        let (id, event) = if let Some(id) = id {
            query("UPDATE roles SET name=$1,kind=$7,rights_json=$2::jsonb,deal_scope=$3,pipeline_scope=$4,updated_at=$5 WHERE id=$6")
                .bind(name).bind(&codes).bind(scope).bind(pipes).bind(now()).bind(id).bind(kind).execute(&mut *edit.tx).await?;
            let (old_name, old) = before.ok_or("Запись не найдена")?;
            let change = audit::diff(&old_name, &old, name, &role);
            (
                id,
                if change.is_empty() {
                    String::new()
                } else {
                    format!("Роль «{old_name}»: {change}")
                },
            )
        } else {
            let id=query_scalar("INSERT INTO roles(name,kind,rights_json,deal_scope,pipeline_scope) VALUES($1,$5,$2::jsonb,$3,$4) RETURNING id")
                .bind(name).bind(&codes).bind(scope).bind(pipes).bind(kind).fetch_one(&mut *edit.tx).await?;
            let titles = if role.rights().is_empty() {
                "нет".to_string()
            } else {
                role.rights()
                    .iter()
                    .copied()
                    .map(audit::title)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            (
                id,
                format!(
                    "Роль «{name}» {action}; права: {titles}; видимость: {}; воронки: {}",
                    audit::deals(&role),
                    audit::pipes(&role)
                ),
            )
        };
        let row:String=query_scalar("SELECT jsonb_build_object('id',id,'kind',kind,'builtin',builtin,'name',name,'rights',rights_json,'deal_scope',deal_scope,'pipeline_scope',pipeline_scope,'users',(SELECT count(*) FROM users WHERE role_id=r.id AND disabled_at IS NULL))::text FROM roles r WHERE id=$1")
            .bind(id).fetch_one(&mut *edit.tx).await?;
        if event.is_empty() {
            edit.tx.commit().await?;
        } else {
            edit.finish("role", id, name, &event).await?;
        }
        Ok(serde_json::from_str(&row)?)
    }

    pub async fn remove_role(&self, h: &HeaderMap, id: i64, target: Option<i64>) -> Result<i64> {
        let mut edit = self.administrator(h, SETTINGS_ROLES).await?;
        edit.change_role(id).await?;
        let (name, builtin, kind): (String, Option<String>, String) =
            query_as("SELECT name,builtin,kind FROM roles WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *edit.tx)
                .await?
                .ok_or("Запись не найдена")?;
        if kind == "owner" {
            return Err("Нет прав".into());
        }
        if builtin.is_some() {
            return Err("Встроенную роль нельзя удалить".into());
        }
        if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM invites WHERE role_id=$1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at>$2)")
            .bind(id).bind(now()/1000).fetch_one(&mut *edit.tx).await?{
            return Err("Есть действующие приглашения".into())
        }
        let count: i64 = query_scalar("SELECT count(*) FROM users WHERE role_id=$1")
            .bind(id)
            .fetch_one(&mut *edit.tx)
            .await?;
        let mut event = format!("Роль «{name}» удалена");
        if let Some(to) = target {
            let dest = edit.assignment_role(to).await?;
            edit.assignment(&dest, edit.group, &[])?;
            if dest.guest() != (kind == "guest") {
                return Err("Гостя нельзя перевести в сотрудники и обратно".into());
            }
            if to == id || !dest.may_replace(&edit.role(id).await?) {
                return Err("Проверьте роль для перевода".into());
            }
            let destination: String = query_scalar("SELECT name FROM roles WHERE id=$1")
                .bind(to)
                .fetch_one(&mut *edit.tx)
                .await?;
            if count > 0 {
                event.push_str(&format!(
                    ", сотрудники переведены на «{destination}»: {count}"
                ));
            }
            query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) SELECT 'user',id,name,$1,$2 FROM users WHERE role_id=$3")
                .bind(edit.actor).bind(format!("роль «{name}» → «{destination}» (роль «{name}» удалена)")).bind(id).execute(&mut *edit.tx).await?;
            query("UPDATE users SET role_id=$1 WHERE role_id=$2")
                .bind(to)
                .bind(id)
                .execute(&mut *edit.tx)
                .await?;
        } else if count > 0 {
            return Err("У роли есть сотрудники".into());
        }
        query("DELETE FROM invites WHERE role_id=$1")
            .bind(id)
            .execute(&mut *edit.tx)
            .await?;
        query("DELETE FROM roles WHERE id=$1")
            .bind(id)
            .execute(&mut *edit.tx)
            .await?;
        edit.finish("role", id, &name, &event).await?;
        Ok(count)
    }

    pub async fn create_staff(&self, h: &HeaderMap, staff: Staff<'_>) -> Result<i64> {
        self.create_staff_view(h, staff).await?["id"]
            .as_i64()
            .ok_or_else(|| "Нет номера сотрудника".into())
    }
    pub async fn create_staff_view(
        &self,
        h: &HeaderMap,
        staff: Staff<'_>,
    ) -> Result<serde_json::Value> {
        let name = staff.name.trim_matches(crm_core::space);
        let email = staff.email.trim_matches(crm_core::space).to_lowercase();
        if !(1..=120).contains(&name.encode_utf16().count())
            || !email.contains('@')
            || email.encode_utf16().count() > 254
            || !(10..=1024).contains(&staff.password.encode_utf16().count())
        {
            return Err("Некорректные данные сотрудника".into());
        }
        // Avoid holding locks through scrypt. Reauthorize in the write transaction.
        self.administrator(h, SETTINGS_USERS)
            .await?
            .tx
            .rollback()
            .await?;
        let _slot = self.passwords.acquire().await?;
        let digest =
            tokio::task::spawn_blocking(move || auth::encode_password(&staff.password)).await??;
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        let role = edit.assignment_role(staff.role_id).await?;
        edit.assignment(&role, staff.group_id, staff.pipelines)?;
        if role.guest() {
            return Err("Гостя приглашают по ссылке".into());
        }
        if !role.assignable() {
            return Err("Нельзя назначить эту роль".into());
        }
        let id=query_scalar("INSERT INTO users(name,email,password_hash,group_id,role_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING RETURNING id")
            .bind(name).bind(email).bind(digest).bind(staff.group_id).bind(staff.role_id).fetch_optional(&mut *edit.tx).await?.ok_or("Email уже используется")?;
        edit.pipelines(id, staff.pipelines).await?;
        let role_name: String = query_scalar("SELECT name FROM roles WHERE id=$1")
            .bind(staff.role_id)
            .fetch_one(&mut *edit.tx)
            .await?;
        let mut event = format!("добавлен в CRM с ролью «{role_name}»");
        if let Some(group) = staff.group_id {
            let dept: String = query_scalar("SELECT name FROM user_groups WHERE id=$1")
                .bind(group)
                .fetch_one(&mut *edit.tx)
                .await?;
            event.push_str(&format!(", отдел «{dept}»"));
        }
        let result = edit.staff_view(id).await?;
        edit.finish("user", id, name, &event).await?;
        Ok(result)
    }

    pub async fn assign(&self, h: &HeaderMap, id: i64, role_id: i64, pipes: &[i64]) -> Result<()> {
        self.update_staff(
            h,
            id,
            StaffProfile {
                role_id: Some(role_id),
                pipelines: Some(pipes),
                ..Default::default()
            },
        )
        .await
        .map(|_| ())
    }

    pub async fn update_staff(
        &self,
        h: &HeaderMap,
        id: i64,
        profile: StaffProfile<'_>,
    ) -> Result<serde_json::Value> {
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        edit.manage(id).await?;
        let row=query("SELECT u.name,u.email,u.group_id,u.role_id,r.kind,
            ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id) AS pipes
            FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1")
            .bind(id).fetch_optional(&mut *edit.tx).await?.ok_or("Запись не найдена")?;
        let name: String = row.try_get("name")?;
        let kind: String = row.try_get("kind")?;
        let previous: i64 = row.try_get("role_id")?;
        let role_id = profile.role_id.unwrap_or(previous);
        if id == edit.actor && previous != role_id && !edit.authority.owner() {
            return Err("Нельзя менять собственную роль".into());
        }
        let current: Vec<i64> = row.try_get("pipes")?;
        let pipes = profile.pipelines.unwrap_or(&current);
        let group = profile.group_id.unwrap_or(row.try_get("group_id")?);
        let target = edit.assignment_role(role_id).await?;
        edit.assignment(&target, group, pipes)?;
        if let Some(g) = group
            && !query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM user_groups WHERE id=$1)")
                .bind(g)
                .fetch_one(&mut *edit.tx)
                .await?
        {
            return Err("Проверьте отдел".into());
        }
        if (kind == "guest") != target.guest() {
            return Err("Гостя нельзя перевести в сотрудники и обратно".into());
        }
        if target.guest() && pipes.is_empty() {
            return Err("Выберите воронки гостя".into());
        }
        if target.scope_conflict() {
            return Err("Недопустимое назначение роли".into());
        }
        if kind == "owner" && !target.owner() {
            edit.protect_owner(id).await?;
        }
        let access_until = profile.access_until;
        if let Some(term) = access_until {
            if !target.guest() {
                return Err("Срок доступа задаётся только гостю".into());
            }
            let until = crm_core::access::access_until(term, now() / 1000, false)?;
            query("UPDATE users SET access_until=$1 WHERE id=$2")
                .bind(until)
                .bind(id)
                .execute(&mut *edit.tx)
                .await?;
        }
        if profile.name.is_some() || profile.email.is_some() || profile.group_id.is_some() {
            let display = profile.name.unwrap_or(&name);
            let email = profile.email.unwrap_or(row.try_get("email")?);
            let display = display.trim_matches(crm_core::space);
            let email = email.trim_matches(crm_core::space).to_lowercase();
            if !(1..=120).contains(&display.encode_utf16().count())
                || !email.contains('@')
                || email.encode_utf16().count() > 254
            {
                return Err("Проверьте данные сотрудника".into());
            }
            if query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM users WHERE email=$1 AND id<>$2)")
                .bind(&email)
                .bind(id)
                .fetch_one(&mut *edit.tx)
                .await?
            {
                return Err("Email уже используется".into());
            }
            query("UPDATE users SET name=$1,email=$2,group_id=$3 WHERE id=$4")
                .bind(display)
                .bind(email)
                .bind(group)
                .bind(id)
                .execute(&mut *edit.tx)
                .await?;
        }
        query("UPDATE users SET role_id=$1 WHERE id=$2")
            .bind(role_id)
            .bind(id)
            .execute(&mut *edit.tx)
            .await?;
        if profile.pipelines.is_some() {
            edit.pipelines(id, pipes).await?;
        }
        let mut events = vec![];
        if previous != role_id {
            let (a, b): (String, String) =
                query_as("SELECT a.name,b.name FROM roles a,roles b WHERE a.id=$1 AND b.id=$2")
                    .bind(previous)
                    .bind(role_id)
                    .fetch_one(&mut *edit.tx)
                    .await?;
            events.push(format!("роль «{a}» → «{b}»"));
        }
        if group != row.try_get::<Option<i64>, _>("group_id")? {
            let dept: Option<String> = query_scalar("SELECT name FROM user_groups WHERE id=$1")
                .bind(group)
                .fetch_optional(&mut *edit.tx)
                .await?;
            events.push(format!(
                "отдел → {}",
                dept.unwrap_or_else(|| "без отдела".into())
            ));
        }
        if access_until.is_some() {
            events.push("изменён срок доступа".into());
        }
        if profile.pipelines.is_some() {
            let changes:Vec<String>=query_scalar("SELECT CASE WHEN id=ANY($1) THEN '+ ' ELSE '− ' END || name FROM pipelines WHERE (id=ANY($1))<>(id=ANY($2)) ORDER BY id=ANY($1) DESC,sort_order,id").bind(pipes).bind(&current).fetch_all(&mut *edit.tx).await?;
            if !changes.is_empty() {
                events.push(format!("воронки: {}", changes.join(", ")));
            }
        }
        if events.is_empty() {
            events.push("изменены данные сотрудника".into());
        }
        for event in events {
            query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) VALUES('user',$1,$2,$3,$4)").bind(id).bind(&name).bind(edit.actor).bind(event).execute(&mut *edit.tx).await?;
        }
        let result = edit.staff_view(id).await?;
        edit.tx.commit().await?;
        Ok(result)
    }

    pub async fn save_group(&self, h: &HeaderMap, id: Option<i64>, name: &str) -> Result<i64> {
        let name = name.trim_matches(crm_core::space);
        if !(1..=120).contains(&name.encode_utf16().count()) {
            return Err("Проверьте название отдела".into());
        }
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        if edit.authority.deals != Scope::All && (id.is_none() || edit.group != id) {
            return Err("Нет прав".into());
        }
        if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM user_groups WHERE crm67_lower(name)=crm67_lower($1) AND id IS DISTINCT FROM $2)",
        )
        .bind(name)
        .bind(id)
        .fetch_one(&mut *edit.tx)
        .await?
        {
            return Err("Название отдела занято".into());
        }
        let saved = if let Some(id) = id {
            query_scalar("UPDATE user_groups SET name=$1 WHERE id=$2 RETURNING id")
                .bind(name)
                .bind(id)
                .fetch_optional(&mut *edit.tx)
                .await?
                .ok_or("Запись не найдена")?
        } else {
            query_scalar("INSERT INTO user_groups(name) VALUES($1) RETURNING id")
                .bind(name)
                .fetch_one(&mut *edit.tx)
                .await?
        };
        edit.tx.commit().await?;
        Ok(saved)
    }

    pub async fn reset_password(&self, h: &HeaderMap, id: i64, password: String) -> Result<()> {
        if !(10..=1024).contains(&password.encode_utf16().count()) {
            return Err("Проверьте длину пароля".into());
        }
        let token = auth::session_digest(h).ok_or("Нужен вход")?;
        drop(self.administrator(h, SETTINGS_USERS).await?);
        let _slot = self.passwords.acquire().await?;
        let hash = tokio::task::spawn_blocking(move || auth::encode_password(&password)).await??;
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        edit.manage(id).await?;
        let name: String =
            query_scalar("UPDATE users SET password_hash=$1 WHERE id=$2 RETURNING name")
                .bind(hash)
                .bind(id)
                .fetch_optional(&mut *edit.tx)
                .await?
                .ok_or("Запись не найдена")?;
        query("DELETE FROM sessions WHERE user_id=$1 AND token_hash<>$2")
            .bind(id)
            .bind(token)
            .execute(&mut *edit.tx)
            .await?;
        edit.finish(
            "user",
            id,
            &name,
            "пароль задан администратором, входы завершены",
        )
        .await
    }

    pub async fn revoke_keys(&self, h: &HeaderMap, id: i64) -> Result<u64> {
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        edit.manage(id).await?;
        let name: String = query_scalar("SELECT name FROM users WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *edit.tx)
            .await?
            .ok_or("Запись не найдена")?;
        let count =
            query("UPDATE api_keys SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL")
                .bind(id)
                .execute(&mut *edit.tx)
                .await?
                .rows_affected();
        if count > 0 {
            edit.finish(
                "user",
                id,
                &name,
                &format!("отозвано личных ключей {count}"),
            )
            .await?
        }
        Ok(count)
    }

    pub async fn set_enabled(&self, h: &HeaderMap, id: i64, enabled: bool) -> Result<()> {
        let mut edit = self.administrator(h, SETTINGS_USERS).await?;
        edit.manage(id).await?;
        if !enabled {
            edit.protect_owner(id).await?;
        }
        let name: String =
            query_scalar("UPDATE users SET disabled_at=$1 WHERE id=$2 RETURNING name")
                .bind((!enabled).then(|| now() / 1000))
                .bind(id)
                .fetch_optional(&mut *edit.tx)
                .await?
                .ok_or("Запись не найдена")?;
        if !enabled {
            query("DELETE FROM sessions WHERE user_id=$1")
                .bind(id)
                .execute(&mut *edit.tx)
                .await?;
            query("UPDATE api_keys SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL")
                .bind(id)
                .execute(&mut *edit.tx)
                .await?;
            query("UPDATE invites SET revoked_at=$2 WHERE created_by=$1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at>$2")
                .bind(id).bind(now()/1000).execute(&mut *edit.tx).await?;
        }
        edit.finish(
            "user",
            id,
            &name,
            if enabled {
                "вход включён"
            } else {
                "вход отключён"
            },
        )
        .await
    }
}

impl Accounts {
    pub async fn access_history(
        &self,
        h: &HeaderMap,
        kind: &str,
        id: i64,
    ) -> Result<Vec<serde_json::Value>> {
        let mut edit = self
            .administrator(
                h,
                if kind == "role" {
                    SETTINGS_ROLES
                } else {
                    SETTINGS_USERS
                },
            )
            .await?;
        if kind == "user" {
            edit.manage(id).await?
        } else if kind != "role" && !edit.authority.owner() {
            return Err("Нет прав".into());
        }
        let table = if kind == "user" { "users" } else { "roles" };
        if !query_scalar::<_, bool>(&format!("SELECT EXISTS(SELECT FROM {table} WHERE id=$1)"))
            .bind(id)
            .fetch_one(&mut *edit.tx)
            .await?
        {
            return Err("Не найдено".into());
        }
        let names = if let Some(ids) = edit.pipes {
            Some(
                query_scalar::<_, String>("SELECT name FROM pipelines WHERE id=ANY($1)")
                    .bind(ids)
                    .fetch_all(&mut *edit.tx)
                    .await?,
            )
        } else {
            None
        };
        let rows: Vec<String>=query_scalar("SELECT jsonb_build_object('id',a.id,'text',a.event,'author_id',a.user_id,'author_name',u.name,'created_at',a.created_at)::text FROM access_activity a LEFT JOIN users u ON u.id=a.user_id WHERE a.target_type=$1 AND a.target_id=$2 ORDER BY a.id DESC LIMIT 20")
            .bind(kind).bind(id).fetch_all(&mut *edit.tx).await?;
        rows.into_iter()
            .map(|s| {
                let mut item: serde_json::Value = serde_json::from_str(&s)?;
                if kind == "user" {
                    item["text"] = audit::mask_pipelines(
                        item["text"].as_str().unwrap_or_default(),
                        names.as_deref(),
                    )
                    .into();
                }
                Ok(item)
            })
            .collect()
    }
}
mod invites;
