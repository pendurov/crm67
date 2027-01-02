// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use crate::migration::{
    amo_client,
    amo_export::{Files, Options},
    bitrix_client,
    error::{Cancel, Error},
    snapshot,
    source::Source,
};
use std::{collections::BTreeSet, os::unix::fs::DirBuilderExt, path::PathBuf};
use tokio::sync::Mutex;

const STALE: &str = "Состояние переезда изменилось";
const RENEW: &str = "/api/migration/token";
const EXPIRED: &str = "Подключение истекло. Обновите подключение и повторите построение плана";
struct Session {
    job: i64,
    source: Arc<Source>,
    cancel: Cancel,
}
#[derive(Default)]
pub(super) struct Direct {
    current: Arc<Mutex<Option<Session>>>,
    export: Mutex<()>,
}
struct Scratch(PathBuf);
impl Scratch {
    fn create() -> Result<Self> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "Нет каталога")?;
        let path =
            std::env::temp_dir().join(format!("crm67-import-{:032x}", u128::from_le_bytes(random)));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn refused(e: Error) -> Response {
    match e {
        Error::Source(f) if f.too_big => {
            error(413, "Проверьте объём выгрузки. Выберите меньше воронок")
        }
        Error::Source(f) if f.text == "Вложения" => error(
            422,
            "Не удалось получить вложения. Повторите попытку или выберите перенос без файлов",
        ),
        Error::BadUrl(_) | Error::BadToken => error(400, "Проверьте адрес и данные подключения"),
        Error::Auth { .. } => error(400, "Проверьте права доступа и данные подключения"),
        _ => error(
            502,
            "Не удалось получить данные из другой CRM. Повторите попытку",
        ),
    }
}
fn credentials(b: &Value) -> std::result::Result<(String, &str), Error> {
    let bitrix = match b.get("source").and_then(Value::as_str) {
        Some("bitrix24") => true,
        Some("amo") => false,
        None if b.get("source").is_none() => false,
        _ => return Err(Error::BadToken),
    };
    let secret = b[if bitrix { "webhook" } else { "token" }]
        .as_str()
        .unwrap_or_default()
        .trim();
    if !amo_client::token_text(secret) {
        return Err(Error::BadToken);
    }
    let url = if bitrix {
        bitrix_client::webhook_origin(secret)?
    } else {
        amo_client::account_url(b["url"].as_str().unwrap_or_default())?
    };
    Ok((url, secret))
}

