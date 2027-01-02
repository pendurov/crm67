// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! Isolated PostgreSQL runtime. Never delegate an unsupported route to SQLite.
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use crm_core::access::route::Declaration;
use crm67_pg::{
    Result,
    identity::{Accounts, sales::Kind},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};

mod channels;
mod direct;
mod export;
mod files;
mod live;
mod media;
mod skin;
mod webhooks;
struct App {
    direct: direct::Direct,
    live: Arc<live::Live>,
    db: Accounts,
    files: Arc<crate::files::Files>,
    slots: tokio::sync::Semaphore,
}

pub fn router(db: Accounts) -> Router {
    let app = Arc::new(App {
        direct: Default::default(),
        live: Arc::default(),
        db,
        files: Arc::new(crate::files::Files::from_env()),
        slots: tokio::sync::Semaphore::new(64),
    });
    let worker = Arc::downgrade(&app);
    tokio::spawn(async move {
        loop {
            {
                let Some(app) = worker.upgrade() else { break };
                if app.db.cleanup_expired().await.is_err() {
                    eprintln!("CRM 67: не удалось очистить просроченные данные");
                }
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
    let skins = Arc::downgrade(&app);
    tokio::spawn(async move {
        let interval = std::env::var("CRM67_SKIN_SWEEP_SECONDS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(86400)
            .clamp(1, 86400);
        loop {
            {
                let Some(app) = skins.upgrade() else { break };
                if skin::sweep(&app.db).await.is_err() {
                    eprintln!("CRM 67: не удалось очистить старые файлы оформления");
                }
            }
            tokio::time::sleep(Duration::from_secs(interval)).await;
        }
    });
    tokio::spawn(live::listen(Arc::downgrade(&app)));
    if std::env::var("CRM67_IDLE_RULES").as_deref() == Ok("1") {
        let worker = Arc::downgrade(&app);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(app) = worker.upgrade() else { break };
                if app.db.idle_rules().await.is_err() {
                    eprintln!("CRM 67: не удалось выполнить правила простоя")
                }
            }
        });
    }
    if std::env::var("CRM67_WEBHOOKS").as_deref() == Ok("1") {
        tokio::spawn(webhooks::run(Arc::downgrade(&app)));
        if std::env::var("CRM67_MAILINGS").as_deref() == Ok("1") {
            let worker = Arc::downgrade(&app);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let Some(app) = worker.upgrade() else { break };
                    if app.db.mailing_tick().await.is_err() {
                        eprintln!("CRM 67: ошибка очереди рассылок")
                    }
                }
            });
        }
    }
    Router::new().fallback(answer).with_state(app)
}
fn reply(status: u16, v: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        v.to_string(),
    )
        .into_response()
}
fn error(status: u16, s: &str) -> Response {
    reply(status, json!({"error":s}))
}
fn page(items: Vec<Value>, total: i64, offset: Option<i64>) -> Result<Response> {
    let next = offset
        .unwrap_or(0)
        .max(0)
        .saturating_add(items.len() as i64);
    let mut res = ok(Value::Array(items));
    res.headers_mut()
        .insert("x-total-count", total.to_string().parse()?);
    if next < total {
        res.headers_mut()
            .insert("x-next-offset", next.to_string().parse()?);
    }
    Ok(res)
}
pub(crate) fn ok(v: Value) -> Response {
    reply(200, v)
}
fn cookie(mut response: Response, token: &str) -> Response {
    let secure = if std::env::var("COOKIE_SECURE").as_deref() == Ok("1") {
        "; Secure"
    } else {
        ""
    };
    let ttl = if token.is_empty() { 0 } else { 2592000 };
    response.headers_mut().insert(
        header::SET_COOKIE,
        format!("today_session={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={ttl}{secure}")
            .parse()
            .unwrap(),
    );
    response
}
fn key_read(path: &str) -> bool {
    let Some(resource) = path.strip_prefix("/api/") else {
        return false;
    };
    match resource.split('/').collect::<Vec<_>>().as_slice() {
        ["deals" | "companies" | "contacts" | "tasks" | "pipelines" | "stages" | "me"]
        | ["deals", "board"]
        | ["me", "custom-skin"] => true,
        ["deals" | "companies" | "contacts" | "tasks", id] => {
            id.parse::<i64>().is_ok_and(|n| n > 0)
        }
        _ => false,
    }
}
async fn answer(State(app): State<Arc<App>>, req: Request) -> Response {
    if let Some(res) = app
        .files
        .handle(req.method(), req.uri(), req.headers())
        .await
    {
        return res;
    }
    if req.method() == Method::GET && req.uri().path().trim_end_matches('/') == "/api/comms/wait" {
        if req.headers().contains_key(header::AUTHORIZATION) {
            return error(401, "Нужен вход в систему");
        }
        return respond(live::wait(&app, req.headers(), req.uri().query().unwrap_or("")).await);
    }
    let Ok(_permit) = app.slots.try_acquire() else {
        return error(503, "Сервер занят");
    };
    let (parts, body) = req.into_parts();
    let h = parts.headers;
    if parts.uri.path().trim_end_matches('/') == "/api/mcp" {
        return crate::mcp::handle(&app.db, parts.method, h, body).await;
    }
    if h.contains_key(header::AUTHORIZATION)
        && !parts.uri.path().starts_with("/api/v1/")
        && !parts.uri.path().starts_with("/api/v4/")
        && (parts.method != Method::GET || !key_read(parts.uri.path()))
    {
        return error(403, "Нужен вход через браузер");
    }
    let method = parts.method;
    if method != Method::GET
        && (crate::native::site(&h).is_some()
            || h.get("sec-fetch-site").is_some_and(|v| v == "cross-site"))
    {
        return error(403, "Недопустимый источник запроса");
    }
    if let Some(name) = parts.uri.path().strip_prefix("/api/me/custom-skin/files/")
        && method == Method::GET
    {
        return respond(skin::file(&app.db, &h, name).await);
    }
    if parts.uri.path().trim_end_matches('/') == "/api/me/custom-skin"
        && matches!(method, Method::PUT | Method::DELETE)
    {
        return respond(skin::save(&app.db, &h, &method, body).await);
    }
    if method == Method::GET
        && let Some(path) = parts.uri.path().strip_prefix("/api/communications/")
    {
        return respond(media::get(&app.db, &h, path).await);
    }
    if method == Method::GET
        && let Some(id) = parts.uri.path().strip_prefix("/api/public/comms-files/")
    {
        if id.contains('/') {
            return error(404, "Запись не найдена");
        }
        return respond(
            files::serve(
                &app.db,
                &h,
                &method,
                &format!("{id}/download"),
                body,
                Some(parts.uri.query().unwrap_or("")),
            )
            .await,
        );
    }
    if let Some(path) = parts.uri.path().strip_prefix("/api/attachments/") {
        if let Some(rule) = crm_core::access::route::browser_route(&method, parts.uri.path()) {
            match app
                .db
                .request(&h, &method, parts.uri.path(), "local", rule)
                .await
            {
                Ok(req) => {
                    if let Err(e) = &req.authentication().outcome {
                        return error(
                            e.status,
                            if e.status == 401 {
                                "Нужен вход в систему"
                            } else {
                                "Нет прав на это действие"
                            },
                        );
                    }
                }
                Err(e) => return respond(Err(e)),
            }
        }
        return respond(files::serve(&app.db, &h, &method, path, body, None).await);
    }
    if method == Method::POST && parts.uri.path().trim_end_matches('/') == "/api/migration/csv" {
        use crm_core::migration_csv::{MAX_BYTES, TOO_BIG};
        static UPLOAD: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        if let Err(e) = app.db.csv_access(&h).await {
            return respond(Err(e));
        }
        if !h
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').next() == Some("text/csv"))
        {
            return error(415, "Ожидается CSV");
        }
        let Ok(_slot) = UPLOAD.try_acquire() else {
            return error(409, "Уже идёт загрузка");
        };
        let Ok(Ok(bytes)) =
            tokio::time::timeout(Duration::from_secs(60), to_bytes(body, MAX_BYTES as usize)).await
        else {
            return error(413, TOO_BIG);
        };
        let name = percent_encoding::percent_decode_str(
            h.get("x-file-name")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default(),
        )
        .decode_utf8_lossy();
        return respond(
            app.db
                .csv_source(&h, &name, bytes.to_vec())
                .await
                .map(|v| reply(201, v)),
        );
    }
    let data = if method == Method::GET {
        Value::Null
    } else {
        let Ok(Ok(bytes)) =
            tokio::time::timeout(Duration::from_secs(15), to_bytes(body, 1024 * 1024)).await
        else {
            return error(
                413,
                if parts.uri.path().starts_with("/api/import/") {
                    "Файл больше 900 КБ, разбейте таблицу на части"
                } else {
                    "Ошибка чтения запроса"
                },
            );
        };
        if bytes.is_empty() {
            json!({})
        } else {
            if !h
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split(';').next() == Some("application/json"))
            {
                return error(415, "Ожидается JSON");
            }
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                return error(400, "Проверьте JSON");
            };
            value
        }
    };
    let path = parts.uri.path().trim_end_matches('/');
    if let Some(token) = path.strip_prefix("/api/public/forms/")
        && !token.contains('/')
        && matches!(method, Method::GET | Method::POST)
    {
        let ip = parts
            .extensions
            .get::<std::net::SocketAddr>()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        let post = method == Method::POST;
        let result = app.db.public_form(token, &ip, post.then_some(&data)).await;
        return respond(result.map(|v| reply(if post { 201 } else { 200 }, v)));
    }
    if path.starts_with("/api/v4/") {
        let ip = parts
            .extensions
            .get::<std::net::SocketAddr>()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        let q = url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect::<Vec<_>>();
        return respond(
            app.db
                .version_four(&h, &method, path, &q, &data, &ip)
                .await
                .map(|(code, v)| {
                    if code == 204 {
                        StatusCode::NO_CONTENT.into_response()
                    } else {
                        reply(code, v)
                    }
                }),
        );
    }
    let params = url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
        .into_owned()
        .collect();
    if path.starts_with("/api/v1/") {
        if !h.contains_key(header::AUTHORIZATION) {
            return error(401, "Нужен ключ API");
        }
        let ip = parts
            .extensions
            .get::<std::net::SocketAddr>()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        return respond(
            app.db
                .version_one(&h, &method, path, &params, &data, &ip)
                .await
                .map(|(code, v)| reply(code, v)),
        );
    }
    if method == Method::GET
        && let Some(file) = path.strip_prefix("/api/export/")
    {
        return respond(export::csv(app.clone(), h, file).await);
    }
    if path == "/api/migration" || path.starts_with("/api/migration/") {
        match Box::pin(app.direct.handle(&app.db, &h, &method, path, &data)).await {
            Ok(Some(r)) => return r,
            Err(e) => return respond(Err(e)),
            Ok(None) => {}
        }
    }
    let result = dispatch(&app.db, &method, path, &h, &params, &data).await;
    if h.contains_key(header::AUTHORIZATION)
        && result.as_ref().is_ok_and(|r| r.status().is_success())
    {
        let _ = app.db.touch_personal_key(&h).await;
    }
    respond(result)
}
pub(crate) fn respond(result: Result<Response>) -> Response {
    match result {
        Ok(res) => res,
        Err(e) => {
            if let Some(conflict) = e.downcast_ref::<crm67_pg::identity::sales::DuplicateConflict>()
            {
                return reply(409, conflict.0.clone());
            }
            // Never expose SQL diagnostics or row contents over HTTP.
            let msg = e.to_string();
            match msg.as_str() {
                "Нужен вход" | "Нужен вход в систему" => {
                    error(401, "Нужен вход в систему")
                }
                "Можно назначать только себе"
                | "Можно назначать только сотрудникам своего отдела" => {
                    error(403, &msg)
                }
                "Нет прав"
                | "Недостаточно прав"
                | "Изменить срок может исполнитель или владелец"
                | "Нельзя назначить ответственного" => {
                    error(403, "Нет прав на это действие")
                }
                "Подтвердите удаление навсегда" | "Шаг пинга — от 1 до 30 рабочих дней" => {
                    error(400, &msg)
                }
                "Объединение уже отменено"
                | "Отменить уже нельзя: прошло больше 15 минут или действие уже отменено" => {
                    error(410, &msg)
                }
                "Слишком много отправок" => error(429, &msg),
                "Рассылка не найдена"
                | "Сообщение не найдено"
                | "Переписка не найдена"
                | "Форма не найдена" => error(404, &msg),
                "Приглашение не действует" => error(404, &msg),
                "Повторить можно только неотправленное сообщение"
                | "Нет получателей"
                | "Проверьте состояние рассылки"
                | "Состояние плана изменилось"
                | "Уже есть активный переезд"
                | "Состояние переезда изменилось"
                | "Найдено несколько совпадений. Проверьте дубли перед переносом"
                | "База изменилась после плана"
                | "Аккаунт недоступен"
                | "Ящик недоступен"
                | "Отправка сообщений отключена на сервере"
                | "Контакт переписки изменился"
                | "В воронке есть сделки"
                | "В воронке есть неразобранные заявки"
                | "К воронке привязаны формы заявок"
                | "К воронке привязаны переписки"
                | "Последнюю воронку удалить нельзя"
                | "Список воронок изменился"
                | "Список сделок изменился"
                | "Выберите этап для переноса сделок"
                | "Поле с таким названием уже есть"
                | "Отправка через подключение недоступна"
                | "Такая причина уже есть"
                | "Причина уже стоит в сделках"
                | "Контакт уже связан со сделкой"
                | "Email уже используется" => error(409, &msg),
                "Не найдено" => error(404, &msg),
                "Запись не найдена" | "Задача не найдена" => {
                    error(404, "Запись не найдена")
                }
                "Нужен хотя бы один действующий владелец"
                | "Встроенную роль нельзя удалить"
                | "Не больше пяти действующих ключей"
                | "После объединения записи изменились"
                | "Название уже занято"
                | "Нельзя менять собственную роль"
                | "Название отдела занято"
                | "Название роли занято"
                | "У роли есть сотрудники"
                | "Есть действующие приглашения"
                | "Задача выполнена"
                | "Заявка уже обработана"
                | "Запись с такими реквизитами уже существует" => {
                    error(409, &msg)
                }
                _ if matches!(
                    msg.as_str(),
                    "Файл пустой"
                        | "Ожидается строка"
                        | "Поле недоступно"
                        | "Заполните хотя бы одно поле контакта"
                        | "В CSV нужна колонка name или название записи"
                        | "Введите число"
                        | "Введите дату"
                        | "Нужен адрес с http:// или https://"
                        | "Выберите вариант из списка"
                        | "Этап не найден"
                        | "Гостя нельзя перевести в сотрудники и обратно"
                        | "Выберите воронки гостя"
                        | "Срок доступа задаётся только гостю"
                        | "Роль для копии не найдена"
                        | "Роль с таким названием уже есть"
                        | "Гостя приглашают по ссылке"
                        | "У встроенной роли вид не меняется"
                        | "Права задаёт роль"
                        | "Недопустимая роль"
                        | "Добавьте адрес контакту или компании сделки"
                        | "Недопустимое назначение роли"
                        | "Нельзя назначить эту роль"
                        | "Некорректные данные сотрудника"
                ) || msg == "Ответственный недоступен"
                    || msg.starts_with("Неизвестное право: ")
                    || msg.starts_with("Проверьте ")
                    || msg.starts_with("Укажите ") =>
                {
                    error(400, &msg)
                }
                _ => error(500, "Не удалось выполнить операцию"),
            }
        }
    }
}

