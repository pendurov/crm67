// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! PostgreSQL account operations. Do not mix their snapshots with SQLite business data.
use crate::Result;
use crm_core::{
    access::{Role, Scope, Source, route::Declared},
    auth::{self, Attempts, Credential, Key, Principal, User, Via},
};
use http::{HeaderMap, Method};
use sqlx_core::{
    query::query, query_as::query_as, query_scalar::query_scalar, row::Row,
    transaction::Transaction,
};
use sqlx_postgres::{PgPool, Postgres};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub struct Accounts {
    pool: PgPool,
    attempts: Attempts,
    api_rate: crm_core::rate::Limiter,
    passwords: tokio::sync::Semaphore,
}
impl Accounts {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            attempts: Attempts::default(),
            api_rate: crm_core::rate::Limiter::from_env(),
            passwords: tokio::sync::Semaphore::new(2),
        }
    }

    /// Trusted provisioning only. A second setup must never grant another owner.
    pub async fn setup(&self, name: &str, email: &str, password: String) -> Result<i64> {
        let name = name.trim_matches(crm_core::space);
        let email = email.trim_matches(crm_core::space).to_lowercase();
        if !(1..=120).contains(&name.encode_utf16().count())
            || !email.contains('@')
            || email.encode_utf16().count() > 254
            || !(10..=1024).contains(&password.encode_utf16().count())
        {
            return Err("Некорректные данные администратора".into());
        }
        let _slot = self.passwords.acquire().await?;
        let hash = tokio::task::spawn_blocking(move || auth::encode_password(&password)).await??;
        let mut tx = self.pool.begin().await?;
        query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let id = query_scalar(
            "INSERT INTO users(name,email,password_hash,role_id)
            SELECT $1,$2,$3,id FROM roles WHERE builtin='owner' AND kind='owner'
            AND NOT EXISTS(SELECT FROM users) RETURNING id",
        )
        .bind(name)
        .bind(email)
        .bind(hash)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or("Установка уже настроена или отсутствует роль владельца")?;
        tx.commit().await?;
        Ok(id)
    }

    /// Returns the opaque cookie value, never the stored digest.
    pub async fn login(&self, email: &str, password: String) -> Result<Option<String>> {
        let email = email.trim_matches(crm_core::space).to_lowercase();
        let k = auth::hash(&email);
        let _slot = self.passwords.acquire().await?;
        if self.attempts.blocked(&k, now()) != 0 {
            return Ok(None);
        }
        let row: Option<(i64, String)> =
            query_as("SELECT id,password_hash FROM users WHERE email=$1")
                .bind(&email)
                .fetch_optional(&self.pool)
                .await?;
        if let Some((id, stored)) = row {
            let (valid, stored) = tokio::task::spawn_blocking(move || {
                auth::verify_password(password, &stored).map(|v| (v, stored))
            })
            .await??;
            if valid {
                let mut tx = self.pool.begin().await?;
                // Recheck after scrypt, serializing against password resets and deactivation.
                let current:Option<i64>=query_scalar("SELECT u.id FROM users u JOIN roles r ON r.id=u.role_id
                    WHERE u.id=$1 AND u.email=$2 AND u.password_hash=$3 AND u.disabled_at IS NULL
                    AND (u.access_until IS NULL OR u.access_until > floor(extract(epoch FROM clock_timestamp())))
                    FOR UPDATE OF u").bind(id).bind(email).bind(stored).fetch_optional(&mut *tx).await?;
                if current.is_some() {
                    let token = auth::session_token()?;
                    query("INSERT INTO sessions(token_hash,user_id,expires_at) VALUES($1,$2,$3)")
                        .bind(auth::hash(&token))
                        .bind(id)
                        .bind(now() + 2_592_000_000)
                        .execute(&mut *tx)
                        .await?;
                    tx.commit().await?;
                    self.attempts.clear(&k);
                    return Ok(Some(token));
                }
            }
        }
        self.attempts.fail(&k, now());
        Ok(None)
    }

    pub async fn logout(&self, headers: &HeaderMap) -> Result<()> {
        if let Some(hash) = auth::session_digest(headers) {
            query("DELETE FROM sessions WHERE token_hash=$1")
                .bind(hash)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Keep authorization and the pipeline query on one PostgreSQL snapshot.
    pub async fn request<H>(
        &self,
        h: &HeaderMap,
        method: &Method,
        path: &str,
        ip: &str,
        route: &Declared<H>,
    ) -> Result<Request> {
        let mut tx = self.pool.begin().await?;
        query(
            if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
                "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
            } else {
                // Concurrent insertions can both observe a missing duplicate key.
                // SSI aborts one writer; the sales service retries the entire request.
                "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE"
            },
        )
        .execute(&mut *tx)
        .await?;
        let bearer = auth::bearer_digest(h);
        let session = auth::session_digest(h);
        let key = if let Some(digest) = &bearer {
            query(
                "SELECT id,user_id,kind,scopes_json::text AS scopes FROM api_keys
                WHERE token_hash=$1 AND revoked_at IS NULL",
            )
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await?
            .map(|r| -> Result<_> {
                Ok(Key {
                    id: r.try_get("id")?,
                    user_id: r.try_get("user_id")?,
                    kind: r.try_get("kind")?,
                    scopes: r.try_get("scopes")?,
                })
            })
            .transpose()?
        } else {
            None
        };
        let employee = key.as_ref().and_then(|k| k.user_id);
        let row = if session.is_some() || employee.is_some() {
            query("SELECT u.id,u.name,u.email,u.role_id,u.group_id,u.access_until,u.lang,u.theme,u.skin,u.ping_days,
                r.name AS role_name,r.kind,r.rights_json::text AS rights,r.deal_scope,r.pipeline_scope,s.expires_at,
                ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id) AS pipes
                FROM users u JOIN roles r ON r.id=u.role_id
                LEFT JOIN sessions s ON s.user_id=u.id AND s.token_hash=$1
                WHERE u.disabled_at IS NULL AND u.id=coalesce($2::bigint,(SELECT user_id FROM sessions WHERE token_hash=$1))")
                .bind(&session).bind(employee).fetch_optional(&mut *tx).await?
        } else {
            None
        };
        let mut authentication = auth::authenticate_using(
            h,
            path,
            ip,
            route.auth_route(),
            |token| {
                Ok::<_, sqlx_core::error::Error>(
                    key.filter(|_| bearer.as_ref() == Some(&auth::hash(token))),
                )
            },
            |cred, ms| {
                let Some(r) = row else { return Ok(None) };
                let id = r.try_get("id")?;
                let until: Option<i64> = r.try_get("access_until")?;
                if until.is_some_and(|t| t <= ms / 1000) {
                    return Ok(None);
                }
                let matches = match cred {
                    Credential::Employee(n) => n == id,
                    Credential::Session(d) => {
                        session.as_deref() == Some(d)
                            && r.try_get::<Option<i64>, _>("expires_at")?
                                .is_some_and(|t| t > ms)
                    }
                };
                if !matches {
                    return Ok(None);
                }
                let role = Role::from_row(
                    r.try_get("role_id")?,
                    r.try_get("kind")?,
                    r.try_get("rights")?,
                    r.try_get("deal_scope")?,
                    r.try_get("pipeline_scope")?,
                );
                Ok(Some(User {
                    id,
                    name: r.try_get("name")?,
                    email: r.try_get("email")?,
                    rights: role.rights().iter().map(|r| r.code().to_owned()).collect(),
                    role_id: role.id,
                    role_name: r.try_get("role_name")?,
                    role_kind: role.kind,
                    deal_scope: match role.deals {
                        Scope::All => "all",
                        Scope::Own => "own",
                        Scope::Group => "group",
                    }
                    .into(),
                    pipeline_scope: if role.all_pipelines {
                        "all"
                    } else {
                        "assigned"
                    }
                    .into(),
                    pipeline_ids: if role.all_pipelines {
                        None
                    } else {
                        Some(r.try_get("pipes")?)
                    },
                    group_id: r.try_get("group_id")?,
                    access_until: until,
                    lang: r.try_get("lang")?,
                    theme: r.try_get("theme")?,
                    skin: r.try_get("skin")?,
                    ping_days: r.try_get("ping_days")?,
                }))
            },
        )?;
        let allowed = match &authentication.outcome {
            Ok(Principal::Employee { user: u, via, .. }) => {
                let role = Role::from_row(
                    u.role_id,
                    &u.role_kind,
                    &serde_json::to_string(&u.rights)?,
                    &u.deal_scope,
                    &u.pipeline_scope,
                );
                let source = match via {
                    None => Source::Browser,
                    Some(Via::Mcp) => Source::Mcp,
                    Some(Via::Api) => Source::Personal,
                };
                route.authorize_role(method, &role, source).is_ok()
            }
            Ok(Principal::Integration { .. }) => {
                matches!(route.auth_route(), auth::Route::ApiKey(_))
            }
            Ok(Principal::Anonymous) => matches!(route.auth_route(), auth::Route::Open),
            Err(_) => true,
        };
        if !allowed {
            authentication.outcome = Err(crm_core::error(403, "Нет прав на это действие"))
        }
        Ok(Request { tx, authentication })
    }
}

pub struct Request {
    tx: Transaction<'static, Postgres>,
    authentication: auth::Authentication,
}

impl Request {
    pub fn authentication(&self) -> &auth::Authentication {
        &self.authentication
    }
    pub fn user(&self) -> Option<&User> {
        match &self.authentication.outcome {
            Ok(Principal::Employee { user, .. }) => Some(user),
            _ => None,
        }
    }

    pub async fn people(&mut self) -> Result<Option<Vec<i64>>> {
        let u = self.user().ok_or("Нужен вход в систему")?;
        match (u.deal_scope.as_str(), u.group_id) {
            ("all", _) => Ok(None),
            ("group", Some(group)) => Ok(Some(
                query_scalar("SELECT id FROM users WHERE group_id=$1 ORDER BY id")
                    .bind(group)
                    .fetch_all(&mut *self.tx)
                    .await?,
            )),
            _ => Ok(Some(vec![u.id])),
        }
    }

    pub async fn pipelines(&mut self) -> Result<Vec<(i64, String)>> {
        let ids = self
            .user()
            .ok_or("Нужен вход в систему")?
            .pipeline_ids
            .clone();
        Ok(query_as("SELECT id,name FROM pipelines WHERE $1::bigint[] IS NULL OR id=ANY($1) ORDER BY sort_order,id")
            .bind(ids).fetch_all(&mut *self.tx).await?)
    }
}

mod admin;
pub use admin::{Staff, StaffProfile};
mod password;

pub mod sales;

impl Accounts {
    pub async fn connect(url: &str) -> Result<Self> {
        if url.trim().is_empty() {
            return Err("Пустой адрес PostgreSQL".into());
        }
        let pool = sqlx_postgres::PgPoolOptions::new()
            .max_connections(12)
            .connect(url)
            .await?;
        crate::migrate(&pool).await?;
        crate::transfer::init(&pool).await?;
        Ok(Self::new(pool))
    }
    pub async fn needs_setup(&self) -> Result<bool> {
        Ok(query_scalar("SELECT NOT EXISTS(SELECT FROM users)")
            .fetch_one(&self.pool)
            .await?)
    }
}
mod keys;

mod integrations;

impl Accounts {
    pub async fn listen_dialogs(&self) -> Result<sqlx_postgres::PgListener> {
        let mut listen = sqlx_postgres::PgListener::connect_with(&self.pool).await?;
        listen.listen("crm67_communications").await?;
        Ok(listen)
    }
}
