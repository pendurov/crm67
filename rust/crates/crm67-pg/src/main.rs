// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crm67_pg::identity::Accounts;
use crm67_pg::{Result, migrate, transfer};
use sqlx_core::query_as::query_as;
use sqlx_postgres::PgPoolOptions;
use std::{
    env,
    io::{self, IsTerminal, Read},
};

fn password_stdin() -> Result<String> {
    let input = io::stdin();
    if input.is_terminal() {
        return Err("Передайте пароль через закрытый канал stdin".into());
    }
    let mut s = String::new();
    input.take(4098).read_to_string(&mut s)?;
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    if s.contains(['\n', '\r']) || s.encode_utf16().count() > 1024 {
        return Err("Ожидается одна строка пароля".into());
    }
    Ok(s)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = run().await {
        // PostgreSQL diagnostics may include an entire row containing a password hash.
        if let Some(sqlx_core::error::Error::Database(db)) = e.downcast_ref() {
            eprintln!(
                "PostgreSQL SQLSTATE {}",
                db.code().as_deref().unwrap_or("?")
            );
        } else {
            eprintln!("{e}");
        }
        std::process::exit(1);
    }
}
async fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let action = match args.as_slice() {
        [cmd, _, _] if cmd == "setup-owner" => (cmd, None),
        [cmd, _] if cmd == "check-login" => (cmd, None),
        [cmd] if cmd == "init" || cmd == "migrate" => (cmd, None),
        [cmd, file]
            if cmd == "import-pipelines"
                || cmd == "import-access"
                || cmd == "import-sales"
                || cmd == "import-all" =>
        {
            (cmd, Some(file.as_str()))
        }
        _ => {
            return Err(
                "crm67-pg migrate | init | import-pipelines <SQLite> | import-access <SQLite> | import-sales <SQLite> | import-all <SQLite> | setup-owner <name> <email> | check-login <email>"
                    .into(),
            );
        }
    };
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&env::var("CRM67_DATABASE_URL")?)
        .await?;
    migrate(&pool).await?;
    match action {
        (cmd, Some(file)) if cmd == "import-all" => transfer::import_all(&pool, file).await?,
        (cmd, Some(file)) if cmd == "import-sales" => {
            transfer::import_sales(&pool, file).await?;
            let counts: (i64, i64, i64) = query_as(
                "SELECT (SELECT count(*) FROM companies), (SELECT count(*) FROM contacts),
                 (SELECT count(*) FROM deals)",
            )
            .fetch_one(&pool)
            .await?;
            println!(
                "Компаний {} · контактов {} · сделок {}",
                counts.0, counts.1, counts.2
            );
        }
        (cmd, Some(file)) => transfer::import(&pool, file, cmd == "import-access").await?,
        (cmd, None) if cmd == "init" => transfer::init(&pool).await?,
        (cmd, None) if cmd == "setup-owner" => {
            let password = password_stdin()?;
            transfer::init(&pool).await?;
            Accounts::new(pool.clone())
                .setup(&args[1], &args[2], password)
                .await?;
        }
        (cmd, None) if cmd == "check-login" => {
            let accounts = Accounts::new(pool.clone());
            let token = accounts
                .login(&args[1], password_stdin()?)
                .await?
                .ok_or("Вход отклонён")?;
            let mut headers = http::HeaderMap::new();
            headers.insert(
                http::header::COOKIE,
                format!("today_session={token}").parse()?,
            );
            let route = crm_core::access::route::Declaration::signed_in().with_handler(());
            let result = accounts
                .request(&headers, &http::Method::GET, "/api/me", "local", &route)
                .await;
            accounts.logout(&headers).await?;
            let mut req = result?;
            let rights = req.user().ok_or("Сессия не действует")?.rights.len();
            println!(
                "Вход подтверждён. Прав {} · воронок {}",
                rights,
                req.pipelines().await?.len()
            );
        }
        _ => {}
    }
    let counts: (i64, i64, i64, i64, i64) = query_as(
        "SELECT (SELECT count(*) FROM pipeline_groups), (SELECT count(*) FROM pipelines),
         (SELECT count(*) FROM stages), (SELECT count(*) FROM roles), (SELECT count(*) FROM users)",
    )
    .fetch_one(&pool)
    .await?;
    println!(
        "CRM 67 · PostgreSQL · групп {} · воронок {} · этапов {} · ролей {} · пользователей {}",
        counts.0, counts.1, counts.2, counts.3, counts.4
    );
    pool.close().await;
    Ok(())
}