async fn dispatch(
    db: &Accounts,
    m: &Method,
    path: &str,
    h: &HeaderMap,
    q: &HashMap<String, String>,
    b: &Value,
) -> Result<Response> {
    let resource = path.strip_prefix("/api/").unwrap_or("");
    if matches!(
        resource.split('/').next(),
        Some("maintenance" | "updates" | "backup" | "restore")
    ) {
        return Ok(error(404, "Запись не найдена"));
    }
    let read = Declaration::signed_in().with_handler(());
    let field = |k: &str| b[k].as_str().unwrap_or_default();
    if matches!(*m, Method::GET | Method::HEAD) && resource == "status" {
        return Ok(ok(
            json!({"setup":db.needs_setup().await?,"database":"postgresql"}),
        ));
    }
    let invite = resource.strip_prefix("invite/");
    if m == Method::GET
        && let Some(token) = invite
    {
        return Ok(ok(db.invite_account(token).await?));
    }
    if m == Method::POST && (invite.is_some() || matches!(resource, "setup" | "login")) {
        let token = if let Some(token) = invite {
            db.accept_invite(token, b).await?
        } else {
            let email = field("email");
            if resource == "setup" {
                if !db.needs_setup().await? {
                    return Ok(error(409, "Владелец уже создан"));
                }
                db.setup(field("name"), email, field("password").into())
                    .await?;
            }
            let Some(token) = db.login(email, field("password").into()).await? else {
                return Ok(error(401, "Неверный email или пароль"));
            };
            token
        };
        let mut session = HeaderMap::new();
        session.insert(header::COOKIE, format!("today_session={token}").parse()?);
        let mut req = db
            .request(&session, &Method::GET, "/api/me", "local", &read)
            .await?;
        return Ok(cookie(
            reply(
                if invite.is_some() { 201 } else { 200 },
                req.profile().await?,
            ),
            &token,
        ));
    }
    if m == Method::POST && resource == "logout" {
        db.logout(h).await?;
        return Ok(cookie(ok(json!({"ok":true})), ""));
    }
    let mut req = db.request(h, &Method::GET, path, "local", &read).await?;
    if let Err(e) = &req.authentication().outcome {
        return Ok(reply(e.status, serde_json::from_str(&e.body)?));
    }
    if req.user().is_none() || (h.contains_key(header::AUTHORIZATION) && !req.personal_key()) {
        return Ok(error(401, "Нужен вход в систему"));
    }
    if let Some(rule) = crm_core::access::route::browser_route(m, path)
        && !req.authorized(m, rule)?
    {
        if let Some(id) = resource
            .strip_prefix("deals/")
            .and_then(|v| v.split('/').next())
            .and_then(|v| v.parse::<i64>().ok())
        {
            req.require_visible(Kind::Deal, id).await?;
        }
        return Ok(error(403, "Нет прав на это действие"));
    }
    if resource == "me/keys" {
        if m == Method::GET {
            return Ok(ok(req.keys().await?));
        }
        if m == Method::POST {
            drop(req);
            return Ok(reply(
                201,
                db.change_key(h, None, field("name"), field("kind")).await?,
            ));
        }
    }
    if m == Method::DELETE
        && let Some(n) = resource.strip_prefix("me/keys/")
    {
        drop(req);
        return Ok(ok(db
            .change_key(h, Some(n.parse().map_err(|_| "Проверьте номер")?), "", "")
            .await?));
    }
    if (m == Method::POST && resource == "me/presence")
        || (m == Method::PUT
            && matches!(
                resource,
                "me/ping-days"
                    | "me/theme"
                    | "me/lang"
                    | "me/skin"
                    | "me/report-prefs"
                    | "me/entity-columns"
            ))
    {
        drop(req);
        let value = db.preference(h, resource, b).await?;
        if resource == "me/presence" {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        return Ok(ok(value));
    }
    let parts = resource.split('/').collect::<Vec<_>>();
    if let ["import", "plans" | "help", ..] = parts.as_slice() {
        drop(req);
        return Ok(ok(db.import_plan(h, m, path, b).await?));
    }
    if let (&Method::POST, ["integrations", "hosted", id, "channels"]) = (m, parts.as_slice()) {
        drop(req);
        return channels::manage(db, h, id, b).await;
    }
    if let ["integrations", "keys" | "webhooks" | "links" | "hosted", ..] = parts.as_slice() {
        drop(req);
        let (status, data) = db.integration(h, m, &parts[1..], b).await?;
        return Ok(reply(status, data));
    }
    match (m, parts.as_slice()) {
        (&Method::POST, ["undo", token]) => {
            drop(req);
            return Ok(ok(db.undo_action(h, token).await?));
        }
        (&Method::GET, ["mailings", "accounts"]) => return Ok(ok(req.mailing_accounts().await?)),
        (&Method::GET, ["mailings"] | ["mailings", _, "recipients"]) => {
            let id = parts
                .get(1)
                .map(|s| s.parse::<i64>().map_err(|_| "Проверьте рассылку"))
                .transpose()?;
            let num = |k: &str| q.get(k).and_then(|v| v.parse::<i64>().ok());
            let offset = num("offset").unwrap_or(0).max(0);
            let (items, total) = req
                .mailing_list(id, offset, num("limit").unwrap_or(20).clamp(1, 100))
                .await?;
            return page(items, total, Some(offset));
        }
        (&Method::POST, ["mailings"])
        | (&Method::PUT, ["mailings", _])
        | (&Method::POST, ["mailings", _, _]) => {
            drop(req);
            let id = parts
                .get(1)
                .map(|s| s.parse::<i64>().map_err(|_| "Проверьте рассылку"))
                .transpose()?;
            if parts.get(2) == Some(&"save") {
                return Err("Проверьте состояние рассылки".into());
            }
            let data = db
                .change_mailing(h, id, parts.get(2).copied().unwrap_or("save"), b)
                .await?;
            return Ok(reply(if id.is_some() { 200 } else { 201 }, data));
        }
        (
            &Method::POST,
            [
                "import",
                file @ ("deals.csv" | "contacts.csv" | "companies.csv"),
            ],
        ) => {
            drop(req);
            if b["csv"]
                .as_str()
                .is_some_and(|s| s.encode_utf16().count() > 900000)
            {
                return Ok(error(413, "Файл больше 900 КБ, разбейте таблицу на части"));
            }
            return Ok(ok(db.import_csv(h, file, b).await?));
        }
        (&Method::GET, ["pipelines", raw, "copy-preview"])
        | (&Method::POST, ["pipelines", raw, "copy"]) => {
            let id = raw.parse().map_err(|_| "Проверьте воронку")?;
            drop(req);
            if m == Method::GET {
                return Ok(ok(db
                    .copy_pipeline(
                        h,
                        id,
                        &json!({"assign":q.get("assign"),"owner_id":q.get("owner_id")}),
                        true,
                    )
                    .await?));
            }
            return Ok(reply(201, db.copy_pipeline(h, id, b, false).await?));
        }
        (&Method::GET | &Method::POST, ["pipelines", raw, "forms"]) => {
            let pipe = raw.parse().map_err(|_| "Проверьте воронку")?;
            if m == Method::GET {
                return Ok(ok(req.forms(pipe).await?));
            }
            drop(req);
            return Ok(reply(201, db.edit_form(h, Some(pipe), None, b).await?));
        }
        (&Method::PATCH, ["forms", raw]) => {
            let id = raw.parse().map_err(|_| "Проверьте форму")?;
            drop(req);
            return Ok(ok(db.edit_form(h, None, Some(id), b).await?));
        }
        (&Method::GET, ["reports", "settings"]) => {
            let pipe = q
                .get("pipeline_id")
                .and_then(|s| s.parse().ok())
                .ok_or("Проверьте воронку")?;
            return Ok(ok(req.report_config(pipe).await?));
        }
        (&Method::PUT, ["reports", "settings"]) => {
            drop(req);
            db.update_report_config(h, b).await?;
            return Ok(ok(json!({"ok":true})));
        }
        (&Method::GET, ["pipelines", id, area @ ("automations" | "triggers")]) => {
            return Ok(ok(req
                .pipeline_rules(
                    id.parse().map_err(|_| "Проверьте номер")?,
                    *area == "automations",
                )
                .await?));
        }
        (&Method::POST, ["stages", id, "triggers"] | ["triggers", id, "apply"])
        | (&Method::PATCH | &Method::DELETE, ["triggers", id])
        | (&Method::PUT | &Method::DELETE, ["stages", id, "automation"]) => {
            drop(req);
            let op = match parts.get(2) {
                Some(&"triggers") => "create",
                Some(&"automation") => "automation",
                Some(&"apply") => "apply",
                _ => "edit",
            };
            return Ok(reply(
                if op == "create" { 201 } else { 200 },
                db.edit_rule(h, m, id.parse().map_err(|_| "Проверьте номер")?, op, b)
                    .await?,
            ));
        }
        (
            &Method::POST,
            ["deals", "bulk" | "bulk-copy"]
            | [
                "entities",
                "bulk" | "bulk-field" | "bulk-delete" | "bulk-task",
            ]
            | ["tasks", "bulk"],
        ) => {
            drop(req);
            let params = if parts[0] == "deals" && b.get("query").is_some() {
                let raw = b["query"].as_str().ok_or("Проверьте фильтр")?;
                Some(
                    url::form_urlencoded::parse(raw.trim_start_matches('?').as_bytes())
                        .into_owned()
                        .collect(),
                )
            } else {
                None
            };
            return Ok(reply(
                if parts[1] == "bulk-task" { 201 } else { 200 },
                db.bulk(h, parts[0], parts[1], b, params).await?,
            ));
        }
        (&Method::GET, ["tasks", raw]) if raw.parse::<i64>().is_ok() => {
            return Ok(ok(req.task_detail(raw.parse()?).await?));
        }
        (&Method::PATCH, ["deals", id, "communications", cid]) => {
            drop(req);
            return Ok(ok(db
                .edit_communication(
                    h,
                    id.parse().map_err(|_| "Проверьте сделку")?,
                    cid.parse().map_err(|_| "Проверьте номер")?,
                    b,
                )
                .await?));
        }
        (&Method::GET | &Method::PUT, ["deals", id, "mailing-contact"]) => {
            drop(req);
            return Ok(ok(db
                .mailing_contact(
                    h,
                    id.parse().map_err(|_| "Проверьте сделку")?,
                    q.get("thread").map_or("", String::as_str),
                    (m == Method::PUT).then_some(b),
                )
                .await?));
        }
        (&Method::POST, ["deals", id, "conversations", thread, "link-contact"]) => {
            drop(req);
            return Ok(ok(db
                .link_conversation(
                    h,
                    id.parse().map_err(|_| "Проверьте сделку")?,
                    thread,
                    b["contact_id"].as_i64().ok_or("Проверьте контакт")?,
                )
                .await?));
        }
        (&Method::POST, ["deals", id, "communications", cid, "retry"]) => {
            drop(req);
            return Ok(ok(db
                .retry_message(
                    h,
                    id.parse().map_err(|_| "Проверьте сделку")?,
                    cid.parse().map_err(|_| "Проверьте номер")?,
                )
                .await?));
        }
        (&Method::POST, ["deals", id, action @ ("messages" | "call")]) => {
            drop(req);
            let deal = id.parse().map_err(|_| "Проверьте номер")?;
            return Ok(reply(
                if *action == "call" { 202 } else { 201 },
                db.outbound(h, Some(deal), action, b).await?,
            ));
        }
        (&Method::POST, ["chats", key, "messages"]) => {
            drop(req);
            return Ok(reply(201, db.outbound(h, None, key, b).await?));
        }
        (&Method::GET, ["chats"]) => {
            let (items, next) = req.dialogs(q).await?;
            let mut res = ok(Value::Array(items));
            if let Some(next) = next {
                res.headers_mut()
                    .insert("x-next-before", next.to_string().parse()?);
            }
            return Ok(res);
        }
        (&Method::GET, [area @ ("chats" | "inbox"), id, "communications"]) => {
            let number = |key: &str| q.get(key).and_then(|s| s.parse::<i64>().ok());
            let offset = number("offset").unwrap_or(0).max(0);
            let (items, total) = req
                .dialog_page(
                    area,
                    id.parse().map_err(|_| "Проверьте номер")?,
                    offset,
                    number("limit").unwrap_or(100),
                )
                .await?;
            return page(items, total, Some(offset));
        }
        (&Method::POST, ["chats", id, "lead"]) => {
            drop(req);
            return Ok(reply(
                201,
                db.chat_lead(
                    h,
                    id.parse().map_err(|_| "Проверьте номер")?,
                    field("thread"),
                )
                .await?,
            ));
        }
        (
            &Method::POST,
            [
                area @ ("deals" | "chats" | "inbox"),
                id,
                "conversations",
                key,
                "seen",
            ],
        ) => {
            drop(req);
            return Ok(ok(db
                .mark_seen(
                    h,
                    area,
                    id.parse().map_err(|_| "Проверьте сделку")?,
                    key,
                    b["through_id"]
                        .as_i64()
                        .filter(|v| *v > 0)
                        .ok_or("Проверьте номер")?,
                )
                .await?));
        }
        (&Method::GET, ["deals", id, "conversations"]) => {
            return Ok(ok(req
                .conversations(id.parse().map_err(|_| "Проверьте номер")?)
                .await?));
        }
        (
            &Method::GET,
            ["deals", id, "communications"] | ["deals" | "contacts" | "companies", id, "activity"],
        ) => {
            let n = |s: &str| {
                s.parse::<i64>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or("Проверьте номер")
            };
            let id = n(id)?;
            let before = q
                .get("before")
                .map(|s| n(s))
                .transpose()?
                .unwrap_or(i64::MAX);
            let limit = q.get("limit").map(|s| n(s)).transpose()?.unwrap_or(50);
            let (items, total, next) = if parts[2] == "communications" {
                let (items, next) = req
                    .communication_page(id, before, limit, q.get("thread").map(String::as_str))
                    .await?;
                (items, None, next)
            } else {
                let kind = match parts[0] {
                    "deals" => Kind::Deal,
                    "contacts" => Kind::Contact,
                    _ => Kind::Company,
                };
                let (items, total) = req.activity_page(kind, id, before, limit).await?;
                (items, Some(total), None)
            };
            let mut res = ok(json!(items));
            for (key, value) in [("x-total-count", total), ("x-next-before", next)] {
                if let Some(v) = value {
                    res.headers_mut().insert(key, v.to_string().parse()?);
                }
            }
            return Ok(res);
        }
        (&Method::GET, ["tasks", "result-hints"]) => {
            return Ok(ok(req
                .result_hints(q.get("type").map_or("", String::as_str))
                .await?));
        }
        (&Method::POST, ["deals", raw, "duplicate"]) => {
            drop(req);
            return Ok(reply(
                201,
                db.duplicate_deal(h, raw.parse().map_err(|_| "Проверьте номер")?)
                    .await?,
            ));
        }
        (&Method::PUT, ["deals", raw, "position"]) => {
            drop(req);
            let id = raw.parse().map_err(|_| "Проверьте номер")?;
            let (_, undo) = db
                .save_sales_action(
                    h,
                    Kind::Deal,
                    Some(id),
                    &json!({"board_position":b["board_position"]}),
                )
                .await?;
            return Ok(ok(json!({"ok":true,"undo":undo})));
        }
        (&Method::PUT, [area @ ("pipeline-order" | "deal-fields-shown" | "deal-field-order")]) => {
            drop(req);
            return Ok(ok(db.configure(h, area, None, b).await?));
        }
        (&Method::DELETE, [area @ ("pipelines" | "pipeline-groups"), id]) => {
            drop(req);
            return Ok(ok(db
                .configure(
                    h,
                    if *area == "pipelines" {
                        "drop-pipeline"
                    } else {
                        "drop-group"
                    },
                    Some(id.parse().map_err(|_| "Проверьте номер")?),
                    b,
                )
                .await?));
        }
        (&Method::GET, ["deal-tags"]) => return Ok(ok(req.deal_tags().await?)),
        (&Method::GET, ["entity-tags"]) => {
            let (items, n) = req.entity_tags(q).await?;
            return page(items, n, q.get("offset").and_then(|s| s.parse().ok()));
        }
        (&Method::POST, ["deal-tags", "rename" | "delete"]) => {
            drop(req);
            return Ok(ok(db.change_tags(h, parts[1] == "delete", b).await?));
        }
        (
            &Method::GET,
            ["message-templates"] | ["settings", "message-templates" | "auto-replies"],
        ) => {
            let num = |k: &str| q.get(k).and_then(|s| s.parse::<i64>().ok());
            let offset = num("offset");
            let (items, total) = req
                .templates(
                    resource,
                    offset.unwrap_or_default(),
                    num("limit").unwrap_or(100),
                    q.get("q").map_or("", String::as_str),
                )
                .await?;
            return page(items, total, offset);
        }
        (&Method::POST, ["settings", "message-templates" | "auto-replies"])
        | (
            &Method::PATCH | &Method::DELETE,
            ["settings", "message-templates" | "auto-replies", _],
        ) => {
            let id = parts
                .get(2)
                .map(|v| v.parse())
                .transpose()
                .map_err(|_| "Проверьте номер")?;
            drop(req);
            return Ok(reply(
                if id.is_some() { 200 } else { 201 },
                db.template_write(h, parts[1] == "auto-replies", id, m == Method::DELETE, b)
                    .await?,
            ));
        }
        (&Method::PUT, ["migration", "settings"])
        | (&Method::POST, ["migration", "plan" | "start" | "cancel"]) => {
            drop(req);
            return Ok(ok(db.relocation(h, m, path, b, None).await?));
        }
        (&Method::GET, ["migration", rest @ ..]) => {
            if h.contains_key(axum::http::header::AUTHORIZATION) {
                return Err("Нет прав".into());
            }
            return Ok(ok(req.migration_view(rest).await?));
        }
        (&Method::POST, ["trash", "purge"]) => {
            drop(req);
            let dir = crm_core::maintenance::upload_dir().ok_or("Нет каталога")?;
            let (response, names) = db.purge_trash(h, b).await?;
            for name in names {
                if name.len() == 48 && name.bytes().all(|c| c.is_ascii_hexdigit()) {
                    crate::native::upload::discard(dir.clone(), name).await;
                }
            }
            return Ok(ok(response));
        }
        (&Method::GET, ["trash", "expiring"]) => return Ok(ok(req.old_trash().await?)),
        (&Method::GET, ["notifications"]) => {
            return Ok(ok(req.preferences(resource).await?));
        }
        (&Method::POST, ["migration", "seen"]) => {
            drop(req);
            return Ok(ok(db.migration_seen(h).await?));
        }
        (&Method::GET, ["deals", "facets"]) => {
            return Ok(ok(req
                .deal_facets(q.get("pipeline_id").and_then(|s| s.parse().ok()))
                .await?));
        }
        (&Method::GET, ["me", "deal-columns"]) => return Ok(ok(req.deal_columns(None).await?)),
        (&Method::PUT, ["me", "deal-columns"]) => {
            drop(req);
            return Ok(ok(db.set_columns(h, b).await?));
        }
        (&Method::PUT, ["tag-colors"]) => {
            drop(req);
            return Ok(ok(db.color_tag(h, b).await?));
        }
        (&Method::POST, ["loss-reasons"])
        | (&Method::PUT, ["loss-reasons", "order"])
        | (&Method::DELETE | &Method::PATCH, ["loss-reasons", _]) => {
            drop(req);
            return Ok(reply(
                if m == Method::POST { 201 } else { 200 },
                db.loss_reason(h, m, parts.get(1).copied(), b).await?,
            ));
        }
        (&Method::GET, ["deals", id, "related"]) => {
            let num = |key: &str| q.get(key).and_then(|s| s.parse::<i64>().ok());
            let offset = num("offset");
            let (items, n, _) = req
                .related(
                    id.parse().map_err(|_| "Проверьте номер")?,
                    num("limit").unwrap_or(100).clamp(1, 200) as u16,
                    offset.unwrap_or(0),
                )
                .await?;
            return page(items, n, offset);
        }
        (&Method::POST, ["deals", id, "contacts"] | ["deals", id, "contacts", "new"])
        | (&Method::DELETE, ["deals", id, "contacts", _]) => {
            drop(req);
            let del = m == Method::DELETE;
            let remove = if del {
                Some(parts[3].parse().map_err(|_| "Проверьте контакт")?)
            } else {
                None
            };
            return Ok(reply(
                if del { 200 } else { 201 },
                db.deal_link(
                    h,
                    id.parse().map_err(|_| "Проверьте номер")?,
                    !del && parts.len() == 4,
                    remove,
                    b,
                )
                .await?,
            ));
        }
        (&Method::POST, ["merge"] | ["merges", _, "undo"]) => {
            let undo = parts
                .get(1)
                .map(|s| s.parse())
                .transpose()
                .map_err(|_| "Проверьте номер")?;
            drop(req);
            return Ok(ok(db.merge(h, undo, b).await?));
        }
        (&Method::GET, ["duplicates"] | ["duplicates", "similar"] | ["merges"]) => {
            return Ok(ok(req.duplicates(resource, q).await?));
        }
        (&Method::POST, ["duplicates", "dismiss"]) => {
            drop(req);
            db.dismiss_duplicates(h, b).await?;
            return Ok(ok(json!({"ok":true})));
        }
        (&Method::POST, ["me", area @ ("reports" | "deal-filters")])
        | (&Method::PATCH | &Method::DELETE, ["me", area @ ("reports" | "deal-filters"), _]) => {
            drop(req);
            let id = parts
                .get(2)
                .map(|s| s.parse())
                .transpose()
                .map_err(|_| "Проверьте номер")?;
            let value = db
                .saved_view(h, *area == "reports", id, m == Method::DELETE, b)
                .await?;
            return Ok(reply(
                if m == Method::POST && *area == "reports" {
                    201
                } else {
                    200
                },
                value,
            ));
        }
        (&Method::PUT, ["pipeline-favorites"])
        | (&Method::PUT | &Method::DELETE, ["pipeline-favorites", _]) => {
            drop(req);
            let id = parts
                .get(1)
                .map(|s| s.parse())
                .transpose()
                .map_err(|_| "Проверьте номер")?;
            return Ok(ok(db.favorites(h, id, m == Method::DELETE, b).await?));
        }
        (&Method::PATCH, ["settings"]) => {
            drop(req);
            return Ok(ok(db.update_settings(h, b).await?));
        }
        (&Method::POST, ["entity-notes", area @ ("company" | "contact"), raw]) => {
            drop(req);
            let kind = if *area == "company" {
                Kind::Company
            } else {
                Kind::Contact
            };
            let id = db
                .entity_note(h, kind, raw.parse().map_err(|_| "Проверьте номер")?, b)
                .await?;
            return Ok(reply(201, json!({"id":id})));
        }
        (&Method::PATCH, ["deals", raw, "notes", note]) => {
            drop(req);
            db.pin_note(
                h,
                raw.parse().map_err(|_| "Проверьте номер")?,
                note.parse().map_err(|_| "Проверьте номер")?,
                b,
            )
            .await?;
            return Ok(ok(json!({"ok":true,"pinned":b["pinned"]})));
        }
        (
            &Method::POST,
            [area @ ("pipelines" | "stages" | "custom-fields" | "pipeline-groups")],
        ) => {
            drop(req);
            return Ok(reply(201, db.configure(h, area, None, b).await?));
        }
        (&Method::DELETE, ["stages", raw]) => {
            let id = raw.parse().map_err(|_| "Проверьте этап")?;
            let target = if b["move_to"].is_null() {
                json!(q.get("move_to"))
            } else {
                b["move_to"].clone()
            };
            drop(req);
            return Ok(ok(db
                .configure(h, "remove-stage", Some(id), &json!({"move_to":target}))
                .await?));
        }
        (
            &Method::PATCH,
            [
                area @ ("pipelines" | "stages" | "custom-fields" | "pipeline-groups"),
                raw,
            ],
        )
        | (&Method::PUT, ["pipelines", raw, area @ ("stage-order" | "card-layout")]) => {
            let id = raw.parse().map_err(|_| "Проверьте номер")?;
            drop(req);
            return Ok(ok(db.configure(h, area, Some(id), b).await?));
        }
        (&Method::PUT, ["custom-fields", raw, "values", record]) => {
            let id = raw.parse().map_err(|_| "Проверьте номер")?;
            let n = record.parse().map_err(|_| "Проверьте номер")?;
            let kind = req.field_kind(id).await?;
            drop(req);
            let (_, undo) = db
                .save_sales_action(
                    h,
                    kind,
                    Some(n),
                    &json!({"fields":{(id.to_string()):b["value"]}}),
                )
                .await?;
            return Ok(ok(json!({"ok":true,"undo":undo})));
        }
        _ => {}
    }
    if matches!(
        parts.first(),
        Some(&"roles" | &"rights" | &"access-history" | &"invites")
    ) || (matches!(parts.first(), Some(&"users" | &"user-groups")) && m != Method::GET)
    {
        if req.personal_key()
            || req.user().is_none_or(|u| {
                let has = |right: &str| u.rights.iter().any(|r| r == right);
                match parts[0] {
                    "roles" | "rights" | "access-history" => {
                        !has("settings.roles") && !has("settings.users")
                    }
                    "users" | "user-groups" | "invites" => !has("settings.users"),
                    _ => u.role_kind != "owner",
                }
            })
        {
            return Ok(error(403, "Нет прав на это действие"));
        }
        if m != Method::GET {
            drop(req);
            return admin(db, h, m, &parts, b, q).await;
        }
        if resource == "invites" {
            return Ok(ok(req.invites().await?));
        }
        if resource == "rights" {
            return Ok(ok(Value::Array(crm_core::access::catalog::RIGHTS.iter().map(|r|json!({"code":r.code,"guest":r.guest,"title":r.title,"section":r.section,"short":r.short})).collect())));
        }
        if resource == "access-history" {
            let target = q.get("type").map_or("", String::as_str);
            if !matches!(target, "user" | "role") {
                return Err("Проверьте вид записи".into());
            }
            let id = q
                .get("id")
                .and_then(|v| v.parse().ok())
                .ok_or("Не найдено")?;
            drop(req);
            return Ok(ok(json!(db.access_history(h, target, id).await?)));
        }
    }
    if let ["tasks", task, "checklist", tail @ ..] = parts.as_slice()
        && tail.len() <= 1
    {
        drop(req);
        let id = task.parse().map_err(|_| "Проверьте номер")?;
        let item = tail
            .first()
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| "Проверьте номер")?;
        return Ok(reply(
            if *m == Method::POST { 201 } else { 200 },
            db.checklist(h, id, item, m, b).await?,
        ));
    }
    let number = |key: &str| q.get(key).and_then(|s| s.parse::<i64>().ok());
    let pipeline = number("pipeline_id");
    let limit = number("limit").unwrap_or(100).clamp(1, 200) as u16;
    let after = number("after").unwrap_or(0);
    if m == Method::POST {
        match parts.as_slice() {
            ["me", key @ ("donate-reminder" | "share-reminder"), "seen"] => {
                drop(req);
                db.mark_reminder(h, *key == "donate-reminder").await?;
                return Ok(ok(json!({"ok":true})));
            }
            ["deals", id, key @ ("notes" | "communications")] => {
                drop(req);
                let n = db
                    .add_entry(
                        h,
                        id.parse().map_err(|_| "Проверьте номер")?,
                        *key == "notes",
                        b,
                    )
                    .await?;
                return Ok(reply(201, json!({"id":n})));
            }
            [
                name @ ("tasks" | "deals" | "companies" | "contacts"),
                raw,
                "restore",
            ] => {
                let id = raw.parse::<i64>().map_err(|_| "Проверьте номер")?;
                drop(req);
                if *name == "tasks" {
                    db.restore_task(h, id).await?
                } else {
                    let kind = match *name {
                        "deals" => Kind::Deal,
                        "companies" => Kind::Company,
                        _ => Kind::Contact,
                    };
                    return Ok(ok(db.trash_action(h, kind, id, true, None).await?));
                }
                return Ok(ok(json!({"ok":true})));
            }
            ["deals", "quick"] => {
                drop(req);
                return Ok(reply(
                    201,
                    json!({"id":db.save_sales(h,Kind::Deal,None,b).await?}),
                ));
            }
            ["me", "password"] => {
                drop(req);
                return Ok(
                    if db
                        .change_password(h, field("current").into(), field("next").into())
                        .await?
                    {
                        ok(json!({"ok":true}))
                    } else {
                        error(400, "Проверьте пароль")
                    },
                );
            }
            ["inbox"] => {
                drop(req);
                return Ok(reply(201, db.lead(h, None, "create", b).await?));
            }
            [
                "inbox",
                id,
                action @ ("accept" | "reject" | "restore" | "not-spam"),
            ] => {
                drop(req);
                return Ok(ok(db
                    .lead(
                        h,
                        Some(id.parse().map_err(|_| "Проверьте номер")?),
                        action,
                        b,
                    )
                    .await?));
            }
            _ => {}
        }
    }
    if m == Method::GET {
        match resource {
            "inbox" => {
                return Ok(ok(json!(
                    req.inbox(
                        pipeline,
                        q.get("state").map_or("pending", String::as_str),
                        q.get("q").map_or("", String::as_str)
                    )
                    .await?
                )));
            }
            "me/donate-reminder" | "me/share-reminder" => {
                return Ok(ok(req.reminder(resource == "me/donate-reminder").await?));
            }
            "report-rows" => return Ok(ok(req.report_rows(q).await?)),
            "reports" if !q.contains_key("tab") => {
                return Ok(ok(req.sales_report(q, "rop", None).await?));
            }
            "reports/compare" => return Ok(ok(req.sales_report(q, "compare", None).await?)),
            "reports"
                if q.get("tab")
                    .is_some_and(|s| matches!(s.as_str(), "control" | "rop")) =>
            {
                return Ok(ok(req.sales_report(q, &q["tab"], None).await?));
            }
            "reports/day" | "reports/team" => {
                return Ok(ok(req.workday(q, resource == "reports/team").await?));
            }
            "reports/journal" | "reports/journal/summary" => {
                let summary = resource.ends_with("summary");
                let (value, total) = req
                    .journal(q, summary, limit, number("offset").unwrap_or(0))
                    .await?;
                if summary {
                    return Ok(ok(value));
                }
                return page(serde_json::from_value(value)?, total, number("offset"));
            }
            "reports" if q.get("tab").is_some_and(|s| s == "ceo") => {
                return Ok(ok(req.director(q).await?));
            }
            "files" | "file-targets" => {
                return Ok(ok(req.library(q, resource == "file-targets").await?));
            }
            "entity-list" => return Ok(ok(req.entities(q).await?)),
            "me/entity-columns" => {
                return Ok(ok(req
                    .entity_columns(q.get("kind").map_or("all", String::as_str))
                    .await?));
            }
            "tasks/facets" => return Ok(ok(req.task_facets().await?)),
            "me/custom-skin" | "me/report-prefs" | "deals/next-number" | "settings"
            | "deal-field-order" | "deal-fields-shown" | "colors/used" | "tag-colors" => {
                return Ok(ok(req.preferences(resource).await?));
            }
            "me" => return Ok(ok(req.profile().await?)),
            "deals/board" => {
                return Ok(ok(req
                    .board(
                        pipeline,
                        number("per").unwrap_or(50).clamp(0, 200) as u16,
                        q,
                    )
                    .await?));
            }
            "tasks/counts" => return Ok(ok(req.task_counts(q).await?)),
            "tasks" => {
                let (items, total) = req.task_page(after, limit, q).await?;
                return page(items, total, number("offset"));
            }
            "search" => {
                return Ok(ok(req.search(q).await?));
            }
            "trash/tasks" => {
                let mut args = q.clone();
                args.insert("state".into(), "deleted".into());
                let (mut items, total) = req.task_page(after, limit, &args).await?;
                for item in &mut items {
                    item["name"] = item["title"].clone()
                }
                return page(items, total, number("offset"));
            }
            "trash/deals" | "trash/entities" => {
                let kind = if resource == "trash/deals" {
                    Kind::Deal
                } else if q.get("kind").is_some_and(|s| s == "contact") {
                    Kind::Contact
                } else {
                    Kind::Company
                };
                let (items, total) = req.list_sales(kind, q, true).await?;
                return page(items, total, number("offset"));
            }
            _ => {}
        }
        if let ["pipelines", id, "card-layout"] = parts.as_slice() {
            return Ok(match req.directory("card-layout", id.parse().ok()).await? {
                Some(v) => ok(v),
                None => error(404, "Воронка не найдена"),
            });
        }
        let resource = if resource == "stages" && q.get("pipeline_id").is_some_and(|s| s == "all") {
            "active-stages"
        } else {
            resource
        };
        if let Some(v) = req.directory(resource, pipeline).await? {
            return Ok(ok(v));
        }
    }
    let unsupported = || error(501, "Маршрут пока недоступен в PostgreSQL");
    let (name, id) = match parts.as_slice() {
        [name] => (*name, None),
        [name, raw] => match raw.parse::<i64>() {
            Ok(n) if n > 0 => (*name, Some(n)),
            _ => return Ok(unsupported()),
        },
        _ => return Ok(unsupported()),
    };
    let kind = match name {
        "deals" => Some(Kind::Deal),
        "contacts" => Some(Kind::Contact),
        "companies" => Some(Kind::Company),
        "tasks" => None,
        _ => return Ok(unsupported()),
    };
    if m == Method::GET
        && let Some(kind) = kind
    {
        return Ok(if let Some(id) = id {
            match req.detail(kind, id).await? {
                Some(v) => ok(v),
                None => error(404, "Запись не найдена"),
            }
        } else {
            let (items, total) = req.list_sales(kind, q, false).await?;
            page(items, total, number("offset"))?
        });
    }
    drop(req);
    if (m == Method::POST && id.is_none()) || (m == Method::PATCH && id.is_some()) {
        if kind == Some(Kind::Company) && id.is_none() && b["reuse"] == true {
            let (created, company) = db.reuse_company(h, b).await?;
            return Ok(reply(if created { 201 } else { 200 }, company));
        }
        let (saved, undo) = if let Some(kind) = kind {
            db.save_sales_action(h, kind, id, b).await?
        } else {
            let mut input = b.clone();
            if let Some(obj) = input.as_object_mut() {
                if id.is_some() {
                    obj.remove("checklist");
                }
                obj.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "title"
                            | "task_type"
                            | "due_at"
                            | "duration_minutes"
                            | "all_day"
                            | "important"
                            | "owner_id"
                            | "deal_id"
                            | "contact_id"
                            | "company_id"
                            | "completed"
                            | "result"
                            | "checklist"
                            | "attachment_ids"
                    )
                });
                if let Some(n) = obj.get("important").and_then(Value::as_i64)
                    && matches!(n, 0 | 1)
                {
                    obj.insert("important".into(), json!(n == 1));
                }
            }
            db.save_task_action(h, id, &input).await?
        };
        let mut response = json!({"id":saved});
        if kind.is_some()
            && let Some(name) = b["name"].as_str()
        {
            response["name"] = json!(name.trim());
        }
        if !undo.is_null() {
            response["undo"] = undo;
        }
        return Ok(reply(if id.is_none() { 201 } else { 200 }, response));
    }
    if m == Method::DELETE
        && let (Some(k), Some(n)) = (kind, id)
    {
        return Ok(ok(db
            .trash_action(h, k, n, false, Some(field("reason")))
            .await?));
    }
    if m == Method::DELETE && kind.is_none() && id.is_some() {
        let (_, undo) = db.save_task_action(h, id, &json!({"deleted":true})).await?;
        return Ok(ok(json!({"ok":true,"undo":undo})));
    }
    Ok(unsupported())
}

