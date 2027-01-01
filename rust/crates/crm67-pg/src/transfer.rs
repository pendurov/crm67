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

const WORKSPACE: &[Table] = &[
    ("app_settings", "key,value"),
    ("deal_list_columns", "user_id,columns_json,widths_json"),
    ("report_prefs", "user_id,state_json"),
    (
        "saved_reports",
        "id,user_id,name,tab,filters_json,created_at",
    ),
    ("user_presence", "user_id,minute"),
    (
        "deal_saved_filters",
        "id,user_id,name,filter_json,created_at",
    ),
    ("entity_list_columns", "user_id,kind,columns_json"),
    ("stage_automations", "stage_id,task_title,due_days"),
    ("lead_forms", "id,pipeline_id,title,token,active,created_at"),
    (
        "inbox_leads",
        "id,pipeline_id,title,contact_name,company_name,phone,email,website,source,message,status,deal_id,created_by,resolved_by,created_at,resolved_at,form_id,suspicious,repeats,last_repeat_at,peer_key,contact_id",
    ),
    (
        "api_idempotency",
        "api_key_id,idempotency_key,request_hash,lead_id,created_at",
    ),
    (
        "webhook_endpoints",
        "id,name,url,secret,events_json,active,created_at",
    ),
    ("webhook_events", "id,event_type,payload_json,created_at"),
    (
        "webhook_deliveries",
        "id,endpoint_id,event_id,status,attempts,next_attempt_at,locked_until,response_status,last_error,delivered_at",
    ),
    (
        "tasks",
        "id,title,task_type,due_at,completed_at,completion_result,deal_id,contact_id,company_id,owner_id,created_at,deleted_at,duration_minutes,all_day,attachments_json,important,created_by,deleted_by",
    ),
    (
        "task_checklist_items",
        "id,task_id,text,sort_order,done_at,done_by,created_by,created_at",
    ),
    (
        "attachments",
        "id,entity_type,entity_id,user_id,filename,mime_type,byte_size,stored_name,created_at",
    ),
    ("user_skins", "user_id,skin_json,files_json,updated_at"),
    (
        "integration_links",
        "id,name,kind,channels_json,pipeline_id,missed_task,webhook_endpoint_id,api_key_id,active,created_at,mailbox,mail_personal,mail_owner_id,mail_inbox,daily_limit",
    ),
    ("messenger_senders", "integration_id,user_id"),
    ("messenger_daily", "integration_id,day,sent"),
    ("channel_peers", "integration_id,channel,peer,contact_id"),
    (
        "chat_rooms",
        "id,conv_key,peer_key,pipeline_id,title,contact_name,source,contact_id",
    ),
    (
        "deal_communications",
        "id,deal_id,user_id,kind,direction,subject,body,created_at,attachments_json,important,source,integration_id,external_id,channel,peer,contact_id,status,duration_sec,recording_url,inbox_lead_id,reply_to_id,seen_at,conv_key,external_files_json,error_text,thread_key,meta_json,chat_id",
    ),
    (
        "import_plans",
        "id,user_id,kind,settings_json,columns_json,status,rows_count,rows_bytes,summary_json,result_json,created_at,expires_at,applied_at",
    ),
    ("import_plan_rows", "plan_id,seq,row_json"),
    (
        "comms_chats",
        "place,conv_key,integration_id,channel,last_id,waiting,unseen,owner_id",
    ),
    ("mailing_optouts", "contact_id"),
    (
        "mailings",
        "id,creator_id,integration_id,channel,name,text,filters,pause_sec,start_time,end_time,state,reason,next_ms,total,sent,errors,skipped,streak",
    ),
    (
        "mailing_recipients",
        "mailing_id,seq,deal_id,conv_key,contact_id,status,message_id,event_id,sent_ms",
    ),
    ("message_templates", "id,name,text,sort_order"),
    (
        "autoreply_rules",
        "id,integration_id,kind,keywords_json,text,enabled,sort_order",
    ),
    ("autoreply_state", "integration_id,peer,sent_ms,fast"),
    (
        "stage_triggers",
        "id,stage_id,event,idle_days,action,config_json,position,created_at",
    ),
    ("stage_trigger_runs", "trigger_id,deal_id,fired_at"),
    ("report_stage_roles", "stage_id,role"),
    (
        "undo_actions",
        "token,user_id,label,changes_json,created_at,used_at",
    ),
    (
        "migration_jobs",
        "id,owner_id,account_url,account_name,token,status,settings_json,progress_json,report_json,error,created_at,exported_at,finished_at,seen_at,updated_at",
    ),
    ("migration_map", "kind,src_id,crm_id,job_id,merged,reason"),
    (
        "migration_merges",
        "job_id,kind,crm_id,src_ids_json,reason,added_json",
    ),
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

async fn restart(db: &mut PgConnection, src: &Connection, (table, cols): Table) -> Result<()> {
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
    let high: i64 = if matches!(
        table,
        "chat_rooms" | "mailings" | "message_templates" | "autoreply_rules" | "migration_jobs"
    ) {
        src.query_row(
            "SELECT coalesce(max(seq),0) FROM sqlite_sequence WHERE name=?1",
            [table],
            |row| row.get(0),
        )?
    } else {
        0
    };
    let sql = format!(
        "SELECT greatest(max(id),$2::bigint,(SELECT max(target_id) FROM access_activity WHERE target_type=$1))+1 FROM {table}"
    );
    let next: i64 = query_scalar(&sql)
        .bind(history)
        .bind(high)
        .fetch_one(&mut *db)
        .await?;
    query(&format!(
        "ALTER TABLE {table} ALTER COLUMN id RESTART WITH {next}"
    ))
    .execute(&mut *db)
    .await?;
    Ok(())
}

pub async fn import(pool: &PgPool, path: &str, access: bool) -> Result<()> {
    load(pool, path, access, false, false).await
}

pub async fn import_sales(pool: &PgPool, path: &str) -> Result<()> {
    load(pool, path, true, true, false).await
}

pub async fn import_all(pool: &PgPool, path: &str) -> Result<()> {
    load(pool, path, true, true, true).await
}

async fn load(pool: &PgPool, path: &str, access: bool, sales: bool, all: bool) -> Result<()> {
    let mut src = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let source = src.transaction()?;
    let mut tx = pool.begin().await?;
    query("SET LOCAL TIME ZONE 'UTC'").execute(&mut *tx).await?;
    let existing = lock(&mut tx, PIPES).await?;
    let users_present = access && lock(&mut tx, ACCESS).await?;
    if (all && lock(&mut tx, WORKSPACE).await?)
        || (!access && existing)
        || (!sales && users_present)
        || (sales && lock(&mut tx, SALES).await?)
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
            restart(&mut tx, &source, table).await?;
        }
    }
    if all {
        query("SET CONSTRAINTS ALL DEFERRED")
            .execute(&mut *tx)
            .await?;
        for &table in WORKSPACE {
            copy(&mut tx, &source, table, false).await?;
        }
        query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await?;
        for &table in WORKSPACE {
            restart(&mut tx, &source, table).await?;
        }
    }
    if !existing {
        for &table in PIPES {
            restart(&mut tx, &source, table).await?;
        }
    }
    if access && !users_present {
        for &table in ACCESS {
            restart(&mut tx, &source, table).await?;
        }
    }
    source.commit()?;
    tx.commit().await?;
    Ok(())
}
