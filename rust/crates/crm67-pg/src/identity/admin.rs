//! Owner provisioning. Delegated administration needs its own assignment checks.
use super::*;
use crm_core::access::catalog::Right;

pub struct Staff<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub password: String,
    pub group_id: Option<i64>,
    pub role_id: i64,
    pub pipelines: &'a [i64],
}

pub struct StaffProfile<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub group_id: Option<i64>,
    pub access_until: Option<&'a serde_json::Value>,
}

struct Edit {
    tx: Transaction<'static, Postgres>,
    actor: i64,
}
impl Edit {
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
    async fn owner(&self, h: &HeaderMap) -> Result<Edit> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нужен вход через браузер".into());
        }
        let hash = auth::session_digest(h).ok_or("Нужен вход в систему")?;
        let mut tx = self.pool.begin().await?;
        // Serialize owner changes before looking up the actor, including simultaneous demotions.
        query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let actor=query_scalar("SELECT u.id FROM sessions s JOIN users u ON s.user_id=u.id JOIN roles r ON u.role_id=r.id
            WHERE s.token_hash=$1 AND s.expires_at>$2 AND u.disabled_at IS NULL AND r.kind='owner'
            AND (u.access_until IS NULL OR u.access_until>$3) FOR SHARE OF s,r")
            .bind(hash).bind(now()).bind(now()/1000).fetch_optional(&mut *tx).await?.ok_or("Требуются права владельца")?;
        Ok(Edit { tx, actor })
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
            .save_staff_role(h, None, name, rights, deals, assigned)
            .await?;
        row["id"].as_i64().ok_or_else(|| "Нет номера роли".into())
    }

    pub async fn save_staff_role(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        name: &str,
        rights: &[Right],
        deals: Scope,
        assigned: bool,
    ) -> Result<serde_json::Value> {
        let name = name.trim_matches(crm_core::space);
        let mut edit = self.owner(h).await?;
        let guest = if let Some(id) = id {
            let old = edit.role(id).await?;
            if old.owner() {
                return Err("Нет прав".into());
            }
            old.guest()
        } else {
            false
        };
        let scope = match deals {
            Scope::Own => "own",
            Scope::Group => "group",
            Scope::All => "all",
        };
        let scope = if guest { "all" } else { scope };
        let pipes = if assigned || guest { "assigned" } else { "all" };
        let kind = if guest { "guest" } else { "staff" };
        let raw = serde_json::to_string(rights)?;
        let role = Role::from_row(0, kind, &raw, scope, pipes);
        if name.is_empty()
            || name.encode_utf16().count() > 120
            || role.scope_conflict()
            || rights.iter().any(|r| !role.rights().contains(r))
        {
            return Err("Недопустимая роль".into());
        }
        let codes = serde_json::to_string(role.rights())?;
        if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM roles WHERE name=$1 AND id IS DISTINCT FROM $2)",
        )
        .bind(name)
        .bind(id)
        .fetch_one(&mut *edit.tx)
        .await?
        {
            return Err("Название роли занято".into());
        }
        let (id, event) = if let Some(id) = id {
            query("UPDATE roles SET name=$1,rights_json=$2::jsonb,deal_scope=$3,pipeline_scope=$4,updated_at=$5 WHERE id=$6 AND kind=$7")
                .bind(name).bind(&codes).bind(scope).bind(pipes).bind(now()).bind(id).bind(kind).execute(&mut *edit.tx).await?;
            (
                id,
                format!("изменена роль, видимость {scope}, воронки {pipes}, права {codes}"),
            )
        } else {
            let id=query_scalar("INSERT INTO roles(name,kind,rights_json,deal_scope,pipeline_scope) VALUES($1,'staff',$2::jsonb,$3,$4) RETURNING id")
                .bind(name).bind(&codes).bind(scope).bind(pipes).fetch_one(&mut *edit.tx).await?;
            (id, "создана роль".to_string())
        };
        let row:String=query_scalar("SELECT jsonb_build_object('id',id,'kind',kind,'builtin',builtin,'name',name,'rights',rights_json,'deal_scope',deal_scope,'pipeline_scope',pipeline_scope,'users',(SELECT count(*) FROM users WHERE role_id=r.id))::text FROM roles r WHERE id=$1")
            .bind(id).fetch_one(&mut *edit.tx).await?;
        edit.finish("role", id, name, &event).await?;
        Ok(serde_json::from_str(&row)?)
    }

    pub async fn remove_role(&self, h: &HeaderMap, id: i64, target: Option<i64>) -> Result<i64> {
        let mut edit = self.owner(h).await?;
        let (name, builtin, kind): (String, Option<String>, String) =
            query_as("SELECT name,builtin,kind FROM roles WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *edit.tx)
                .await?
                .ok_or("Запись не найдена")?;
        if builtin.is_some() || kind != "staff" {
            return Err("Нельзя удалить эту роль".into());
        }
        if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM invites WHERE role_id=$1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at>$2)")
            .bind(id).bind(now()/1000).fetch_one(&mut *edit.tx).await?{
            return Err("Есть действующие приглашения".into())
        }
        let count: i64 = query_scalar("SELECT count(*) FROM users WHERE role_id=$1")
            .bind(id)
            .fetch_one(&mut *edit.tx)
            .await?;
        if let Some(to) = target {
            let dest = edit.role(to).await?;
            if to == id || dest.owner() || !dest.may_replace(&edit.role(id).await?) {
                return Err("Проверьте роль для перевода".into());
            }
            query("INSERT INTO access_activity(target_type,target_id,target_name,user_id,event) SELECT 'user',id,name,$1,$2 FROM users WHERE role_id=$3")
                .bind(edit.actor).bind(format!("удалена роль «{name}», назначена роль {to}")).bind(id).execute(&mut *edit.tx).await?;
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
        edit.finish(
            "role",
            id,
            &name,
            &format!("удалена роль, переведено сотрудников {count}"),
        )
        .await?;
        Ok(count)
    }

    pub async fn create_staff(&self, h: &HeaderMap, staff: Staff<'_>) -> Result<i64> {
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
        self.owner(h).await?.tx.rollback().await?;
        let _slot = self.passwords.acquire().await?;
        let digest =
            tokio::task::spawn_blocking(move || auth::encode_password(&staff.password)).await??;
        let mut edit = self.owner(h).await?;
        if !edit.role(staff.role_id).await?.assignable() {
            return Err("Нельзя назначить эту роль".into());
        }
        let id=query_scalar("INSERT INTO users(name,email,password_hash,group_id,role_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING RETURNING id")
            .bind(name).bind(email).bind(digest).bind(staff.group_id).bind(staff.role_id).fetch_optional(&mut *edit.tx).await?.ok_or("Email уже используется")?;
        edit.pipelines(id, staff.pipelines).await?;
        edit.finish("user", id, name, "создан сотрудник").await?;
        Ok(id)
    }

    pub async fn assign(&self, h: &HeaderMap, id: i64, role_id: i64, pipes: &[i64]) -> Result<()> {
        self.update_staff(h, id, role_id, pipes, None).await
    }

    pub async fn update_staff(
        &self,
        h: &HeaderMap,
        id: i64,
        role_id: i64,
        pipes: &[i64],
        profile: Option<StaffProfile<'_>>,
    ) -> Result<()> {
        let mut edit = self.owner(h).await?;
        let target = edit.role(role_id).await?;
        let (name, kind): (String, String) = query_as(
            "SELECT u.name,r.kind FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1",
        )
        .bind(id)
        .fetch_one(&mut *edit.tx)
        .await?;
        if (kind == "guest") != target.guest()
            || target.scope_conflict()
            || (target.guest() && pipes.is_empty())
        {
            return Err("Недопустимое назначение роли".into());
        }
        if kind == "owner" && !target.owner() {
            edit.protect_owner(id).await?;
        }
        if let Some(StaffProfile {
            name: display,
            email,
            group_id: group,
            access_until,
        }) = profile
        {
            if let Some(term) = access_until {
                if !target.guest() {
                    return Err("Проверьте срок доступа".into());
                }
                let until = crm_core::access::access_until(term, now() / 1000, false)?;
                query("UPDATE users SET access_until=$1 WHERE id=$2")
                    .bind(until)
                    .bind(id)
                    .execute(&mut *edit.tx)
                    .await?;
            }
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
        edit.pipelines(id, pipes).await?;
        edit.finish(
            "user",
            id,
            &name,
            &format!("назначена роль {role_id}, воронки {pipes:?}"),
        )
        .await
    }

    pub async fn save_group(&self, h: &HeaderMap, id: Option<i64>, name: &str) -> Result<i64> {
        let name = name.trim_matches(crm_core::space);
        if !(1..=120).contains(&name.encode_utf16().count()) {
            return Err("Проверьте название отдела".into());
        }
        let mut edit = self.owner(h).await?;
        if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM user_groups WHERE name=$1 AND id IS DISTINCT FROM $2)",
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
        drop(self.owner(h).await?);
        let _slot = self.passwords.acquire().await?;
        let hash = tokio::task::spawn_blocking(move || auth::encode_password(&password)).await??;
        let mut edit = self.owner(h).await?;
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
            "пароль задан администратором, другие входы завершены",
        )
        .await
    }

    pub async fn revoke_keys(&self, h: &HeaderMap, id: i64) -> Result<u64> {
        let mut edit = self.owner(h).await?;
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
        let mut edit = self.owner(h).await?;
        if !enabled {
            edit.protect_owner(id).await?;
        }
        let name: String =
            query_scalar("UPDATE users SET disabled_at=$1 WHERE id=$2 RETURNING name")
                .bind((!enabled).then(|| now() / 1000))
                .bind(id)
                .fetch_one(&mut *edit.tx)
                .await?;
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

impl Request {
    pub async fn access_history(&mut self, kind: &str, id: i64) -> Result<Vec<serde_json::Value>> {
        if self.user().is_none_or(|u| u.role_kind != "owner") {
            return Err("Нет прав".into());
        }
        let rows: Vec<String>=query_scalar("SELECT jsonb_build_object('id',a.id,'text',a.event,'author_name',u.name,'created_at',a.created_at)::text FROM access_activity a LEFT JOIN users u ON u.id=a.user_id WHERE a.target_type=$1 AND a.target_id=$2 ORDER BY a.id DESC LIMIT 100")
            .bind(kind).bind(id).fetch_all(&mut *self.tx).await?;
        rows.into_iter()
            .map(|s| Ok(serde_json::from_str(&s)?))
            .collect()
    }
}
mod invites;