async fn admin(
    db: &Accounts,
    h: &HeaderMap,
    m: &Method,
    parts: &[&str],
    b: &Value,
    q: &HashMap<String, String>,
) -> Result<Response> {
    use crm67_pg::identity::Staff;
    let field = |key: &str| b[key].as_str().unwrap_or_default();
    let number = |raw: &str| raw.parse::<i64>().map_err(|_| "Проверьте номер");
    let name = field("name");
    match (m, parts) {
        (&Method::POST, ["invites"]) => Ok(reply(201, db.create_invite(h, b).await?)),
        (&Method::DELETE, ["invites", id]) => {
            db.revoke_invite(h, number(id)?).await?;
            Ok(ok(json!({"ok":true})))
        }
        (&Method::POST, ["user-groups"]) | (&Method::PATCH, ["user-groups", _]) => {
            let id = parts.get(1).map(|v| number(v)).transpose()?;
            let saved = db.save_group(h, id, name).await?;
            Ok(reply(
                if id.is_none() { 201 } else { 200 },
                json!({"id":saved,"name":name.trim()}),
            ))
        }
        (&Method::POST, ["users", id, "password"]) => {
            db.reset_password(h, number(id)?, field("password").to_owned())
                .await?;
            Ok(ok(json!({"ok":true})))
        }
        (&Method::POST, ["users", id, "revoke-keys"]) => {
            let revoked = db.revoke_keys(h, number(id)?).await?;
            Ok(ok(json!({"revoked":revoked})))
        }
        (&Method::POST, ["users", id, mode @ ("disable" | "enable")]) => {
            db.set_enabled(h, number(id)?, *mode == "enable").await?;
            Ok(ok(json!({"ok":true})))
        }
        (&Method::POST, ["users"]) | (&Method::PATCH, ["users", _]) => {
            crm67_pg::identity::StaffProfile::validate_fields(b)?;
            if m == Method::POST && b.get("access_until").is_some() {
                return Err("Проверьте срок доступа".into());
            }
            let pipes = match b.get("pipeline_ids") {
                None => Vec::new(),
                Some(v) => serde_json::from_value::<Vec<i64>>(v.clone())
                    .map_err(|_| "Проверьте воронки")?,
            };
            let email = field("email");
            let role = b
                .get("role_id")
                .map(|v| v.as_i64().ok_or("Проверьте роль"))
                .transpose()?;
            let group = b
                .get("group_id")
                .map(|v| {
                    if v.is_null() {
                        Ok(None)
                    } else {
                        v.as_i64().map(Some).ok_or("Проверьте отдел")
                    }
                })
                .transpose()?;
            let saved = if let Some(raw) = parts.get(1) {
                let id = number(raw)?;
                if ![
                    "name",
                    "email",
                    "role_id",
                    "pipeline_ids",
                    "group_id",
                    "access_until",
                ]
                .iter()
                .any(|key| b.get(*key).is_some())
                {
                    return Err("Проверьте данные сотрудника".into());
                }
                db.update_staff(
                    h,
                    id,
                    crm67_pg::identity::StaffProfile {
                        name: b.get("name").map(|_| name),
                        email: b.get("email").map(|_| email),
                        group_id: group,
                        access_until: b.get("access_until"),
                        role_id: role,
                        pipelines: b.get("pipeline_ids").map(|_| pipes.as_slice()),
                    },
                )
                .await?
            } else {
                db.create_staff_view(
                    h,
                    Staff {
                        name,
                        email,
                        password: field("password").into(),
                        group_id: group.flatten(),
                        role_id: role.ok_or("Укажите роль")?,
                        pipelines: &pipes,
                    },
                )
                .await?
            };
            Ok(reply(if *m == Method::POST { 201 } else { 200 }, saved))
        }
        (&Method::DELETE, ["roles", id]) => {
            let to = q.get("move_to").map(|v| number(v)).transpose()?;
            let moved = db.remove_role(h, number(id)?, to).await?;
            Ok(ok(json!({"ok":true,"moved":moved})))
        }
        (&Method::POST, ["roles"]) | (&Method::PATCH, ["roles", _]) => {
            let id = parts.get(1).map(|v| number(v)).transpose()?;
            Ok(reply(
                if id.is_none() { 201 } else { 200 },
                db.save_role(h, id, b).await?,
            ))
        }
        _ => Ok(error(
            501,
            "Действие с сотрудником или ролью пока не поддерживается",
        )),
    }
}

/// Provision only an empty installation. Never reset credentials on restart.
pub async fn bootstrap(db: &Accounts) -> crate::Result<()> {
    use std::{env, io::Read};
    if ![
        "CRM67_OWNER_EMAIL",
        "CRM67_OWNER_PASSWORD_FILE",
        "CRM67_OWNER_NAME",
    ]
    .iter()
    .any(|k| env::var_os(k).is_some())
    {
        return Ok(());
    }
    if !db
        .needs_setup()
        .await
        .map_err(|_| "Не удалось проверить владельца")?
    {
        return Ok(());
    }
    let name = env::var("CRM67_OWNER_NAME").unwrap_or_else(|_| "Owner".into());
    let email = env::var("CRM67_OWNER_EMAIL")?;
    let path = env::var("CRM67_OWNER_PASSWORD_FILE")?;
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Ожидается файл с паролем владельца".into());
    }
    let mut password = String::new();
    file.take(4098).read_to_string(&mut password)?;
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    if password.contains(['\n', '\r']) {
        return Err("Ожидается одна строка пароля".into());
    }
    db.setup(&name, &email, password)
        .await
        .map_err(|_| "Не удалось создать владельца CRM 67")?;
    Ok(())
}
