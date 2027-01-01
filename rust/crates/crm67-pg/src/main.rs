use rusqlite::{Connection, OpenFlags};
use sqlx_core::{
    migrate::{Migration, MigrationType, Migrator},
    query::query,
    query_scalar::query_scalar,
};
use sqlx_postgres::{PgConnection, PgPoolOptions};
use std::{env, error::Error};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

// Read the three configuration tables in a single SQLite snapshot.
// Only constants below supply SQL identifiers. Values always travel as parameters.
fn snapshot(path: &str) -> Result<[String; 3]> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = db.transaction()?;
    let read = |sql| tx.query_row(sql, [], |row| row.get::<_, String>(0));
    let data = [
        read(
            "SELECT json_group_array(json_object('id',id,'name',name,'sort_order',sort_order)) FROM pipeline_groups",
        )?,
        read(
            "SELECT json_group_array(json_object('id',id,'name',name,'sort_order',sort_order,'archived_at',archived_at,'group_id',group_id)) FROM pipelines",
        )?,
        read(
            "SELECT json_group_array(json_object('id',id,'name',name,'sort_order',sort_order,'color',color,'pipeline_id',pipeline_id,'kind',kind)) FROM stages",
        )?,
    ];
    tx.commit()?;
    Ok(data)
}

async fn restore(db: &mut PgConnection, data: [String; 3]) -> Result<()> {
    query("SET LOCAL TIME ZONE 'UTC'").execute(&mut *db).await?;
    for ((table, columns), json) in [
        ("pipeline_groups", "id,name,sort_order"),
        ("pipelines", "id,name,sort_order,archived_at,group_id"),
        ("stages", "id,pipeline_id,name,color,sort_order,kind"),
    ]
    .into_iter()
    .zip(data)
    {
        let insert = format!(
            "INSERT INTO {table} ({columns}) SELECT {columns} FROM jsonb_populate_recordset(NULL::{table}, $1::jsonb)"
        );
        let count = query(&insert)
            .bind(json)
            .execute(&mut *db)
            .await?
            .rows_affected();
        if table == "pipelines" && count == 0 {
            return Err("В исходной базе нет воронок".into());
        }
        // ALTER ... RESTART rolls back with the data if another table fails.
        let next: i64 = query_scalar(&format!("SELECT greatest(max(id), 0) + 1 FROM {table}"))
            .fetch_one(&mut *db)
            .await?;
        query(&format!(
            "ALTER TABLE {table} ALTER COLUMN id RESTART WITH {next}"
        ))
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let source = match args.as_slice() {
        [cmd] if cmd == "init" || cmd == "migrate" => None,
        [cmd, file] if cmd == "import-pipelines" => Some(snapshot(file)?),
        _ => return Err("crm67-pg migrate | init | import-pipelines <SQLite>".into()),
    };
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&env::var("CRM67_DATABASE_URL")?)
        .await?;
    let migration = Migration::new(
        1,
        "pipelines".into(),
        MigrationType::Simple,
        include_str!("../migrations/0001_pipelines.sql").into(),
        false,
    );
    Migrator {
        migrations: vec![migration].into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await?;
    if args[0] != "migrate" {
        let mut tx = pool.begin().await?;
        query("LOCK TABLE pipeline_groups, pipelines, stages IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let used: bool = query_scalar("SELECT EXISTS(SELECT FROM pipelines) OR EXISTS(SELECT FROM pipeline_groups) OR EXISTS(SELECT FROM stages)")
            .fetch_one(&mut *tx).await?;
        if let Some(data) = source {
            if used {
                return Err("Целевые таблицы уже содержат данные".into());
            }
            restore(&mut tx, data).await?;
        } else if !used {
            query(include_str!("../migrations/seed.sql"))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    let counts: (i64,i64,i64) = sqlx_core::query_as::query_as("SELECT (SELECT count(*) FROM pipeline_groups), (SELECT count(*) FROM pipelines), (SELECT count(*) FROM stages)")
        .fetch_one(&pool).await?;
    println!(
        "CRM 67 · PostgreSQL · групп {} · воронок {} · этапов {}",
        counts.0, counts.1, counts.2
    );
    pool.close().await;
    Ok(())
}