impl Direct {
    async fn connect(&self, db: &Accounts, h: &HeaderMap, b: &Value) -> Result<Response> {
        db.direct_access(h).await?;
        let (url, token) = match credentials(b) {
            Ok(c) => c,
            Err(e) => return Ok(refused(e)),
        };
        let Ok(_slot) = self.export.try_lock() else {
            return Ok(error(409, "Уже идёт загрузка"));
        };
        let cancel = Cancel::default().until(Duration::from_secs(3600));
        let source = match Source::new(&url, token, None, cancel.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(refused(e)),
        };
        let mut overview =
            match tokio::time::timeout(Duration::from_secs(90), source.overview()).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => return Ok(refused(e)),
                Err(_) => {
                    return Ok(error(
                        504,
                        "Не удалось получить данные из другой CRM. Повторите попытку",
                    ));
                }
            };
        for u in overview["users"]
            .as_array_mut()
            .ok_or("Проверьте данные сотрудников")?
        {
            if u["id"].is_number() {
                u["id"] = Value::String(u["id"].to_string())
            }
        }
        overview["direct"] = json!(true);
        let mut guard = self.current.lock().await;
        let view = db.remote_source(h, &url, overview).await?;
        let job = view["id"].as_i64().ok_or("Состояние переезда изменилось")?;
        self.install(&mut guard, job, source, cancel);
        Ok(reply(201, view))
    }

    fn install(&self, guard: &mut Option<Session>, job: i64, source: Source, cancel: Cancel) {
        let source = Arc::new(source);
        let expires = Arc::downgrade(&source);
        if let Some(old) = guard.replace(Session {
            job,
            source,
            cancel,
        }) {
            old.cancel.cancel();
        }
        let current = Arc::downgrade(&self.current);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            if let Some(state) = current.upgrade() {
                let mut guard = state.lock().await;
                // The same job may have renewed its credentials while this timer slept.
                if guard
                    .as_ref()
                    .is_some_and(|s| expires.ptr_eq(&Arc::downgrade(&s.source)))
                    && let Some(s) = guard.take()
                {
                    s.cancel.cancel();
                }
            }
        });
    }

    async fn renew(&self, db: &Accounts, h: &HeaderMap, b: &Value) -> Result<Response> {
        let Ok(_slot) = self.export.try_lock() else {
            return Ok(error(409, "Уже идёт загрузка"));
        };
        let Some(job) = db.remote_job(h, &Method::POST, RENEW).await? else {
            return Ok(error(409, STALE));
        };
        if job["id"] != b["jobId"] || job["accountUrl"] != b["accountUrl"] {
            return Ok(error(409, STALE));
        }
        let url = job["accountUrl"].as_str().ok_or(STALE)?;
        let secret = b["token"].as_str().unwrap_or_default().trim();
        if !amo_client::token_text(secret) {
            return Ok(refused(Error::BadToken));
        }
        if job["source"] == "bitrix24"
            && bitrix_client::webhook_origin(secret).as_deref().ok() != Some(url)
        {
            return Ok(error(400, "Нужен вебхук того же портала Битрикс24"));
        }
        let cancel = Cancel::default().until(Duration::from_secs(3600));
        let source = match Source::new(url, secret, None, cancel.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(refused(e)),
        };
        self.check_and_install(db, h, job, source, cancel).await
    }

    async fn check_and_install(
        &self,
        db: &Accounts,
        h: &HeaderMap,
        job: Value,
        source: Source,
        cancel: Cancel,
    ) -> Result<Response> {
        match tokio::time::timeout(Duration::from_secs(90), source.check()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Ok(refused(e)),
            Err(_) => {
                return Ok(error(
                    504,
                    "Не удалось получить данные из другой CRM. Повторите попытку",
                ));
            }
        }
        let mut guard = self.current.lock().await;
        if db.remote_job(h, &Method::POST, RENEW).await?.as_ref() != Some(&job) {
            return Ok(error(409, STALE));
        }
        self.install(&mut guard, job["id"].as_i64().ok_or(STALE)?, source, cancel);
        Ok(ok(job))
    }
    pub(super) async fn handle(
        &self,
        db: &Accounts,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        b: &Value,
    ) -> Result<Option<Response>> {
        if m == Method::GET && path == "/api/migration" {
            if h.contains_key(header::AUTHORIZATION) {
                return Err("Нет прав".into());
            }
            let read = Declaration::signed_in().with_handler(());
            let mut view = db
                .request(h, m, path, "local", &read)
                .await?
                .migration_view(&[])
                .await?;
            if view["overview"]["direct"] == true {
                view["needsToken"] = json!(
                    !self
                        .current
                        .lock()
                        .await
                        .as_ref()
                        .is_some_and(|s| view["id"] == s.job && s.cancel.check().is_ok())
                );
            }
            return Ok(Some(ok(view)));
        }
        if m == Method::POST {
            match path {
                RENEW => return self.renew(db, h, b).await.map(Some),
                "/api/migration/connect" => return self.connect(db, h, b).await.map(Some),
                "/api/migration/start" | "/api/migration/cancel" => {
                    let view = db.relocation(h, m, path, b, None).await?;
                    if let Some(job) = view["id"].as_i64() {
                        forget(&self.current, job).await
                    }
                    return Ok(Some(ok(view)));
                }
                "/api/migration/plan" => {}
                _ => return Ok(None),
            }
        } else if !(m == Method::GET
            && path.starts_with("/api/migration/pipelines/")
            && path.ends_with("/count"))
        {
            return Ok(None);
        }
        let Some(job) = db.remote_job(h, m, path).await? else {
            return Ok(None);
        };
        let src = self
            .current
            .lock()
            .await
            .as_ref()
            .filter(|s| job["id"] == s.job)
            .map(|s| s.source.clone());
        if m == Method::GET {
            let Some(src) = src else {
                return Ok(Some(error(409, EXPIRED)));
            };
            let id = path
                .trim_start_matches("/api/migration/pipelines/")
                .trim_end_matches("/count")
                .parse::<i64>()
                .map_err(|_| "Запись не найдена")?;
            if !job["overview"]["pipelines"]
                .as_array()
                .is_some_and(|ps| ps.iter().any(|p| p["id"] == id))
            {
                return Err("Запись не найдена".into());
            }
            return Ok(Some(match src.count(id).await {
                Ok(n) => ok(json!({"id":id,"count":n})),
                Err(e) => refused(e),
            }));
        }
        let Ok(_slot) = self.export.try_lock() else {
            return Ok(Some(error(409, "Уже идёт загрузка")));
        };
        let bytes = match download(src.as_deref(), &job, db, h).await {
            Ok(v) => v,
            Err(e) if e.to_string() == EXPIRED => return Ok(Some(error(409, EXPIRED))),
            Err(e) => match e.downcast::<Error>() {
                Ok(e) => return Ok(Some(refused(*e))),
                Err(e) => return Err(e),
            },
        };
        Ok(Some(ok(db
            .relocation(h, m, path, b, Some((job, bytes)))
            .await?)))
    }
}
async fn forget(current: &Mutex<Option<Session>>, job: i64) {
    let mut guard = current.lock().await;
    if guard.as_ref().is_some_and(|s| s.job == job)
        && let Some(s) = guard.take()
    {
        s.cancel.cancel();
    }
}
// Only retain sanitized bytes, never the temporary provider download links.
async fn collect_files(
    model: &mut crm_core::migration_csv::Model,
    work: &Scratch,
    summary: &Value,
    size: &mut u64,
) -> crate::migration::error::Result<()> {
    use crate::migration::js;
    use base64::prelude::{BASE64_STANDARD, Engine as _};
    use crm_core::migration_csv::{MAX_BYTES, RemoteFile};
    if summary["files_failed"].as_u64().unwrap_or_default() > 0 {
        return Err(Error::source("Вложения"));
    }
    if summary["files"] == 0 {
        return Ok(());
    }
    let mut matched = 0;
    let notes = work.0.join("notes.json");
    if tokio::fs::metadata(&notes).await?.len() > MAX_BYTES {
        return Err(Error::too_big("Вложения"));
    }
    let data: Value = serde_json::from_slice(&tokio::fs::read(notes).await?)
        .map_err(|_| Error::source("Вложения"))?;
    for (entity, kind) in [
        ("leads", "deal"),
        ("contacts", "contact"),
        ("companies", "company"),
    ] {
        for note in data[entity]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["note_type"] == "attachment")
        {
            let id = js::string(&note["id"]);
            if !js::digits(&id) {
                return Err(Error::source("Вложения"));
            }
            let key = format!("{kind}:file:{id}");
            let path = work.0.join("files").join(&id);
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 || meta.len() > crm_core::uploads::LIMIT as u64 {
                return Err(Error::source("Вложения"));
            }
            matched += 1;
            if model.files.contains_key(&key) {
                continue;
            }
            let params = &note["params"];
            let name = ["original_name", "file_name"]
                .into_iter()
                .filter_map(|k| params[k].as_str())
                .find_map(|s| crm_core::uploads::upload_name(Some(&js::encode(s))))
                .unwrap_or_else(|| format!("file-{id}"));
            let file = crate::native::upload::clean(tokio::fs::read(path).await?, None)
                .await
                .map_err(|_| Error::source("Вложения"))?;
            let bytes = file.body.len();
            *size += (bytes as u64).div_ceil(3) * 4;
            if *size > MAX_BYTES || bytes > crm_core::uploads::LIMIT {
                return Err(Error::too_big("Вложения"));
            }
            model.files.insert(
                key,
                RemoteFile {
                    kind: kind.into(),
                    target: js::string(&note["entity_id"]),
                    name,
                    mime: file.mime,
                    bytes,
                    body: BASE64_STANDARD.encode(file.body),
                    author: (!note["created_by"].is_null())
                        .then(|| js::string(&note["created_by"])),
                    created: note["created_at"]
                        .as_i64()
                        .filter(|s| (1..=253402300799).contains(s)),
                },
            );
        }
    }
    if summary["files"] != matched {
        return Err(Error::source("Вложения"));
    }
    Ok(())
}
fn read_export(
    work: &Scratch,
    origin: &str,
    loose: bool,
    size: &mut u64,
) -> crate::migration::error::Result<Value> {
    use crm_core::migration_csv::MAX_BYTES;
    let mut data = json!({});
    for name in [
        "pipeline",
        "account",
        "custom_fields",
        "leads",
        "contacts",
        "companies",
        "notes",
        "tasks",
        "events",
    ] {
        if loose && matches!(name, "pipeline" | "leads" | "events") {
            continue;
        }
        if name == "events" && origin.contains(".bitrix24.") {
            continue;
        }
        let path = work.0.join(format!("{name}.json"));
        *size += path.metadata()?.len();
        if *size > MAX_BYTES {
            return Err(Error::too_big("Выгрузка"));
        }
        data[name] = serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|_| Error::source("Формат выгрузки"))?;
    }

    Ok(data)
}
async fn download(
    source: Option<&Source>,
    job: &Value,
    db: &Accounts,
    h: &HeaderMap,
) -> Result<Vec<u8>> {
    use crm_core::migration_csv::Model;
    let (bytes, mut size) = db.remote_checkpoint(h, job, None).await?;
    let resume =
        tokio::task::spawn_blocking(move || serde_json::from_slice::<Option<Model>>(&bytes))
            .await??;
    let mut model = resume.unwrap_or_else(|| Model {
        files: Default::default(),
        activity: Default::default(),
        loose: None,
        pipelines: vec![],
        users: vec![],
        repeated: 0,
        no_id: 0,
    });
    let mut seen: BTreeSet<_> = model
        .pipelines
        .iter()
        .flat_map(|p| p.deals.iter().map(|d| d.id.clone()))
        .collect();
    let opts = Options {
        files: match job["settings"]["files"].as_str() {
            Some("all") => Files::All,
            Some("open") => Files::Open,
            _ => Files::None,
        },
        max_file_bytes: crm_core::uploads::LIMIT as u64,
        max_total_bytes: crm_core::migration_csv::MAX_BYTES,
        overview: Some(&job["overview"]),
        ..Options::default()
    };
    let origin = job["accountUrl"].as_str().unwrap_or_default().to_owned();
    let selected = job["settings"]["pipelines"]
        .as_array()
        .ok_or("Проверьте параметры переноса")?;
    if model.pipelines.len() > selected.len()
        || model
            .pipelines
            .iter()
            .zip(selected)
            .any(|(pipe, p)| p["id"] != pipe.source_id)
    {
        return Err("Состояние переезда изменилось".into());
    }
    for p in &selected[model.pipelines.len()..] {
        let source = source.ok_or(EXPIRED)?;
        let id = p["id"].as_i64().ok_or_else(|| Error::source("Воронка"))?;
        let work = Scratch::create().map_err(|_| Error::source("Нет каталога"))?;
        let summary = source.export_pipeline(id, &work.0, &opts).await?;
        collect_files(&mut model, &work, &summary, &mut size).await?;
        let origin = origin.clone();
        let (pipe, updated, bytes, activity) = tokio::task::spawn_blocking(move || {
            let data = read_export(&work, &origin, false, &mut size)?;
            Ok::<_, Error>((
                snapshot::pipeline(&origin, id as usize, &data, &mut seen)?,
                seen,
                size,
                snapshot::activity(&data)?,
            ))
        })
        .await
        .map_err(|_| Error::source("Выгрузка"))??;
        seen = updated;
        size = bytes;
        model.activity.extend(activity);
        model.pipelines.push(pipe);
        if model.pipelines.len() < selected.len() || job["settings"]["loose"] == true {
            let (m, bytes) = encode(model).await?;
            db.remote_checkpoint(h, job, Some((&bytes, size))).await?;
            model = m;
        }
    }
    if job["settings"]["loose"] == true && model.loose.is_none() {
        let source = source.ok_or(EXPIRED)?;
        let deals = || model.pipelines.iter().flat_map(|p| &p.deals);
        let contacts = deals()
            .flat_map(|d| d.contacts().map(|c| c.id.clone()))
            .collect();
        let companies = deals()
            .flat_map(|d| d.companies.iter().map(|c| c.id.clone()))
            .collect();
        let work = Scratch::create().map_err(|_| Error::source("Нет каталога"))?;
        let summary = source
            .export_loose(
                &work.0,
                &Options {
                    skip_contacts: Some(&contacts),
                    skip_companies: Some(&companies),
                    ..opts
                },
            )
            .await?;
        collect_files(&mut model, &work, &summary, &mut size).await?;
        let (rows, activity) = tokio::task::spawn_blocking(move || {
            let data = read_export(&work, &origin, true, &mut size)?;
            Ok::<_, Error>((snapshot::directory(&data), snapshot::activity(&data)?))
        })
        .await
        .map_err(|_| Error::source("Выгрузка"))??;
        model.activity.extend(activity);
        model.loose = Some(rows);
    }
    Ok(encode(model).await?.1)
}
async fn encode(
    model: crm_core::migration_csv::Model,
) -> Result<(crm_core::migration_csv::Model, Vec<u8>)> {
    tokio::task::spawn_blocking(move || {
        let bytes = serde_json::to_vec(&model)?;
        Ok((model, bytes))
    })
    .await?
}

