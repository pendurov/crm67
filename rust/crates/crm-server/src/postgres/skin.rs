// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crate::{
    native::upload::{random_hex, write_new},
    picture,
};
use crm_core::{maintenance::upload_dir, skins};
use std::{
    collections::HashSet,
    io::Read,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

static UPLOADING: LazyLock<Mutex<HashSet<i64>>> = LazyLock::new(Mutex::default);
struct Uploading(i64);
impl Drop for Uploading {
    fn drop(&mut self) {
        UPLOADING.lock().unwrap().remove(&self.0);
    }
}

fn directory(user: i64) -> Result<PathBuf> {
    Ok(upload_dir()
        .ok_or("Нет каталога")?
        .join("skins")
        .join(user.to_string()))
}
fn stored(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|c| c.is_ascii_hexdigit())
}
pub(super) async fn file(db: &Accounts, h: &HeaderMap, name: &str) -> Result<Response> {
    let mime = if skins::image_name(name) {
        "image/png"
    } else if skins::backdrop_name(name) {
        "image/jpeg"
    } else {
        return Err("Запись не найдена".into());
    };
    let (user, file) = db.skin_file(h, name).await?;
    if !stored(&file) {
        return Err("Запись не найдена".into());
    }
    let path = directory(user)?.join(file);
    let data = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        if !f.metadata()?.is_file() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut out = Vec::new();
        f.take(skins::BODY_MAX as u64 + 1).read_to_end(&mut out)?;
        Ok(out)
    })
    .await?
    .map_err(|_| "Запись не найдена")?;
    if data.len() > skins::BODY_MAX {
        return Err("Запись не найдена".into());
    }
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "sandbox"),
        ],
        data,
    )
        .into_response())
}

async fn remove(dir: PathBuf, files: Value) {
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(map) = files.as_object() {
            for file in map.values().filter_map(Value::as_str).filter(|s| stored(s)) {
                let _ = std::fs::remove_file(dir.join(file));
            }
        }
    })
    .await;
}

pub(super) async fn save(
    db: &Accounts,
    h: &HeaderMap,
    method: &Method,
    body: axum::body::Body,
) -> Result<Response> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let user = db.skin_user(h, method).await?;
    let dir = directory(user)?;
    let Ok(_slot) = SLOTS.try_acquire() else {
        return Ok(error(429, skins::BUSY));
    };
    if !UPLOADING.lock().unwrap().insert(user) {
        return Ok(error(429, skins::BUSY));
    }
    let _uploading = Uploading(user);
    let mut files = json!({});
    if method == Method::DELETE {
        let old = db.replace_skin(h, user, None, &files).await?;
        remove(dir, old).await;
        return Ok(ok(json!({"skin":null})));
    }
    if !h
        .get(header::CONTENT_TYPE)
        .and_then(|s| s.to_str().ok())
        .is_some_and(|v| v.split(';').next() == Some("application/octet-stream"))
    {
        return Ok(error(400, skins::BAD_IMAGE));
    }
    let Ok(Ok(data)) =
        tokio::time::timeout(Duration::from_secs(60), to_bytes(body, skins::BODY_MAX)).await
    else {
        return Ok(error(413, skins::TOO_LARGE));
    };
    let bundle = match skins::read(&data) {
        skins::Read::Bundle(b) => b,
        skins::Read::Bad(msg) => return Ok(error(400, &msg)),
    };
    for (name, range) in bundle.files {
        let want = if skins::image_name(&name) {
            "image/png"
        } else {
            "image/jpeg"
        };
        let clean = match picture::clean(Arc::new(data[range].to_vec())).await {
            Ok(clean) if clean.mime == want => clean,
            Err(picture::Failure::Busy) => {
                remove(dir, files).await;
                return Ok(error(429, picture::BUSY));
            }
            _ => {
                remove(dir, files).await;
                return Ok(error(400, skins::BAD_IMAGE));
            }
        };
        let file = random_hex(16);
        let path = dir.join(&file);
        let folder = dir.clone();
        if tokio::task::spawn_blocking(move || {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)?;
            write_new(&path, &clean.buffer)
        })
        .await?
        .is_err()
        {
            remove(dir, files).await;
            return Ok(error(400, skins::BAD_IMAGE));
        }
        files[name] = json!(file);
    }
    let old = db.replace_skin(h, user, Some(&bundle.skin), &files).await?;
    remove(dir, old).await;
    Ok(ok(json!({"skin":bundle.skin})))
}

// Managed instances clean up interrupted uploads without exposing a maintenance route.
pub(super) async fn sweep(db: &Accounts) -> Result<()> {
    let Some(dir) = upload_dir() else {
        return Ok(());
    };
    let root = dir.join("skins");
    let mut keep = HashMap::new();
    for (user, raw) in db.skin_inventory().await? {
        let files: HashMap<String, String> = serde_json::from_str(&raw)?;
        keep.insert(user, files.into_values().collect::<HashSet<_>>());
    }
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::fs;
        let Ok(meta) = root.symlink_metadata() else {
            return Ok(());
        };
        if !meta.is_dir() {
            return Ok(());
        }
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let Ok(user) = entry.file_name().to_string_lossy().parse::<i64>() else {
                continue;
            };
            if user <= 0
                || entry.file_name() != std::ffi::OsStr::new(&user.to_string())
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            let folder = entry.path();
            let files = keep.get(&user);
            for item in fs::read_dir(&folder)? {
                let item = item?;
                if !item.file_type()?.is_file()
                    || files.is_some_and(|set| {
                        set.contains(item.file_name().to_string_lossy().as_ref())
                    })
                {
                    continue;
                }
                if item
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age >= Duration::from_secs(86400))
                {
                    fs::remove_file(item.path())?;
                }
            }
            if files.is_none() && fs::read_dir(&folder)?.next().is_none() {
                fs::remove_dir(&folder)?;
            }
        }
        Ok(())
    })
    .await??;
    Ok(())
}
