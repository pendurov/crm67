// CRM 67 — изменённая версия today CRM, 2027-01-01.
// Чтение диска — вне потока сервера.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

// Ответ send с обработкой ошибки: обратный вызов маршрута (404 со своим текстом)
// или общий обработчик Express (500 «Ошибка сервера»).
async fn send_file(
    path: PathBuf,
    options: Options,
    h: HeaderMap,
    req: &HeaderMap,
    head: bool,
    on_error: (u16, &'static str),
) -> Response {
    let req = req.clone();
    let preset = h.clone();
    match blocking(move || send::file(&path, &options, h, &req, head)).await {
        Some(Ok(res)) => res,
        Some(Err(send::Failed(h))) => fail(on_error.0, on_error.1, h, head),
        None => fail(on_error.0, on_error.1, preset, head),
    }
}

// --- превью фото от клиента ---
// Первый показ скачивает оригинал (до 15 МБ в память, свой предел на всю CRM:
// 4 скачивания разом, остальные ждут до 20 с), считает превью и кладёт его в
// <UPLOAD_DIR>/comms-previews/<запись>-<n>-<отпечаток>.jpg. Несколько первых показов
// одного фото разом — один запрос к сервису. Дальше — с диска.

const SOURCE_MAX: u64 = 15 * 1024 * 1024;
const DOWNLOADS: usize = 4;
const QUEUE_MAX: usize = 200;
const WAIT: Duration = Duration::from_secs(20);
// Скачивание оригинала целиком: место не держится минутами.
const DOWNLOAD: Duration = Duration::from_secs(60);
const BUSY_PREVIEW: &str = "Сервер занят подготовкой превью, повторите";

#[derive(Clone)]
struct Refused(u16, &'static str, bool);

type Job = Shared<Pin<Box<dyn Future<Output = Result<(), Refused>> + Send>>>;
static JOBS: LazyLock<Mutex<HashMap<PathBuf, Job>>> = LazyLock::new(Mutex::default);

struct Downloads {
    slots: std::sync::Arc<tokio::sync::Semaphore>,
    waiting: std::sync::atomic::AtomicUsize,
}
static DOWNLOAD_SLOTS: LazyLock<Downloads> = LazyLock::new(|| Downloads {
    slots: std::sync::Arc::new(tokio::sync::Semaphore::new(DOWNLOADS)),
    waiting: std::sync::atomic::AtomicUsize::new(0),
});

// takePreviewSlot: сразу, если свободно, иначе очередь до WAIT, дальше 503.
async fn download_slot() -> Result<tokio::sync::OwnedSemaphorePermit, Refused> {
    use std::sync::atomic::Ordering::AcqRel;
    let busy = Refused(503, BUSY_PREVIEW, true);
    let d = &*DOWNLOAD_SLOTS;
    if let Ok(permit) = d.slots.clone().try_acquire_owned() {
        return Ok(permit);
    }
    if d.waiting.fetch_add(1, AcqRel) >= QUEUE_MAX {
        d.waiting.fetch_sub(1, AcqRel);
        return Err(busy);
    }
    let got = tokio::time::timeout(WAIT, d.slots.clone().acquire_owned()).await;
    d.waiting.fetch_sub(1, AcqRel);
    match got {
        Ok(Ok(permit)) => Ok(permit),
        _ => Err(busy),
    }
}

// smallOriginal: оригинал в память, не больше SOURCE_MAX.
async fn small_original(raw: String) -> Result<Vec<u8>, Refused> {
    let _permit = download_slot().await?;
    let unavailable = Refused(502, relay::UNAVAILABLE, false);
    let late = Refused(504, relay::LATE, false);
    let no_preview = Refused(404, NO_PREVIEW, false);
    let work = async {
        let mut upstream = match relay::open(&raw, None).await {
            Ok(u) => u,
            Err(relay::Refused::Late) => return Err(late.clone()),
            Err(relay::Refused::Unavailable) => return Err(unavailable.clone()),
        };
        let status = upstream.status;
        let length = upstream
            .headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(crm_core::query::number);
        if status != 200 || length.is_some_and(|n| n.is_finite() && n > SOURCE_MAX as f64) {
            return Err(if matches!(status, 200 | 404 | 410) {
                no_preview.clone()
            } else {
                unavailable.clone()
            });
        }
        let mut data = Vec::new();
        loop {
            match tokio::time::timeout(relay::OUTBOUND, relay::chunk(&mut upstream.body)).await {
                Ok(None) => return Ok(data),
                Ok(Some(Ok(part))) => {
                    if (data.len() + part.len()) as u64 > SOURCE_MAX {
                        return Err(no_preview.clone());
                    }
                    data.extend_from_slice(&part);
                }
                Ok(Some(Err(()))) => return Err(unavailable.clone()),
                Err(_) => return Err(late.clone()),
            }
        }
    };
    // Срок скачивания обрывает запрос, как AbortController в Node: это 502.
    tokio::time::timeout(DOWNLOAD, work)
        .await
        .unwrap_or(Err(unavailable))
}

// savePreview: сначала во временный файл, потом переименование — соседний
// запрос не прочтёт половину файла.
async fn save_preview(raw: String, path: PathBuf) -> Result<(), Refused> {
    let source = small_original(raw).await?;
    let jpeg = match image::make_preview(source).await {
        Ok(jpeg) => jpeg,
        Err(image::Failure::Busy) => return Err(Refused(429, image::BUSY, true)),
        Err(image::Failure::Bad) => return Err(Refused(404, NO_PREVIEW, false)),
    };
    let saved = blocking(move || -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let mut temporary = path.clone().into_os_string();
        temporary.push(format!(".{}.{stamp}.tmp", std::process::id()));
        let temporary = PathBuf::from(temporary);
        write_private(&temporary, &jpeg)?;
        std::fs::rename(&temporary, &path)
    })
    .await;
    match saved {
        Some(Ok(())) => Ok(()),
        // Ошибка записи у Node уходит общему обработчику.
        _ => Err(Refused(500, SERVER_ERROR, false)),
    }
}

fn fingerprint(url: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(url.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn comms_preview(
    uploads: &Path,
    url: String,
    id: i64,
    n: usize,
    req: &HeaderMap,
    head: bool,
) -> Response {
    let path = uploads
        .join("comms-previews")
        .join(format!("{id}-{n}-{}.jpg", fingerprint(&url)));
    let exists = {
        let p = path.clone();
        blocking(move || p.exists()).await.unwrap_or(false)
    };
    if !exists {
        let job = {
            let mut jobs = JOBS.lock().unwrap();
            jobs.entry(path.clone())
                .or_insert_with(|| {
                    // Работа идёт до конца и без ждущих: её результат нужен следующему показу.
                    // Запись снимается самой работой: при уходе всех ждущих она не застрянет.
                    let (key, target) = (path.clone(), path.clone());
                    let task = tokio::spawn(async move {
                        let result = save_preview(url, target).await;
                        JOBS.lock().unwrap().remove(&key);
                        result
                    });
                    async move { task.await.unwrap_or(Err(Refused(500, SERVER_ERROR, false))) }
                        .boxed()
                        .shared()
                })
                .clone()
        };
        if let Err(Refused(status, text, retry)) = job.await {
            let mut h = send::base();
            if retry {
                set(&mut h, RETRY_AFTER, relay::RETRY_AFTER);
            }
            return fail(status, text, h, head);
        }
    }
    let mut h = send::base();
    set(&mut h, CONTENT_TYPE, "image/jpeg");
    set(&mut h, CONTENT_SECURITY_POLICY, SANDBOX);
    set(&mut h, X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(&mut h, CACHE_CONTROL, PRIVATE);
    let options = Options {
        last_modified: true,
        deny_dots: true,
        disposition: None,
    };
    send_file(path, options, h, req, head, (404, NOT_FOUND_FILE)).await
}

// writeFileSync с mode 0o600: права у нового файла, существующий перезаписывается.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(data)
}
