// CRM 67 — изменённая версия today CRM, 2027-01-01.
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
        (3, "sales", include_str!("../migrations/0003_sales.sql")),
        (
            4,
            "workspace",
            include_str!("../migrations/0004_workspace.sql"),
        ),
        (
            5,
            "calendar",
            include_str!("../migrations/0005_calendar.sql"),
        ),
        (6, "reports", include_str!("../migrations/0006_reports.sql")),
        (7, "hooks", include_str!("../migrations/0007_hooks.sql")),
        (8, "search", include_str!("../migrations/0008_search.sql")),
        (9, "hours", include_str!("../migrations/0009_hours.sql")),
        (
            10,
            "cursors",
            include_str!("../migrations/0010_cursors.sql"),
        ),
        (
            11,
            "copy_requests",
            include_str!("../migrations/0011_copy_requests.sql"),
        ),
        (
            12,
            "dialogs",
            include_str!("../migrations/0012_dialogs.sql"),
        ),
        (13, "live", include_str!("../migrations/0013_live.sql")),
        (
            14,
            "mailings",
            include_str!("../migrations/0014_mailings.sql"),
        ),
        (15, "hosted", include_str!("../migrations/0015_hosted.sql")),
        (16, "csv", include_str!("../migrations/0016_csv.sql")),
        (
            17,
            "search_grams",
            include_str!("../migrations/0017_search_grams.sql"),
        ),
        (
            18,
            "hosted_pause",
            include_str!("../migrations/0018_hosted_pause.sql"),
        ),
        (
            19,
            "helpteo",
            include_str!("../migrations/0019_helpteo.sql"),
        ),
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
