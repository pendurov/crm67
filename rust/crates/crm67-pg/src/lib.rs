use sqlx_core::migrate::{Migration, MigrationType, Migrator};
use sqlx_postgres::PgPool;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub mod transfer;

pub async fn migrate(pool: &PgPool) -> Result<()> {
    let migrations = [
        (
            1,
            "pipelines",
            include_str!("../migrations/0001_pipelines.sql"),
        ),
        (2, "access", include_str!("../migrations/0002_access.sql")),
    ]
    .into_iter()
    .map(|(id, name, sql)| {
        Migration::new(id, name.into(), MigrationType::Simple, sql.into(), false)
    })
    .collect::<Vec<_>>();
    Migrator {
        migrations: migrations.into(),
        ..Migrator::DEFAULT
    }
    .run(pool)
    .await?;
    Ok(())
}
pub mod identity;
