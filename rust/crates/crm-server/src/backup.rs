// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Offline CRM backups. Run on a stopped installation with a trusted archive.
use crate::Result;
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};
use url::Url;

const DUMP: &str = "crm67.dump";
const MANIFEST: &str = "crm67-sha256.json";

fn client(exe: &str) -> Result<Command> {
    let mut url = Url::parse(&env::var("CRM67_DATABASE_URL")?)?;
    if !matches!(url.scheme(), "postgres" | "postgresql")
        || url.path().trim_matches('/').is_empty()
        || url.query_pairs().any(|(k, _)| {
            !matches!(
                k.as_ref(),
                "host"
                    | "port"
                    | "sslmode"
                    | "sslrootcert"
                    | "sslcert"
                    | "sslkey"
                    | "connect_timeout"
            )
        })
    {
        return Err("Проверьте адрес PostgreSQL и параметры подключения".into());
    }
    let mut cmd = Command::new(exe);
    cmd.env_remove("CRM67_DATABASE_URL")
        .env_remove("PGSERVICE")
        .arg("--no-password");
    if let Some(raw) = url.password() {
        cmd.env(
            "PGPASSWORD",
            percent_decode_str(raw).decode_utf8()?.as_ref(),
        );
        url.set_password(None)
            .map_err(|_| "Проверьте адрес PostgreSQL")?;
    }
    cmd.arg("--dbname").arg(url.as_str());
    Ok(cmd)
}
fn check_db(empty: bool) -> Result<()> {
    let sql = if empty {
        "SELECT NOT EXISTS(SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname <> 'information_schema')"
    } else {
        "SELECT to_regclass('public._sqlx_migrations') IS NOT NULL AND to_regclass('public.users') IS NOT NULL AND to_regclass('public.attachments') IS NOT NULL"
    };
    let out = client("psql")?
        .args(["-XAtq", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()?;
    if !out.status.success() {
        return Err("Не удалось проверить базу PostgreSQL".into());
    }
    if out.stdout != b"t\n" {
        return Err(if empty {
            "Для восстановления нужна пустая база"
        } else {
            "Не найдена схема CRM 67"
        }
        .into());
    }
    Ok(())
}
fn digest(p: &Path) -> Result<String> {
    if !p.symlink_metadata()?.is_file() {
        return Err("Ожидается обычный файл".into());
    }
    let mut input = File::open(p)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn directory(p: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(p)?;
    Ok(())
}
fn visit(
    root: &Path,
    rel: &Path,
    to: Option<&Path>,
    files: &mut BTreeMap<String, String>,
) -> Result<()> {
    let dir = root.join(rel);
    if !dir.symlink_metadata()?.is_dir() {
        return Err("Каталог вложений недоступен".into());
    }
    if let Some(dst) = to {
        directory(&dst.join(rel))?
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = rel.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            visit(root, &path, to, files)?;
            continue;
        }
        if !entry.file_type()?.is_file() {
            return Err("В каталоге вложений есть ссылка или специальный файл".into());
        }
        let mut file = entry.path();
        if let Some(dst) = to {
            let target = dst.join(&path);
            fs::copy(&file, &target)?;
            file = target;
        }
        files.insert(
            format!("uploads/{}", path.to_str().ok_or("Недопустимое имя файла")?),
            digest(&file)?,
        );
    }
    Ok(())
}
fn contents(dir: &Path) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    files.insert(DUMP.to_string(), digest(&dir.join(DUMP))?);
    visit(&dir.join("uploads"), Path::new(""), None, &mut files)?;
    Ok(files)
}
fn verify(dir: &Path) -> Result<()> {
    let expected: BTreeMap<String, String> =
        serde_json::from_reader(File::open(dir.join(MANIFEST))?)?;
    if expected != contents(dir)? {
        return Err("Контрольные суммы копии не совпадают".into());
    }
    if !Command::new("pg_restore")
        .args(["--file", "/dev/null"])
        .arg(dir.join(DUMP))
        .status()?
        .success()
    {
        return Err("Не удалось прочитать архив PostgreSQL".into());
    }
    Ok(())
}
fn create(parent: &Path, uploads: &Path) -> Result<()> {
    check_db(false)?;
    let source = uploads.canonicalize()?;
    fs::create_dir_all(parent)?;
    if parent.canonicalize()?.starts_with(&source) {
        return Err("Выберите каталог вне вложений".into());
    }
    let dir = parent.join(format!("crm67-{}", crm_core::auth::session_token()?));
    directory(&dir)?;
    let dump = dir.join(DUMP);
    if !client("pg_dump")?
        .args(["--format=custom", "--no-owner", "--no-acl", "--file"])
        .arg(&dump)
        .status()?
        .success()
    {
        return Err("Не удалось создать архив PostgreSQL".into());
    }
    let mut files = BTreeMap::new();
    files.insert(DUMP.to_string(), digest(&dump)?);
    visit(
        &source,
        Path::new(""),
        Some(&dir.join("uploads")),
        &mut files,
    )?;
    fs::write(dir.join(MANIFEST), serde_json::to_vec_pretty(&files)?)?;
    verify(&dir)?;
    println!("{}", dir.display());
    Ok(())
}
fn restore(dir: &Path, uploads: &Path) -> Result<()> {
    verify(dir)?;
    check_db(true)?;
    if uploads.try_exists()?
        && (!uploads.symlink_metadata()?.is_dir() || fs::read_dir(uploads)?.next().is_some())
    {
        return Err("Для восстановления нужен пустой каталог вложений".into());
    }
    let parent = uploads.parent().ok_or("Укажите каталог вложений")?;
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".restore-{}", crm_core::auth::session_token()?));
    let mut copied = BTreeMap::new();
    visit(
        &dir.join("uploads"),
        Path::new(""),
        Some(&staging),
        &mut copied,
    )?;
    if !client("pg_restore")?
        .args(["--single-transaction", "--no-owner", "--no-acl"])
        .arg(dir.join(DUMP))
        .status()?
        .success()
    {
        return Err("Не удалось восстановить PostgreSQL".into());
    }
    fs::rename(&staging, uploads).map_err(|e| {
        io::Error::other(format!(
            "База восстановлена, вложения находятся в {}: {e}",
            staging.display()
        ))
    })?;
    Ok(())
}
pub fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(2).collect();
    let uploads = env::var_os("UPLOAD_DIR")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "data/uploads".into());
    let uploads = std::path::absolute(PathBuf::from(uploads))?;
    match args.as_slice() {
        [op] if op == "create" => create(Path::new("backups"), &uploads),
        [op, path] if op == "create" => create(Path::new(path), &uploads),
        [op, path] if op == "verify" => verify(Path::new(path)),
        [op, path] if op == "restore" => restore(Path::new(path), &uploads),
        _ => Err("backup create [directory] | verify <copy> | restore <copy>".into()),
    }
}
