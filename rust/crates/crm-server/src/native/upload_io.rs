// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub(crate) fn random_hex(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("Случайные байты ОС");
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

// writeFileSync(path, bytes, { flag: 'wx', mode: 0o600 }); при нехватке места часть файла убирается.
pub(crate) fn write_new(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes));
    if let Err(e) = &result
        && matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT))
    {
        let _ = std::fs::remove_file(path);
    }
    result
}


// Ошибки диска в обработчике ошибок Express: ENOSPC и EDQUOT — 507, прочие — 500.
pub(super) fn disk_error(e: &std::io::Error) -> JsonResponse {
    if matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) {
        return no_space();
    }
    error(500, SERVER_ERROR)
}

fn no_space() -> JsonResponse {
    if room::company() {
        room::refusal(room::NEW)
    } else {
        error(507, "Не хватает места на диске сервера.")
    }
}

// Файл не займёт место, которое освободила база, поэтому нужно свободное место самого диска.
fn fits(need: usize, free: u64) -> bool {
    room::NEW + need as u64 <= free
}

pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok()
}


// Содержимое и тип файла для записи.
pub(crate) struct Clean {
    pub body: Vec<u8>,
    pub mime: String,
    pub preview: Option<Vec<u8>>,
}

// cleanUpload: картинка — по содержимому файла, а не по словам браузера.
pub(crate) async fn clean(bytes: Vec<u8>, hint: Option<&str>) -> Result<Clean, JsonResponse> {
    if picture::kind(&bytes).is_none() {
        return Ok(Clean {
            body: bytes,
            mime: uploads::plain_mime(hint),
            preview: None,
        });
    }
    match picture::clean(std::sync::Arc::new(bytes)).await {
        Ok(c) => Ok(Clean {
            body: c.buffer,
            mime: c.mime.to_owned(),
            preview: Some(c.preview),
        }),
        Err(picture::Failure::Busy) => {
            let mut r = error(429, picture::BUSY);
            r.headers.insert("retry-after", "5".into());
            Err(r)
        }
        Err(picture::Failure::Bad) => Err(error(400, uploads::BAD_IMAGE)),
    }
}

// Файл и превью на диск под случайным именем. Ответ — это имя.
pub(crate) async fn put(
    dir: PathBuf,
    body: Vec<u8>,
    preview: Option<Vec<u8>>,
) -> Result<String, JsonResponse> {
    let stored = random_hex(24);
    let name = stored.clone();
    let written = blocking(move || -> Result<(), JsonResponse> {
        save(&dir, &name, &body, preview.as_deref(), room::free(&dir))
    })
    .await;
    match written {
        Some(Ok(())) => Ok(stored),
        Some(Err(r)) => Err(r),
        None => Err(error(500, SERVER_ERROR)),
    }
}

// free — свободное место компании в облаке; без лимита компании его не считаем.
fn save(
    dir: &Path,
    name: &str,
    body: &[u8],
    preview: Option<&[u8]>,
    free: Option<u64>,
) -> Result<(), JsonResponse> {
    let need = body.len() + preview.map_or(0, <[u8]>::len);
    if free.is_some_and(|free| !fits(need, free)) {
        return Err(no_space());
    }
    write_new(&dir.join(name), body).map_err(|e| disk_error(&e))?;
    // Превью необязательно: не записалось — сделается при показе.
    if let Some(p) = preview {
        let _ = write_new(&dir.join(format!("{name}.preview.jpg")), p);
    }
    Ok(())
}

// Строка не записалась: файл и превью не нужны.
pub(crate) async fn discard(dir: PathBuf, stored: String) {
    let _ = blocking(move || {
        let _ = std::fs::remove_file(dir.join(&stored));
        let _ = std::fs::remove_file(dir.join(format!("{stored}.preview.jpg")));
    })
    .await;
}
