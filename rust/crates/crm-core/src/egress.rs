// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::space;
use url::Url;
fn setting(name: &str) -> Option<String> {
    std::env::var(format!("TODAY_CRM_{name}"))
        .or_else(|_| std::env::var(format!("OPENCRM_{name}")))
        .ok()
}

pub fn local_host(host: &str) -> bool {
    setting("ALLOW_LOCAL_WEBHOOKS").as_deref() == Some("1")
        || setting("WEBHOOK_ALLOWED_HOSTS").is_some_and(|list| {
            list.split(',')
                .any(|h| h.trim_matches(space).eq_ignore_ascii_case(host))
        })
}

pub fn public_v4(ip: std::net::Ipv4Addr) -> bool {
    const BLOCKED: [(u32, u32); 13] = [
        (0x0000_0000, 8),
        (0x0a00_0000, 8),
        (0x7f00_0000, 8),
        (0x6440_0000, 10),
        (0xa9fe_0000, 16),
        (0xac10_0000, 12),
        (0xc000_0000, 16),
        (0xc058_6300, 24),
        (0xc0a8_0000, 16),
        (0xc612_0000, 15),
        (0xc633_6400, 24),
        (0xcb00_7100, 24),
        (0xe000_0000, 3),
    ];
    let value = u32::from(ip) as u64;
    !BLOCKED
        .iter()
        .any(|&(base, bits)| value >= base as u64 && value < base as u64 + (1u64 << (32 - bits)))
}

// isAllowedWebhookUrl. Имена не из ASCII (пример.рф) приводит к punycode сам Url.
pub fn allowed_url(raw: &str) -> bool {
    allowed_url_with(raw, local_host)
}

// mediaHostAllowed: свой список внутренних имён у записи и вложений мостика
// (только для тестов). Список вебхуков их не открывает.
pub fn media_host(host: &str) -> bool {
    setting("COMMS_MEDIA_ALLOWED_HOSTS").is_some_and(|list| {
        list.split(',')
            .any(|h| h.trim_matches(space).eq_ignore_ascii_case(host))
    })
}

// isAllowedMediaUrl: запись звонка и вложения мостика.
pub fn media_url(raw: &str) -> bool {
    allowed_url_with(raw, media_host)
}

// isAllowedOutboundUrl: local — разрешённое внутреннее имя (http и частные адреса).
fn allowed_url_with(raw: &str, local: impl Fn(&str) -> bool) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let local = local(host);
    let scheme_ok = url.scheme() == "https" || (local && url.scheme() == "http");
    if !scheme_ok
        || host.is_empty()
        || !url.username().is_empty()
        || url.password().is_some_and(|p| !p.is_empty())
        || url.fragment().is_some_and(|f| !f.is_empty())
        || host.contains(':')
    {
        return false;
    }
    let name = host.to_ascii_lowercase();
    if !local && (name == "localhost" || name.ends_with(".localhost")) {
        return false;
    }
    if !local
        && let Some(url::Host::Ipv4(ip)) = url.host()
        && !public_v4(ip)
    {
        return false;
    }
    raw.encode_utf16().count() <= 2048
}
