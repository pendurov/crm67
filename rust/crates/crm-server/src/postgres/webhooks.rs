// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crm_core::egress as outbound;
use hyper::{Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};
include!("../hook_transport.rs");

pub(super) async fn run(app: Weak<super::App>) {
    let tls = tls();
    loop {
        let Some(app) = app.upgrade() else { break };
        let item = match app.db.claim_hook().await {
            Ok(Some(raw)) => raw,
            result => {
                if result.is_err() {
                    eprintln!("CRM 67: ошибка очереди вебхуков")
                }
                drop(app);
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let Ok(item) = serde_json::from_str::<Item>(&item) else {
            continue;
        };
        let (status, error) =
            match tokio::time::timeout(Duration::from_secs(5), deliver(&tls, &item)).await {
                Ok(Ok(n)) if (200..300).contains(&n) => (Some(n), String::new()),
                Ok(Ok(n)) => (Some(n), format!("HTTP {n}")),
                Ok(Err(e)) => (None, cut(&e, 300)),
                Err(_) => (None, "Webhook: превышено время ожидания".into()),
            };
        if app
            .db
            .finish_hook(item.id, item.attempts, status, &error)
            .await
            .is_err()
        {
            eprintln!("CRM 67: не удалось сохранить статус вебхука")
        }
    }
}

pub(super) async fn channels(url: &str, secret: &str, data: &Value) -> Option<(u16, Value)> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).ok()?;
    let nonce = format!("{:032x}", u128::from_be_bytes(random));
    let event = "channels.manage";
    let body = json!({"type":event,"nonce":nonce,"data":data}).to_string();
    let response = signed_post(&tls(), url, secret, event, &nonce, body)
        .await
        .ok()?;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 1024 * 1024)
        .await
        .ok()?;
    Some((status, serde_json::from_slice(&bytes).ok()?))
}
