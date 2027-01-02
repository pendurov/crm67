// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

pub(super) async fn pending(
    r: &mut Request,
    model: &amo::Model,
    contacts: &BTreeSet<&str>,
    companies: &BTreeSet<&str>,
    deals: &BTreeSet<&str>,
) -> Result<Vec<String>> {
    if model.files.is_empty() {
        return Ok(vec![]);
    }
    let existing: BTreeSet<String> = query_scalar::<_, String>(
        "SELECT src_id FROM migration_map WHERE kind='note' AND src_id=ANY($1)",
    )
    .bind(model.files.keys().collect::<Vec<_>>())
    .fetch_all(&mut *r.tx)
    .await?
    .into_iter()
    .collect();
    let mut keys = vec![];
    for (key, file) in &model.files {
        let targets = match file.kind.as_str() {
            "deal" => deals,
            "contact" => contacts,
            "company" => companies,
            _ => return Err(BAD.into()),
        };
        if !existing.contains(key) && targets.contains(file.target.as_str()) {
            keys.push(key.clone())
        }
    }
    Ok(keys)
}

#[derive(Default)]
pub(super) struct Saved {
    pub names: BTreeMap<String, String>,
    paths: Vec<PathBuf>,
}
impl Saved {
    pub fn keep(&mut self) {
        self.paths.clear();
    }
}
impl Drop for Saved {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}
pub(super) async fn prepare(model: &amo::Model, plan: &Value) -> Result<Saved> {
    let Some(keys) = plan["attachments"].as_array() else {
        return Ok(Saved::default());
    };
    let mut pending = Vec::new();
    for key in keys {
        let key = key.as_str().ok_or(BAD)?;
        let file = model.files.get(key).ok_or(STALE)?;
        pending.push((key.to_owned(), file.bytes, file.body.clone()));
    }
    tokio::task::spawn_blocking(move || -> Result<Saved> {
        let dir = crm_core::maintenance::upload_dir().ok_or("Нет каталога")?;
        let mut saved = Saved::default();
        for (key, size, body) in pending {
            let bytes = BASE64_STANDARD.decode(body)?;
            if size == 0 || size != bytes.len() || size > crm_core::uploads::LIMIT {
                return Err(BAD.into());
            }
            if crm_core::room::free(&dir).is_some_and(|n| n < crm_core::room::NEW + size as u64) {
                return Err("Не хватает места на диске сервера.".into());
            }
            let mut raw = [0u8; 24];
            getrandom::fill(&mut raw).map_err(|_| BAD)?;
            let name: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            let path = dir.join(&name);
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            saved.paths.push(path);
            out.write_all(&bytes)?;
            out.sync_all()?;
            saved.names.insert(key, name);
        }
        Ok(saved)
    })
    .await?
}
