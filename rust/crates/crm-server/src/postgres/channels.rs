// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;

const CODES: [&str; 8] = [
    "website",
    "telegram",
    "wwchat",
    "max",
    "avito",
    "instagram",
    "facebook",
    "whatsapp",
];
const FIELDS: [&str; 7] = [
    "name",
    "url",
    "token",
    "replace_webhook",
    "asset_id",
    "page_id",
    "access_token",
];

fn valid(b: &Value) -> bool {
    let Some(object) = b.as_object() else {
        return false;
    };
    if b.to_string().len() > 32768
        || object
            .keys()
            .any(|k| !matches!(k.as_str(), "action" | "channel" | "fields" | "id"))
    {
        return false;
    }
    if b["action"] == "list" {
        return object.len() == 1;
    }
    if !b["channel"].as_str().is_some_and(|s| CODES.contains(&s)) {
        return false;
    }
    match b["action"].as_str() {
        Some("connect") if !object.contains_key("id") => (),
        Some("update" | "disconnect")
            if b["id"]
                .as_str()
                .is_some_and(|s| (1..=255).contains(&s.len())) =>
        {
            if b["action"] == "disconnect" {
                return !object.contains_key("fields");
            }
        }
        _ => return false,
    }
    b["fields"].as_object().is_some_and(|fields| {
        !fields.is_empty()
            && fields.iter().all(|(k, v)| match k.as_str() {
                "enabled" => b["action"] == "update" && fields.len() == 1 && v.is_boolean(),
                "replace_webhook" => v.is_boolean(),
                k => FIELDS.contains(&k) && v.is_string(),
            })
    })
}

// Only pass presentation fields to the browser. Never echo provider errors or credentials.
fn presentation(raw: &Value) -> Option<(Value, Vec<String>)> {
    let mut channels = vec![];
    let mut active = vec![];
    for item in raw["channels"].as_array()? {
        let code = item["channel"].as_str()?;
        if !CODES.contains(&code) {
            return None;
        }
        let enabled = item["enabled"].as_bool()?;
        if enabled && !active.iter().any(|s| s == code) {
            active.push(code.to_owned())
        }
        let mut row = json!({"channel":code,"enabled":enabled,"name":item["name"].as_str()?,"id":item["id"].as_str()?,"status":item["status"].as_str()?});
        if code == "website" {
            for k in ["snippet", "url"] {
                row[k] = json!(item[k].as_str())
            }
        }
        channels.push(row);
    }
    let mut schemas = vec![];
    for item in raw["schemas"].as_array()? {
        let code = item["channel"].as_str()?;
        if !CODES.contains(&code) {
            continue;
        }
        let mut fields = vec![];
        for field in item["fields"].as_array()? {
            let key = field["key"].as_str()?;
            if !FIELDS.contains(&key) {
                return None;
            }
            let secret = matches!(key, "token" | "access_token") || field["secret"] == true;
            let kind = if secret {
                "password"
            } else {
                field["type"].as_str()?
            };
            fields.push(
                json!({"key":key,"type":kind,"required":field["required"]==true,"secret":secret}),
            );
        }
        schemas
            .push(json!({"channel":code,"available":item["available"].as_bool()?,"fields":fields}));
    }
    let mut result = json!({"channels":channels,"schemas":schemas});
    if let Some(s) = raw["authorization_url"].as_str().filter(|s| !s.is_empty()) {
        let url = url::Url::parse(s).ok()?;
        if url.scheme() != "https"
            || !matches!(
                url.host_str(),
                Some("avito.ru" | "www.avito.ru" | "auth.avito.ru")
            )
        {
            return None;
        }
        result["authorization_url"] = json!(s);
    }
    Some((result, active))
}

pub(super) async fn manage(db: &Accounts, h: &HeaderMap, id: &str, b: &Value) -> Result<Response> {
    // One installation per process. Serialize snapshots without keeping a SQL transaction open.
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    if !valid(b) {
        return Ok(error(400, "Проверьте настройки канала"));
    }
    let (url, secret) = db.helpteo_target(h, id).await?;
    let _guard = LOCK.lock().await;
    let remote = webhooks::channels(&url, &secret, b);
    let mut response = match tokio::time::timeout(Duration::from_secs(20), remote).await {
        Ok(Some((200, raw))) => {
            let Some((result, active)) = presentation(&raw) else {
                return Ok(error(502, "Некорректный ответ Helpteo"));
            };
            db.sync_helpteo(id, &url, active).await?;
            ok(result)
        }
        Ok(Some((_, raw)))
            if raw["error"] == "channel_failed" || raw["error"] == "invalid_request" =>
        {
            error(400, "Helpteo не принял настройки канала")
        }
        _ => error(
            502,
            "Не удалось получить данные Helpteo. Обновите список каналов.",
        ),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
