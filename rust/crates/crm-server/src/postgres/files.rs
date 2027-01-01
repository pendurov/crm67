// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crate::native::{reply as native_reply, upload};
use crm_core::{maintenance::upload_dir, uploads};
use crm67_pg::identity::sales::files::Upload;
use std::io::Read;

pub(super) async fn serve(
    db: &Accounts,
    h: &HeaderMap,
    method: &Method,
    path: &str,
    body: axum::body::Body,
    signed: Option<&str>,
) -> Result<Response> {
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let Ok(_slot) = LIMIT.try_acquire() else {
        return Ok(error(503, "Сервер занят"));
    };
    let (a, b) = path.split_once('/').ok_or("Запись не найдена")?;
    let dir = upload_dir().ok_or("Нет каталога")?;
    if method == Method::POST {
        let id = b.parse().map_err(|_| "Запись не найдена")?;
        db.upload(h, a, id, None).await?;
        if !h
            .get(header::CONTENT_TYPE)
            .is_some_and(|s| s == "application/octet-stream")
        {
            return Ok(error(415, uploads::EMPTY));
        }
        let Some(name) = uploads::upload_name(uploads::header_text(h, "x-file-name").as_deref())
        else {
            return Ok(error(400, uploads::BAD_NAME));
        };
        let Ok(Ok(bytes)) =
            tokio::time::timeout(Duration::from_secs(60), to_bytes(body, uploads::LIMIT)).await
        else {
            return Ok(error(413, "Ошибка чтения файла"));
        };
        if bytes.is_empty() {
            return Ok(error(400, uploads::EMPTY));
        }
        let hint = uploads::header_text(h, "x-file-type");
        let file = match upload::clean(bytes.to_vec(), hint.as_deref()).await {
            Ok(f) => f,
            Err(e) => return Ok(native_reply(e, false)),
        };
        let size = file.body.len();
        let stored = match upload::put(dir.clone(), file.body, file.preview).await {
            Ok(s) => s,
            Err(e) => return Ok(native_reply(e, false)),
        };
        let result = db
            .upload(
                h,
                a,
                id,
                Some(Upload {
                    name: &name,
                    mime: &file.mime,
                    bytes: size as i64,
                    stored: &stored,
                }),
            )
            .await;
        match result {
            Ok(n) => Ok(native_reply(uploads::created(n, &name, size), false)),
            Err(e) => {
                // Keep bytes on uncertain commit outcomes.
                if matches!(
                    e.to_string().as_str(),
                    "Нет прав" | "Нужен вход" | "Запись не найдена" | "Недостаточно прав"
                ) {
                    upload::discard(dir, stored).await;
                }
                Err(e)
            }
        }
    } else if method == Method::GET && matches!(b, "download" | "view" | "preview") {
        let id = a.parse().map_err(|_| "Запись не найдена")?;
        let (name, mime, stored) = match signed {
            Some(query) => db.signed_download(id, query).await?,
            None => db.download(h, id).await?,
        };
        if stored.len() != 48 || !stored.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("Запись не найдена".into());
        }
        let inline = b != "download";
        if inline
            && !matches!(
                mime.as_str(),
                "image/jpeg" | "image/png" | "image/webp" | "image/gif"
            )
        {
            return Ok(error(415, "Нет просмотра"));
        }
        let preview = b == "preview";
        let (bytes, thumb) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            use std::os::unix::fs::OpenOptionsExt;
            let open = |s: &str| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(dir.join(s))
            };
            let (f, small) = match preview.then(|| open(&format!("{stored}.preview.jpg"))) {
                Some(Ok(f)) => (f, true),
                _ => (open(&stored)?, false),
            };
            if !f.metadata()?.is_file() {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            let mut bytes = Vec::new();
            f.take(uploads::LIMIT as u64 + 1).read_to_end(&mut bytes)?;
            Ok((bytes, small))
        })
        .await?
        .map_err(|_| "Запись не найдена")?;
        if bytes.len() > uploads::LIMIT {
            return Ok(error(413, "Слишком большой файл"));
        }
        let disposition = if inline {
            "inline".into()
        } else {
            format!(
                "attachment; filename*=UTF-8''{}",
                url::form_urlencoded::byte_serialize(name.as_bytes())
                    .collect::<String>()
                    .replace('+', "%20")
            )
        };
        Ok((
            [
                (
                    header::CONTENT_TYPE,
                    if thumb {
                        "image/jpeg"
                    } else if inline {
                        &mime
                    } else {
                        "application/octet-stream"
                    },
                ),
                (header::CACHE_CONTROL, "private, no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; sandbox",
                ),
                (header::CONTENT_DISPOSITION, &disposition),
            ],
            bytes,
        )
            .into_response())
    } else {
        Err("Запись не найдена".into())
    }
}