#[tokio::test]
#[ignore = "disposable PostgreSQL via scripts/test-crm67-pg.sh"]
async fn direct_postgres() -> Result<()> {
    use crate::migration::egress::fake::{Answer, Source as Fake};
    let db = Accounts::connect(&std::env::var("CRM67_DIRECT_TEST_URL")?).await?;
    db.setup("Owner", "owner@test.example", "example-pass".into())
        .await?;
    let token = db
        .login("owner@test.example", "example-pass".into())
        .await?
        .unwrap();
    let mut h = HeaderMap::new();
    h.insert("cookie", format!("today_session={token}").parse()?);
    let role = db
        .create_staff_role(&h, "Assigned", &[], crm_core::access::Scope::Own, true)
        .await?;
    let manager = db
        .create_staff(
            &h,
            crm67_pg::identity::Staff {
                name: "Manager",
                email: "manager@test.example",
                password: "example-pass".into(),
                group_id: None,
                role_id: role,
                pipelines: &[],
            },
        )
        .await?;
    let portal = "https://crm67.amocrm.ru";
    let overview = json!({"direct":true,"account":{"name":"Demo"},"pipelines":[{"id":73,"name":"Remote sales"}],"users":[{"id":"52","name":"Admin"},{"id":"53","name":"New Agent","email":"NEW-AGENT@test.example"},{"id":"54","name":"Taken","email":"owner@test.example"}]});
    let settings = json!({"pipelines":[{"id":73}],"users":{"52":{"mode":"user","userId":manager}},"files":"none","loose":false});
    for n in [1, 0] {
        db.remote_source(&h, portal, overview.clone()).await?;
        let plan = "/api/migration/plan";
        let cfg = "/api/migration/settings";
        let mut settings = settings.clone();
        settings["users"]["54"] = json!({"mode":"create"});
        for (key, choice) in [("52", json!({"mode":"create"}))] {
            let mut invalid = settings.clone();
            invalid["users"][key] = choice;
            assert!(
                db.relocation(&h, &Method::PUT, cfg, &invalid, None)
                    .await
                    .is_err()
            );
        }
        if n == 1 {
            settings["users"]["53"] = json!({"mode":"create","roleId":999999});
            assert!(
                db.relocation(&h, &Method::PUT, cfg, &settings, None)
                    .await
                    .is_err()
            );
        }
        settings["users"]["53"] = json!({"mode":"create"});
        db.relocation(&h, &Method::PUT, cfg, &settings, None)
            .await?;
        let before = db.remote_job(&h, &Method::POST, plan).await?.unwrap();
        assert_eq!(before["settings"]["users"]["54"]["mode"], "user");
        assert_eq!(
            before["settings"]["users"]["53"]["mode"],
            if n == 1 { "create" } else { "user" }
        );
        let data = [
            json!({}),
            json!({"_embedded":{"users":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"name":"Remote sales","_embedded":{"statuses":[{"id":100,"name":"Initial"},{"id":142,"name":"Won"}]}}),
            json!({"_embedded":{"leads":[{"id":901,"created_at":1700000000,"updated_at":1700000099,"name":"Remote order","status_id":100,"responsible_user_id":52,"_embedded":{"contacts":[{"id":82},{"id":81,"is_main":true},{"id":82}]},"price":999}]}}),
            json!({"_embedded":{"contacts":[{"id":81,"name":"Remote customer"},{"id":82,"name":"Additional customer"}]}}),
            json!({"_embedded":{"notes":[{"id":777,"entity_id":901,"created_by":53,"created_at":1700000000,"params":{"text":"Remote note"}},
            {"id":778,"entity_id":901,"note_type":"call_in","created_by":53,"created_at":1700000001,"params":{"duration":"42"}},
            {"id":779,"entity_id":901,"note_type":"email_out","created_by":52,"created_at":1700000002,"params":{"text":"Quote attached","subject":"Quote"}}]}}),
            json!({"_embedded":{"notes":[]}}),
            json!({"_embedded":{"tasks":[{"id":912,"entity_type":"leads","entity_id":901,"text":"Call back","responsible_user_id":53,"complete_till":1767261600}]}}),
            json!({"_embedded":{"tasks":[]}}),
            json!({"_embedded":{"events":[
              {"type":"lead_status_changed","entity_id":901,"created_at":1700000009,"value_before":[{"lead_status":{"id":142,"pipeline_id":73}}],"value_after":[{"lead_status":{"id":100,"pipeline_id":73}}]},
              {"type":"lead_status_changed","entity_id":901,"created_at":1700000005,"value_before":[{"lead_status":{"id":100,"pipeline_id":73}}],"value_after":[{"lead_status":{"id":142,"pipeline_id":73}}]}
            ]}}),
            json!({"_embedded":{"events":[]}}),
        ];
        let fake = Fake::new(data.iter().map(Answer::json)).await;
        let mut client = amo_client::AmoClient::new(
            portal,
            "fake-token",
            Duration::from_secs(8),
            Cancel::default(),
        )?;
        client.set_net(fake.net(&[]));
        let raw = download(Some(&Source::Amo(client)), &before, &db, &h).await?;
        assert!(!String::from_utf8_lossy(&raw).contains("fake-token"));
        let mut renamed = settings.clone();
        renamed["pipelines"][0]["targetName"] = json!("Changed");
        db.relocation(&h, &Method::PUT, cfg, &renamed, None).await?;
        assert!(
            db.relocation(
                &h,
                &Method::POST,
                plan,
                &Value::Null,
                Some((before, raw.clone()))
            )
            .await
            .is_err()
        );
        let current = db.remote_job(&h, &Method::POST, plan).await?.unwrap();
        let view = db
            .relocation(&h, &Method::POST, plan, &Value::Null, Some((current, raw)))
            .await?;
        assert_eq!(
            view["plan"]["counts"]["users"].as_u64().unwrap_or_default(),
            n as u64
        );
        assert_eq!(
            view["plan"]["counts"]["calls"].as_u64().unwrap_or_default(),
            n as u64
        );
        for k in ["deals", "contacts", "notes", "tasks"] {
            assert_eq!(
                view["plan"]["counts"][k],
                if matches!(k, "contacts" | "notes") {
                    2 * n
                } else {
                    n
                },
                "{view}"
            )
        }
        let view = db
            .relocation(
                &h,
                &Method::POST,
                "/api/migration/start",
                &Value::Null,
                None,
            )
            .await?;
        assert_eq!(view["status"], "done");
        let read = Declaration::signed_in().with_handler(());
        let view = db
            .request(&h, &Method::GET, "/api/migration/report", "local", &read)
            .await?
            .migration_view(&["report"])
            .await?;
        let opened = &view["report"]["pipelines"][0]["opened"];
        assert_eq!(opened.as_array().map(Vec::len), Some(n), "{view}");
        if n == 1 {
            assert_eq!(opened[0]["userId"], manager);
            db.assign(&h, manager, role, &[]).await?;
        }
    }
    for (n, cancel) in [(1, true), (1, false), (0, false)] {
        db.remote_source(&h, portal, overview.clone()).await?;
        db.relocation(
            &h,
            &Method::PUT,
            "/api/migration/settings",
            &json!({"pipelines":[],"loose":true,"files":"all"}),
            None,
        )
        .await?;
        let plan = "/api/migration/plan";
        let before = db.remote_job(&h, &Method::POST, plan).await?.unwrap();
        let data = [
            json!({"_embedded":{"task_types":[{"id":7,"name":"Встреча"}]}}),
            json!({"_embedded":{"users":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"_embedded":{"custom_fields":[]}}),
            json!({"_embedded":{"contacts":[{"id":81,"name":"Keep original"},{"id":83,"name":"Directory customer","_embedded":{"companies":[{"id":85}]}}]}}),
            json!({"_embedded":{"companies":[{"id":85,"name":"Directory company"}]}}),
            json!({"_embedded":{"notes":[{"id":71,"entity_id":83,"created_at":1700000000,"params":{"text":"Customer note"}},{"id":76,"entity_id":83,"note_type":"attachment","params":{"file_name":"invoice.txt","original_name":"../invoice.txt"}}]}}),
            json!({"_embedded":{"notes":[{"id":72,"entity_id":85,"params":{"text":"Company note"}}]}}),
            json!({"_embedded":{"tasks":[{"id":74,"entity_type":"contacts","entity_id":83,"text":"Meet","duration":1800,"task_type_id":7}]}}),
            json!({"_embedded":{"tasks":[{"id":75,"entity_type":"companies","entity_id":85,"text":"Review","duration":600,"complete_till":1767301199}]}}),
        ];
        let fake = Fake::new(data.iter().map(Answer::json).chain([
            Answer::new(200, "invoice-body").with("content-type", "application/octet-stream"),
        ]))
        .await;
        let mut client = amo_client::AmoClient::new(
            portal,
            "fake-token",
            Duration::from_secs(8),
            Cancel::default(),
        )?;
        client.set_net(fake.net(&[]));
        let raw = download(Some(&Source::Amo(client)), &before, &db, &h).await?;
        let view = db
            .relocation(&h, &Method::POST, plan, &Value::Null, Some((before, raw)))
            .await?;
        for key in ["companies", "contacts"] {
            assert_eq!(view["plan"]["counts"][key], n, "{view}");
        }
        assert_eq!(view["plan"]["counts"]["deals"], 0);
        for key in ["notes", "tasks"] {
            assert_eq!(view["plan"]["counts"][key], 2 * n, "{view}");
        }
        assert_eq!(view["plan"]["counts"]["files"], n, "{view}");
        assert_eq!(view["plan"]["counts"]["fileBytes"], 12 * n, "{view}");
        if cancel {
            db.relocation(
                &h,
                &Method::POST,
                "/api/migration/cancel",
                &Value::Null,
                None,
            )
            .await?;
            assert_eq!(
                std::fs::read_dir(crm_core::maintenance::upload_dir().unwrap())?.count(),
                0
            );
            continue;
        }
        let done = db
            .relocation(
                &h,
                &Method::POST,
                "/api/migration/start",
                &Value::Null,
                None,
            )
            .await?;
        assert_eq!(done["loose"]["state"], "done", "{done}");
        assert_eq!(done["pipelines"], json!([]));
    }
    let bitrix = "https://crm67.bitrix24.ru";
    let hook = "https://crm67.bitrix24.ru/rest/7/test_token_67/";
    let data = [
        json!({"result":{"categories":[]}}),
        json!({"result":[]}),
        json!({"result":{}}),
        json!({"result":{}}),
        json!({"result":{}}),
        json!({"result":[{"STATUS_ID":"NEW","NAME":"Новый","SORT":1}]}),
        json!({"result":[]}),
        json!({"result":[{"ID":"1","LEAD_ID":"300"}]}),
        json!({"result":[{"ID":"300","TITLE":"Converted","STATUS_ID":"NEW"},{"ID":"301","TITLE":"Bitrix lead","NAME":"Ирина","STATUS_ID":"NEW","OPPORTUNITY":"321"}]}),
        json!({"result":{"result":{"q0":{"tasks":[{"id":"222","title":"Bitrix task","ufCrmTask":["L_301"]}]}}}}),
        json!({"result":{"result":{"q0":[]}}}),
        json!({"result":{"result":{"q0":[{"ID":"33","COMMENT":"Bitrix comment"}]}}}),
        json!({"result":{}}),
        json!({"result":{}}),
        json!({"result":[{"ID":"83","NAME":"B24 contact","COMPANY_ID":"85"}]}),
        json!({"result":[{"ID":"85","TITLE":"B24 company"}]}),
        json!({"result":{"result":{"q0":[{"ID":"34","COMMENT":"B24 contact note"}]}}}),
        json!({"result":{"result":{"q0":[{"ID":"35","COMMENT":"B24 company note"}]}}}),
    ];
    // Expire the webhook after the pipeline and before the independent directory.
    let fake = Fake::new(
        data[..12]
            .iter()
            .map(Answer::json)
            .chain([Answer::new(401, "expired")]),
    )
    .await;
    let mut client =
        bitrix_client::BitrixClient::new(bitrix, hook, Duration::from_secs(8), Cancel::default())?;
    client.set_test_net(fake.net(&[]));
    let source = Source::Bitrix(client);
    let mut overview = source.overview().await?;
    overview["direct"] = json!(true);
    let job = db.remote_source(&h, bitrix, overview).await?;
    assert_eq!(job["source"], "bitrix24");
    db.relocation(
        &h,
        &Method::PUT,
        "/api/migration/settings",
        &json!({"pipelines":[{"id":1}],"loose":true}),
        None,
    )
    .await?;
    let plan = "/api/migration/plan";
    let before = db.remote_job(&h, &Method::POST, plan).await?.unwrap();
    let failure = download(Some(&source), &before, &db, &h).await.unwrap_err();
    assert!(
        matches!(failure.downcast_ref::<Error>(), Some(Error::Auth { .. })),
        "{failure}"
    );
    let (checkpoint, size) = db.remote_checkpoint(&h, &before, None).await?;
    assert!(size > 0 && !String::from_utf8_lossy(&checkpoint).contains("test_token_67"));
    let partial: crm_core::migration_csv::Model = serde_json::from_slice(&checkpoint)?;
    assert_eq!(partial.pipelines.len(), 1);
    assert!(partial.loose.is_none());
    drop(source);
    let db = Accounts::connect(&std::env::var("CRM67_DIRECT_TEST_URL")?).await?;
    assert_eq!(
        download(None, &before, &db, &h)
            .await
            .unwrap_err()
            .to_string(),
        EXPIRED
    );
    let before = db
        .relocation(
            &h,
            &Method::PUT,
            "/api/migration/settings",
            &json!({"pipelines":[{"id":1,"targetName":"Leads"}],"loose":true}),
            None,
        )
        .await?;
    let direct = Direct::default();
    let wrong = json!({"jobId":before["id"],"accountUrl":bitrix,"token":"https://other.bitrix24.ru/rest/7/secret/"});
    assert_eq!(direct.renew(&db, &h, &wrong).await?.status(), 400);
    assert_eq!(
        direct
            .renew(
                &db,
                &h,
                &json!({"jobId":0,"accountUrl":bitrix,"token":hook})
            )
            .await?
            .status(),
        409
    );
    assert!(direct.current.lock().await.is_none());
    let rest = Fake::new(
        [Answer::json(&data[0])]
            .into_iter()
            .chain(data[12..].iter().map(Answer::json)),
    )
    .await;
    let mut client =
        bitrix_client::BitrixClient::new(bitrix, hook, Duration::from_secs(8), Cancel::default())?;
    client.set_test_net(rest.net(&[]));
    let response = direct
        .check_and_install(
            &db,
            &h,
            before.clone(),
            Source::Bitrix(client),
            Cancel::default(),
        )
        .await?;
    assert_eq!(response.status(), 200);
    let src = direct.current.lock().await.as_ref().unwrap().source.clone();
    let raw = download(Some(&src), &before, &db, &h).await?;
    assert_eq!(rest.seen().len(), data.len() - 12 + 1);
    let snapshot: crm_core::migration_csv::Model = serde_json::from_slice(&raw)?;
    let notes = &snapshot.pipelines[0].deals[0].notes;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(!String::from_utf8_lossy(&raw).contains("test_token_67"));
    let view = db
        .relocation(&h, &Method::POST, plan, &Value::Null, Some((before, raw)))
        .await?;
    assert_eq!(view["plan"]["counts"]["contacts"], 2, "{view}");
    assert_eq!(view["plan"]["counts"]["notes"], 3, "{view}");
    for k in ["deals", "companies", "tasks"] {
        assert_eq!(view["plan"]["counts"][k], 1, "{view}")
    }
    assert_eq!(
        download(None, &view, &db, &h).await?,
        serde_json::to_vec(&snapshot)?
    );
    let view = db
        .relocation(
            &h,
            &Method::POST,
            "/api/migration/start",
            &Value::Null,
            None,
        )
        .await?;
    assert_eq!(view["status"], "done");
    Ok(())
}
