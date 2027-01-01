// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Загрузка файла к записи: POST /api/attachments/:entity_type/:entity_id.
//! Порядок ответов: вход и право до тела, размер тела,
//! видимость записи, право её править, пустой файл, имя, пересохранение картинки, диск, строка.
//! Тело не octet-stream равно пустому файлу. Сжатое не принимаем: файл и так сжат.
use super::{write::GATE_WAIT, *};
use crate::{body::RECEIVE, gate::Wait, picture};
use axum::{extract::Request, http::header};
use crm_core::{error, room, uploads};
use std::{
    io::Write as _,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use tokio::{
    sync::{OwnedRwLockReadGuard, Semaphore},
    time::{Instant, timeout},
};

const KIB: usize = 1024;
// Тела загрузок в памяти на всю CRM, в КиБ: три файла по 15 МБ разом. Остальным — 429 с Retry-After.
pub(super) static MEMORY: Semaphore = Semaphore::const_new(48 * KIB);
// Express отвечает так на любое тело больше предела, кроме своих адресов.
const TOO_LARGE: &str = "Запрос больше 1 МБ: сократите текст или отправьте данные частями";
const SERVER_ERROR: &str = "Ошибка сервера";

// express.raw({ type: 'application/octet-stream' }): тип без параметров, регистр не важен.
pub(crate) fn octet(h: &HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE).is_some_and(|v| {
        v.as_bytes()
            .split(|b| *b == b';')
            .next()
            .unwrap_or_default()
            .trim_ascii()
            .eq_ignore_ascii_case(b"application/octet-stream")
    })
}

// None — длина заранее не известна.
pub(super) fn length(h: &HeaderMap) -> Option<usize> {
    if h.contains_key(header::TRANSFER_ENCODING) {
        return None;
    }
    h.get(header::CONTENT_LENGTH)
        .map_or(Some(0), |v| v.to_str().ok()?.parse().ok())
}

// Мостик и браузер повторяют файл сами.
pub(super) fn crowded() -> JsonResponse {
    let mut r = error(429, crm_core::comms::mail_files::BUSY);
    r.headers.insert("retry-after", "2".into());
    r
}

pub(super) fn encoded(h: &HeaderMap) -> Option<JsonResponse> {
    crate::body::compressed(h).then(|| {
        error(
            415,
            "Сжатое тело не принимается: пришлите файл без Content-Encoding",
        )
    })
}

// Место под тело до чтения.
pub(super) fn reserve(
    len: Option<usize>,
    limit: usize,
) -> Option<tokio::sync::SemaphorePermit<'static>> {
    let bytes = len.map_or(limit + 1, |n| n.min(limit + 1));
    MEMORY
        .try_acquire_many(bytes.div_ceil(KIB).max(1) as u32)
        .ok()
}

pub(super) enum Received {
    Bytes(Vec<u8>),
    TooLarge,
    Failed,
}

// Тело целиком, не больше предела, со сроком приёма сервера Node. Сверх предела
// raw-body отказывает сразу, не дочитывая.
pub(super) async fn receive(req: &mut Request, limit: usize, hint: Option<usize>) -> Received {
    use futures_util::StreamExt;
    let mut stream = std::mem::take(req.body_mut()).into_data_stream();
    let read = async {
        let mut buf = Vec::with_capacity(hint.unwrap_or(0).min(limit));
        let mut over = false;
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else {
                return Received::Failed;
            };
            // Сверх предела body-parser дочитывает тело без буфера и только потом отвечает 413.
            if over || buf.len() + chunk.len() > limit {
                over = true;
                continue;
            }
            buf.extend_from_slice(&chunk);
        }
        if over {
            return Received::TooLarge;
        }
        Received::Bytes(buf)
    };
    timeout(RECEIVE, read).await.unwrap_or(Received::Failed)
}

include!("upload_io.rs");

// Отказ до чтения тела: отвечаем сразу, остаток дочитывает front.rs.
pub(crate) fn early(r: JsonResponse) -> Option<Response> {
    Some(reply(r, false))
}

// 413 по объявленной длине: body-parser сначала дочитывает тело, потом отвечает.
pub(super) async fn after_body(req: &mut Request, r: JsonResponse) -> Option<Response> {
    if crate::body::discard(req).await {
        Some(reply(r, false))
    } else {
        Some(axum::response::IntoResponse::into_response(
            axum::http::StatusCode::REQUEST_TIMEOUT,
        ))
    }
}

impl Native {
    // Ворота записи: пока поток импорта держит базу, запись ждёт до 90 секунд.
    pub(crate) async fn gate_permit(
        &self,
    ) -> Result<(OwnedRwLockReadGuard<bool>, Option<&'static str>), JsonResponse> {
        let deadline = Instant::now() + GATE_WAIT;
        let mut mark = None;
        loop {
            if let Ok(permit) = self.gate.open.clone().try_read_owned()
                && *permit
            {
                return Ok((permit, mark));
            }
            if mark.is_none() {
                mark = self.gate.writing().await;
            }
            match self.gate.wait_open(deadline).await {
                Wait::Open => {}
                Wait::Busy => return Err(self.gate.busy()),
            }
        }
    }

