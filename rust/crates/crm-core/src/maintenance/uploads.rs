// CRM 67 — изменённая версия today CRM, 2027-01-01.
use std::{env, path::PathBuf};
// Папка загрузок: UPLOAD_DIR или data/uploads от каталога запуска, как путь к базе в db.rs.
fn upload_path() -> std::io::Result<PathBuf> {
    let dir = env::var_os("UPLOAD_DIR")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "data/uploads".into());
    std::path::absolute(PathBuf::from(dir))
}

pub fn upload_dir() -> Option<PathBuf> {
    upload_path().ok().filter(|p| p.is_dir())
}

/// При запуске: на новой установке папки ещё нет.
pub fn create_upload_dir() -> std::io::Result<()> {
    std::fs::create_dir_all(upload_path()?)
}
