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
            .bind(role).fetch_one(&mut *self.tx).await?;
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
        let name = name.trim_matches(crm_core::space);
        let scope = match deals {
            Scope::Own => "own",
            Scope::Group => "group",
            Scope::All => "all",
        };
        let pipes = if assigned { "assigned" } else { "all" };
        let raw = serde_json::to_string(rights)?;
        let role = Role::from_row(0, "staff", &raw, scope, pipes);
        if name.is_empty() || name.encode_utf16().count() > 120 || !role.assignable() {
            return Err("Недопустимая роль".into());
        }
        let mut edit = self.owner(h).await?;
        let id = query_scalar(
            "INSERT INTO roles(name,kind,rights_json,deal_scope,pipeline_scope)
            VALUES($1,'staff',$2::jsonb,$3,$4) RETURNING id",
        )
        .bind(name)
        .bind(serde_json::to_string(role.rights())?)
        .bind(scope)
        .bind(pipes)
        .fetch_one(&mut *edit.tx)
        .await?;
        edit.finish("role", id, name, "создана роль").await?;
        Ok(id)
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
        let id=query_scalar("INSERT INTO users(name,email,password_hash,group_id,role_id) VALUES($1,$2,$3,$4,$5) RETURNING id")
            .bind(name).bind(email).bind(digest).bind(staff.group_id).bind(staff.role_id).fetch_one(&mut *edit.tx).await?;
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
        profile: Option<(&str, &str, Option<i64>)>,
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
        if let Some((display, email, group)) = profile {
            let display = display.trim_matches(crm_core::space);
            let email = email.trim_matches(crm_core::space).to_lowercase();
            if !(1..=120).contains(&display.encode_utf16().count())
                || !email.contains('@')
                || email.encode_utf16().count() > 254
                || target.guest()
            {
                return Err("Проверьте данные сотрудника".into());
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
