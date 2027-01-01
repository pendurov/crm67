// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! CRM 67 serves PostgreSQL exclusively. Snapshot conversion runs in a separate process.
mod backup;
mod files;
#[path = "cli/health.rs"]
mod health;
#[path = "mcp/pg.rs"]
mod mcp;
#[path = "migration/pg.rs"]
pub mod migration;
#[cfg(test)]
mod node_answers;
pub mod picture;
mod postgres;
pub mod budget {
    use std::io;
    const MIB: usize = 1024 * 1024;
    include!("budget/image.rs");
    #[cfg(test)]
    pub use heap::peak;
}
mod front {
    #[path = "socket.rs"]
    mod socket;
    use axum::{
        Router,
        http::{StatusCode, header},
    };
    use hyper::{server::conn::http1, service::service_fn};
    use hyper_util::{
        rt::{TokioIo, TokioTimer},
        server::graceful::GracefulShutdown,
    };
    use socket::Delivery;
    use std::{io, time::Duration};
    use tokio::net::TcpListener;
    use tower_service::Service;
    const MAX_HEADERS: usize = 2000;
    include!("front/http.rs");
}
mod native {
    use axum::{body::Body, http::HeaderMap, response::Response};
    use crm_core::{auth::JsonResponse, error};
    use url::{Position, Url};
    include!("native/site.rs");
    include!("native/reply.rs");
    pub mod upload {
        use super::{JsonResponse, error};
        use crate::picture;
        use crm_core::{room, uploads};
        use std::{
            io::Write as _,
            os::unix::fs::OpenOptionsExt,
            path::{Path, PathBuf},
        };
        const SERVER_ERROR: &str = "Ошибка сервера";
        include!("native/upload_io.rs");
    }
}
use hyper_util::server::graceful::GracefulShutdown;
use std::{env, process::ExitCode, time::Duration};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::timeout,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn work(connections: &GracefulShutdown) -> Result<()> {
    let host = env::var("HOST").unwrap_or_default();
    let host = if host.is_empty() { "127.0.0.1" } else { &host };
    let port = env::var("PORT").unwrap_or_default();
    let port = match port.as_str() {
        "" | "0" => 3001,
        value => value.parse::<u16>()?,
    };
    let url = env::var("CRM67_DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or("Для запуска CRM 67 укажите CRM67_DATABASE_URL с адресом PostgreSQL")?;
    let accounts = crm67_pg::identity::Accounts::connect(&url)
        .await
        .map_err(|_| "PostgreSQL недоступен или схема не подготовлена")?;
    crm_core::maintenance::create_upload_dir()?;
    postgres::bootstrap(&accounts).await?;
    accounts
        .sync_hosted()
        .await
        .map_err(|_| "Проверьте подключения CRM 67 и файл CRM67_CONNECTIONS_FILE")?;
    let listener = TcpListener::bind((host, port)).await?;
    println!("CRM 67 PostgreSQL http://{}", listener.local_addr()?);
    front::serve_router(listener, postgres::router(accounts), connections).await?;
    Ok(())
}

async fn run() -> Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let connections = GracefulShutdown::new();
    let result = tokio::select! {
        biased;
        _ = term.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
        result = work(&connections) => result,
    };
    // Даём начатым запросам завершиться, но не ждём весь срок долгого опроса.
    let _ = timeout(Duration::from_millis(500), connections.shutdown()).await;
    result
}

#[tokio::main(flavor = "current_thread")]
async fn serve_main() -> ExitCode {
    if let Err(error) = run().await {
        eprintln!("today-crm-server: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let result = match env::args().nth(1).as_deref() {
        None => return serve_main(),
        Some("--image") => picture::worker(),
        Some("backup") => backup::run(),
        Some("healthcheck") => health::run(),
        Some("help" | "--help" | "-h") => {
            println!(
                "CRM 67 PostgreSQL\nCRM67_DATABASE_URL required\ntoday-crm-server [healthcheck | backup create [directory] | backup verify <copy> | backup restore <copy>]"
            );
            return ExitCode::SUCCESS;
        }
        _ => Err("Неизвестная команда CRM 67. См. --help".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("today-crm-server: {e}");
            ExitCode::FAILURE
        }
    }
}
