// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::{Accounts, HeaderMap, Response, Result, error, webhooks as hooks};
#[path = "../media/relay.rs"]
mod relay;
#[path = "../media/send.rs"]
mod send;
pub(super) fn attachment(name: &str) -> String {
    send::attachment(name)
}
include!("../media/types.rs");
mod preview {
    use super::{relay, send};
    use crate::picture as image;
    use axum::{
        http::{HeaderMap, header::*},
        response::Response,
    };
    use futures_util::{FutureExt, future::Shared};
    use send::{Options, fail, set};
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        pin::Pin,
        sync::{LazyLock, Mutex},
        time::Duration,
    };
    const NO_PREVIEW: &str = "Превью нет";
    const NOT_FOUND_FILE: &str = "Файл не найден";
    const SANDBOX: &str = "default-src 'none'; sandbox";
    const PRIVATE: &str = "private, max-age=3600";
    const SERVER_ERROR: &str = "Ошибка сервера";
    include!("../media/preview.rs");
    pub(super) async fn show(url: String, id: i64, n: usize, h: &HeaderMap) -> Response {
        let Some(dir) = crm_core::maintenance::upload_dir() else {
            return super::error(404, NOT_FOUND_FILE);
        };
        comms_preview(&dir, url, id, n, h, false).await
    }
}

pub(super) async fn get(db: &Accounts, h: &HeaderMap, path: &str) -> Result<Response> {
    let missing = "Запись не найдена";
    let parts = path.split('/').collect::<Vec<_>>();
    let (id, index, preview) = match parts.as_slice() {
        [id, "recording"] => (*id, None, false),
        [id, "files", n, rest @ ..]
            if (rest.is_empty() || rest == ["preview"])
                && n.len() <= 3
                && n.bytes().all(|b| b.is_ascii_digit())
                && (*n == "0" || !n.starts_with('0')) =>
        {
            (
                *id,
                Some(n.parse::<i32>().map_err(|_| missing)?),
                !rest.is_empty(),
            )
        }
        _ => return Err(missing.into()),
    };
    let id = id.parse().map_err(|_| missing)?;
    let (actor, url, name, mime) = db.communication_media(h, id, index).await?;
    if preview && !matches!(mime.as_str(), "image/jpeg" | "image/jpg" | "image/png") {
        return Err(missing.into());
    }
    if preview && let Some(n) = index {
        return Ok(preview::show(url, id, n as usize, h).await);
    }
    let slot = match relay::take(actor) {
        Ok(s) => s,
        Err((n, msg)) => {
            let mut r = error(n, msg);
            r.headers_mut()
                .insert("retry-after", relay::RETRY_AFTER.parse()?);
            return Ok(r);
        }
    };
    Ok(relay::relay(
        slot,
        &url,
        h,
        false,
        relay::Relay {
            not_found: missing,
            kind: Box::new(move |headers| {
                if index.is_none() {
                    let ty = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_lowercase();
                    return (
                        if ty.starts_with("audio/") && safe_type(&ty) {
                            ty
                        } else {
                            "application/octet-stream".into()
                        },
                        "inline".into(),
                    );
                }
                if safe_type(&mime) {
                    (mime, send::disposition("inline", &name))
                } else {
                    (
                        "application/octet-stream".into(),
                        send::disposition("attachment", &name),
                    )
                }
            }),
        },
    )
    .await)
}