    pub(crate) async fn upload(&self, req: &mut Request, access: Access) -> Option<Response> {
        if req.method() != Method::POST {
            return None;
        }
        let path = req.uri().path().to_owned();
        let (kind, id) = uploads::route(&path)?;
        let (readers, writer) = (self.readers.clone(), self.writer.clone());
        let h = req.headers();
        let ip = client_ip(h, access)?;
        if let Some(r) = site(h).or_else(|| encoded(h)) {
            return early(r);
        }
        let (rate, key) = match self.rate(h, &path, &ip, false).await {
            Ok(choice) => choice,
            Err(response) => return Some(response),
        };
        let wait = self.limit.take(&rate.bucket);
        if wait > 0. {
            return early(JsonResponse::too_many(wait));
        }
        // Ворота закрыты: запись ждёт до приёма тела, как у остальных маршрутов.
        if let Err(r) = self.gate_permit().await {
            return early(r);
        }
        let h = req.headers();
        let len = length(h);
        let octet = octet(h);
        let Some(_memory) = reserve(len, uploads::LIMIT) else {
            return early(crowded());
        };
        let (headers, at, addr) = (h.clone(), path.clone(), ip.clone());
        let admitted = readers
            .read(move |db| uploads::admit(db, &headers, &at, &addr))
            .await;
        if let Some(id) = key
            && let Err(e) = self.touch(id, req.headers()).await
        {
            return early(e);
        }
        let principal = match admitted {
            Ok(Ok(p)) => p,
            Ok(Err(r)) => return early(r),
            Err(e) => return early(e.response()),
        };
        if len.is_some_and(|n| n > uploads::LIMIT) {
            return after_body(req, error(413, TOO_LARGE)).await;
        }
        let bytes = match receive(req, uploads::LIMIT, len).await {
            Received::Bytes(b) => b,
            Received::TooLarge => return Some(reply(error(413, TOO_LARGE), false)),
            Received::Failed => return Some(reply(error(400, "Тело запроса не получено"), false)),
        };
        let wanted = kind.clone();
        let checked = readers
            .read(move |db| uploads::check(db, &principal, &wanted, id))
            .await;
        let author = match checked {
            Ok(Ok(author)) => author,
            Ok(Err(r)) => return Some(reply(r, false)),
            Err(_) => return Some(reply(error(500, SERVER_ERROR), false)),
        };
        if bytes.is_empty() || !octet {
            return Some(reply(error(400, uploads::EMPTY), false));
        }
        let h = req.headers();
        let Some(filename) =
            uploads::upload_name(uploads::header_text(h, "x-file-name").as_deref())
        else {
            return Some(reply(error(400, uploads::BAD_NAME), false));
        };
        let hint = uploads::header_text(h, "x-file-type");
        let Some(dir) = crm_core::maintenance::upload_dir() else {
            return Some(reply(error(500, SERVER_ERROR), false));
        };
        let file = match clean(bytes, hint.as_deref()).await {
            Ok(file) => file,
            Err(r) => return Some(reply(r, false)),
        };
        let (permit, mark) = match self.gate_permit().await {
            Ok(p) => p,
            Err(r) => return Some(reply(r, false)),
        };
        let mut response = store(writer, dir, author, filename, file).await;
        drop(permit);
        if let Some(mark) = mark {
            response
                .headers
                .entry("x-writing")
                .or_insert_with(|| mark.into());
        }
        Some(reply(response, false))
    }
}

// storeUpload: файл и превью на диск, затем строка и событие; ошибка строки убирает файлы.
async fn store(
    writer: crm_core::db::Writer,
    dir: PathBuf,
    author: uploads::Author,
    filename: String,
    file: Clean,
) -> JsonResponse {
    let (size, mime) = (file.body.len(), file.mime);
    let stored = match put(dir.clone(), file.body, file.preview).await {
        Ok(stored) => stored,
        Err(r) => return r,
    };
    let (name, s) = (filename.clone(), stored.clone());
    let result = writer
        .write(move |db, actor| {
            actor.set(author.user);
            uploads::insert(
                db,
                &uploads::Stored {
                    author: &author,
                    filename: &name,
                    mime: &mime,
                    size,
                    stored: &s,
                },
            )
        })
        .await;
    match result {
        Ok(file) => uploads::created(file, &filename, size),
        Err(e) => {
            discard(dir, stored).await;
            e.response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_company_disk_refuses_before_writing() {
        let dir = std::env::temp_dir().join(format!("crm-upload-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = || std::fs::read_dir(&dir).unwrap().count();
        // превью тоже занимает место
        let reserve = room::NEW;
        let refused = save(&dir, "a", b"file", Some(b"pre"), Some(reserve + 6)).unwrap_err();
        assert_eq!((refused.status, files()), (507, 0));
        assert!(save(&dir, "a", b"file", Some(b"pre"), Some(reserve + 7)).is_ok());
        assert_eq!(files(), 2);
        assert!(save(&dir, "b", b"file", None, None).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
