// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::Result;
use crm_core::access::catalog::TEMPLATES;
use rusqlite::{Connection, OpenFlags};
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

const SALES: &[Table] = &[
    (
        "companies",
        "id,name,owner_id,website,address,phone,email,notes,tags,created_at,deleted_at,email2,email3,duplicate_ok,merged_into",
    ),
    (
        "contacts",
        "id,name,company_id,owner_id,phone,email,position,notes,tags,created_at,deleted_at,work_phone,email2,email3,first_name,last_name,duplicate_ok,merged_into",
    ),
    (
        "deals",
        "id,name,stage_id,company_id,contact_id,owner_id,price,source,tags,description,loss_reason,created_at,updated_at,deleted_at,board_position,created_by,updated_by",
    ),
    ("deal_contacts", "deal_id,contact_id,created_at"),
    (
        "custom_fields",
        "id,entity_type,name,field_type,options_json,sort_order,created_at,api_only",
    ),
    ("custom_field_values", "field_id,entity_id,value"),
    (
        "deal_stage_history",
        "id,deal_id,from_pipeline_id,from_stage_id,from_stage_name,to_pipeline_id,to_stage_id,to_stage_name,user_id,created_at",
    ),
    (
        "deal_field_history",
        "id,deal_id,field,old_value,new_value,user_id,created_at",
    ),
    ("activity", "id,deal_id,user_id,event,created_at,via"),
    (
        "entity_activity",
        "id,entity_type,entity_id,user_id,event,created_at,via",
    ),
    (
        "entity_notes",
        "id,entity_type,entity_id,user_id,body,created_at",
    ),
    (
        "notes",
        "id,deal_id,user_id,body,created_at,pinned,attachments_json",
    ),
    ("loss_reasons", "id,name,position,hidden,created_at"),
    ("deal_card_layouts", "pipeline_id,fields_json,show_avatar"),
    ("tag_colors", "tag_key,color"),
    (
        "entity_merges",
        "id,kind,target_id,source_ids_json,label,snapshot_json,user_id,created_at,undone_at,undone_by",
    ),
    ("duplicate_dismissals", "kind,a_id,b_id,user_id,created_at"),
    ("entity_keys", "kind,key,entity_id,company_id,person"),
];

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

async fn copy(
    db: &mut PgConnection,
    src: &Connection,
    (table, cols): Table,
    compare: bool,
) -> Result<()> {
    let fields = cols
        .split(',')
        .map(|c| {
            if c.ends_with("_json") {
                format!("'{c}',json({c})")
            } else {
                format!("'{c}',{c}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = src.prepare(&format!("SELECT json_object({fields}) FROM {table}"))?;
    let mut rows = stmt.query([])?;
    let records = format!("SELECT {cols} FROM jsonb_populate_recordset(NULL::{table},$1::jsonb)");
    let sql = if compare {
        format!("SELECT count(*) FROM ({records} EXCEPT SELECT {cols} FROM {table}) delta")
    } else {
        format!("INSERT INTO {table} ({cols}) {records}")
    };
    let mut total = 0i64;
    loop {
        let mut batch = Vec::new();
        while batch.len() < 256 {
            let Some(row) = rows.next()? else { break };
            batch.push(row.get::<_, String>(0)?);
        }
        if batch.is_empty() {
            break;
        }
        let json = format!("[{}]", batch.join(","));
        if compare {
            if query_scalar::<_, i64>(&sql)
                .bind(json)
                .fetch_one(&mut *db)
                .await?
                != 0
            {
                return Err(format!("Таблица {table} отличается от снимка SQLite").into());
            }
        } else {
            query(&sql).bind(json).execute(&mut *db).await?;
        }
        total += batch.len() as i64;
    }
    if table == "pipelines" && total == 0 {
        return Err("В исходной базе нет воронок".into());
    }
    if compare {
        let count: i64 = query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *db)
            .await?;
        if total != count {
            return Err(format!("Отличается число записей в {table}").into());
        }
    }
    Ok(())
}

async fn restart(db: &mut PgConnection, (table, cols): Table) -> Result<()> {
    if !cols.starts_with("id,") {
        return Ok(());
    }
    // Never reissue identifiers still present in access history.
    let history = match table {
        "roles" => "role",
        "users" => "user",
        "invites" => "invite",
        _ => "",
    };
    let sql = format!(
        "SELECT greatest(max(id),0,(SELECT max(target_id) FROM access_activity WHERE target_type=$1))+1 FROM {table}"
    );
    let next: i64 = query_scalar(&sql).bind(history).fetch_one(&mut *db).await?;
    query(&format!(
        "ALTER TABLE {table} ALTER COLUMN id RESTART WITH {next}"
    ))
    .execute(&mut *db)
    .await?;
    Ok(())
}

pub async fn import(pool: &PgPool, path: &str, access: bool) -> Result<()> {
    load(pool, path, access, false).await
}

pub async fn import_sales(pool: &PgPool, path: &str) -> Result<()> {
    load(pool, path, true, true).await
}

async fn load(pool: &PgPool, path: &str, access: bool, sales: bool) -> Result<()> {
    let mut src = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let source = src.transaction()?;
    let mut tx = pool.begin().await?;
    query("SET LOCAL TIME ZONE 'UTC'").execute(&mut *tx).await?;
    let existing = lock(&mut tx, PIPES).await?;
    let users_present = access && lock(&mut tx, ACCESS).await?;
    if (!access && existing) || (!sales && users_present) || (sales && lock(&mut tx, SALES).await?)
    {
        return Err("Целевые таблицы уже содержат данные".into());
    }
    for &table in PIPES {
        copy(&mut tx, &source, table, existing).await?;
    }
    if access {
        for &table in ACCESS {
            copy(&mut tx, &source, table, users_present).await?;
        }
    }
    if sales {
        query("SET LOCAL crm67.importing='yes'")
            .execute(&mut *tx)
            .await?;
        for &table in SALES {
            copy(&mut tx, &source, table, false).await?;
        }
        query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await?;
        // SQLite startup also restores any missing primary membership.
        query(
            "INSERT INTO deal_contacts(deal_id,contact_id,created_at)
            SELECT id,contact_id,created_at FROM deals WHERE contact_id IS NOT NULL
            ON CONFLICT DO NOTHING",
        )
        .execute(&mut *tx)
        .await?;
        let missing: bool = query_scalar(
            "SELECT EXISTS(
            SELECT FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id
            WHERE CASE f.entity_type
                WHEN 'deal' THEN NOT EXISTS(SELECT FROM deals WHERE id=v.entity_id)
                WHEN 'contact' THEN NOT EXISTS(SELECT FROM contacts WHERE id=v.entity_id)
                WHEN 'company' THEN NOT EXISTS(SELECT FROM companies WHERE id=v.entity_id)
            END)",
        )
        .fetch_one(&mut *tx)
        .await?;
        if missing {
            return Err("Значение поля ссылается на отсутствующую запись".into());
        }
        for &table in SALES {
            restart(&mut tx, table).await?;
        }
    }
    if !existing {
        for &table in PIPES {
            restart(&mut tx, table).await?;
        }
    }
    if access && !users_present {
        for &table in ACCESS {
            restart(&mut tx, table).await?;
        }
    }
    source.commit()?;
    tx.commit().await?;
    Ok(())
}
