// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::Result;
use crm_core::access::catalog::TEMPLATES;
use sqlx_core::{query::query, query_scalar::query_scalar};
use sqlx_postgres::{PgConnection, PgPool};

// Identifiers come only from this list, never from the source database.
type Table = (&'static str, &'static str);
const PIPES: &[Table] = &[
    ("pipeline_groups", "id,name,sort_order"),
    ("pipelines", "id,name,sort_order,archived_at,group_id"),
    ("stages", "id,pipeline_id,name,color,sort_order,kind"),
];
const ACCESS: &[Table] = &[
    (
        "roles",
        "id,name,kind,builtin,rights_json,deal_scope,pipeline_scope,updated_at",
    ),
    ("user_groups", "id,name,created_at"),
    (
        "users",
        "id,name,email,password_hash,created_at,group_id,role_id,disabled_at,access_until,lang,theme,skin,ping_days,donate_seen_at,share_seen_at,update_seen_version",
    ),
    ("user_pipelines", "user_id,pipeline_id"),
    ("pipeline_favorites", "user_id,pipeline_id,sort_order"),
    ("sessions", "token_hash,user_id,expires_at"),
    (
        "api_keys",
        "id,name,token_hash,prefix,scopes_json,created_at,last_used_at,revoked_at,user_id,kind",
    ),
    (
        "invites",
        "id,token_hash,role_id,pipeline_ids_json,access_json,note,created_by,created_at,expires_at,accepted_at,user_id,revoked_at",
    ),
    (
        "access_activity",
        "id,target_type,target_id,target_name,user_id,event,created_at,via",
    ),
];

#[cfg(feature = "import")]
mod import;
#[cfg(feature = "import")]
pub use import::{import, import_all, import_sales};

async fn lock(db: &mut PgConnection, tables: &[Table]) -> Result<bool> {
    let mut used = false;
    for &(table, _) in tables {
        query(&format!("LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE"))
            .execute(&mut *db)
            .await?;
        used |= query_scalar::<_, bool>(&format!("SELECT EXISTS(SELECT FROM {table})"))
            .fetch_one(&mut *db)
            .await?;
    }
    Ok(used)
}

pub async fn init(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    if !lock(&mut tx, PIPES).await? {
        query("INSERT INTO loss_reasons(name,position) SELECT name,pos FROM unnest($1::text[]) WITH ORDINALITY t(name,pos) WHERE NOT EXISTS(SELECT FROM loss_reasons)").bind(["Не устроили условия","Дорого","Выбрали других","Долго не отвечает"].as_slice()).execute(&mut *tx).await?;
        query(include_str!("../migrations/seed.sql"))
            .execute(&mut *tx)
            .await?;
    }
    if !lock(&mut tx, ACCESS).await? {
        for t in TEMPLATES.iter() {
            query("INSERT INTO roles(name,kind,builtin,rights_json,deal_scope,pipeline_scope) VALUES($1,$2,$3,$4::jsonb,$5,$6)")
                .bind(&t.name).bind(&t.kind).bind(&t.builtin).bind(serde_json::to_string(&t.rights)?)
                .bind(serde_json::to_value(t.deal_scope)?.as_str().unwrap()).bind(&t.pipeline_scope)
                .execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
